//! 远程同步的端到端(假 ssh + 真 rsync + 真实 roster/scanner):
//!
//! 卡 2026-09-02 本机实测出的两个 bug——①缺父目录的源让 openrsync 发送端
//! 截断文件列表、后面的源静默不传;②任何缺源都让 rsync 跳过 --delete。修法
//! 是先探测再镜像,这里断言的就是"远端缺一大半 agent 时,存在的照样全到、
//! 删除照样传播",再接上 `create_adapter_roster_for` + `run_scan`,确认远程
//! 会话以 `{agent}:{host}:{native}` 入库、Remove host 后按"磁盘已删"出清。
//!
//! 假 ssh 把远端命令交给 sh 在假 home 里跑,与真 ssh 把命令串交给远端登录
//! shell 的行为同形;rsync 用系统真身(macOS 是 openrsync,CI ubuntu 是 GNU
//! rsync,两种发送端都覆盖)。Windows 无 sh/rsync,整文件不编译。
//! PATH/WAKE_HOME 是进程级环境:默认只跑一个用例(live 那个默认 ignore、
//! 手动单跑),不会有两个线程同时改 env。
#![cfg(unix)]

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::Arc;
use wake_core::adapters::create_adapter_roster_for;
use wake_core::db::{RemoteHost, Store};
use wake_core::models::{AgentId, SessionFilter};
use wake_core::scanner::{run_scan, NullEvents};

fn write_exec(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn touch(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn host_row(store: &Store, name: &str) -> RemoteHost {
    store
        .list_remote_hosts()
        .unwrap()
        .into_iter()
        .find(|h| h.name == name)
        .unwrap_or_else(|| panic!("remote host {name} not configured"))
}

mod common;

/// PATH / WAKE_HOME 是进程级环境:本文件的端到端用例都改它,并行跑会互相踩
/// (两个用例各自 `set_var("PATH", …)`),所以统一拿这把锁串行
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 把合成 fixtures 摆成一台远程机器的 home(与契约测试同一份搭建),再把
/// Copilot 整个拿掉:`.copilot` 是白名单里唯一"连父目录都不存在"的形状,
/// 且排在 cursor…dsh 之前——正是截断 bug 的触发条件,也是"远端只装了一部分
/// agent"的常态。
fn build_remote_home(home: &Path) {
    common::stage_dir_fixtures(home);
    common::stage_sidecars(home);
    fs::remove_dir_all(home.join(".copilot")).unwrap();
    // 凭证在白名单外,必须留在远端
    touch(&home.join(".codex/auth.json"), "NOT-A-REAL-SECRET");
    // Kilo 旧版扩展跑在 Remote-SSH 的远端:任务目录在 vscode-server 的用户数据里,
    // 每个任务带一份检查点影子仓库(量大,exclude 挡掉)
    let kilo_tasks = home.join(KILO_TASKS);
    common::copy_tree(&common::fixture("kilo-legacy/Code/tasks"), &kilo_tasks);
    touch(
        &kilo_tasks.join("migrated-task-0004/checkpoints/.git/HEAD"),
        "ref: refs/heads/main",
    );
    // Droid 的会话由 stage_dir_fixtures 摆好;附件在 sessions 根下以会话 id 命名的目录里(不拉)
    touch(
        &home.join(DROID_ATTACHMENTS).join("shot.png"),
        "not an image",
    );
}

const KILO_TASKS: &str = ".vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks";
const DROID_SESSION: &str =
    ".factory/sessions/-Users-tester-Github-wakefx/d0000001-aaaa-bbbb-cccc-000000000001";
const DROID_ATTACHMENTS: &str =
    ".factory/sessions/d0000001-aaaa-bbbb-cccc-000000000001/attachments";

/// 假远端上装着的 agent:同步的每一家,Copilot 故意缺席(见 build_remote_home)
fn remote_agents() -> impl Iterator<Item = AgentId> {
    wake_core::remote::REMOTE_LAYOUTS
        .iter()
        .map(|layout| layout.agent)
        .filter(|a| *a != AgentId::Copilot)
}

const CLAUDE_U1: &str =
    ".claude/projects/-Users-tester-Github-wakefx/11111111-aaaa-bbbb-cccc-000000000001.jsonl";
const CODEX_R2: &str =
    ".codex/sessions/2026/08/02/rollout-2026-08-02T09-15-00-22222222-aaaa-bbbb-cccc-000000000002.jsonl";
const GROK_S7: &str =
    ".grok/sessions/%2FUsers%2Ftester%2FGithub%2Fwakefx/77777777-aaaa-bbbb-cccc-000000000007";
const DSH_LOG: &str =
    ".dsh/sessions/--Users-tester-Github-wakefx--/dsh-e2e4-0001/session.jsonl.zstd";

#[test]
fn remote_pipeline_end_to_end() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if std::process::Command::new("rsync")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("rsync not installed; skipping remote sync e2e");
        return;
    }
    // Keep the source socket path short even on macOS, whose default temp dir
    // has a long /var/folders prefix. The mirror is deliberately much deeper.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("remote-home");
    let bin = tmp.path().join("bin");
    let local_home = tmp.path().join("local-home");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&local_home).unwrap();
    // 假 ssh:吞掉 -o 选项与 host;host 为 down 模拟连不上(ssh 的 255);
    // 其余把拼接后的远端命令交给 sh 在假 home 里执行——探测脚本与 rsync 的
    // --server 都走这条路。WAKE_TEST_VANISH 指向一个文件时,第一次
    // rsync --server 起跑前把它删掉(只删一次,.done 标记),模拟"探测到
    // rsync 之间远端 agent 退出删了 -wal"的竞争
    write_exec(
        &bin.join("ssh"),
        &format!(
            "#!/bin/sh\n\
             while [ $# -gt 0 ]; do case \"$1\" in -*) shift;; *) break;; esac; done\n\
             host=$1; shift\n\
             if [ \"$host\" = down ]; then \
               echo 'ssh: connect to host down port 22: Connection refused' >&2; exit 255; \
             fi\n\
             if [ -n \"$WAKE_TEST_VANISH\" ] && [ ! -e \"$WAKE_TEST_VANISH.done\" ]; then \
               case \"$*\" in *'rsync --server'*) rm -f \"$WAKE_TEST_VANISH\"; : > \"$WAKE_TEST_VANISH.done\";; esac; \
             fi\n\
             export HOME='{home}'\n\
             cd \"$HOME\" || exit 99\n\
             exec sh -c \"$*\"\n",
            home = home.display()
        ),
    );
    std::env::set_var(
        "PATH",
        format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    // 本地 roster 指向一个空 home:库里出现的只能是远程行,也不会读到这台
    // 开发机的真实数据;env 根覆盖一并清掉
    common::isolate_home(&local_home);
    build_remote_home(&home);

    // Runtime artifacts may live beside transcripts (#47). Leave the socket
    // live during both syncs and give the FIFO no .sock suffix, so the test
    // requires type-based skipping rather than a filename exclusion.
    let socket_rel = ".cursor/projects/runtime/worker.sock";
    let fifo_rel = ".cursor/projects/runtime/events";
    let regular_rel = ".cursor/projects/runtime/regular.sock";
    fs::create_dir_all(home.join(".cursor/projects/runtime")).unwrap();
    let _listener = UnixListener::bind(home.join(socket_rel)).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(home.join(fifo_rel))
        .status()
        .unwrap()
        .success());
    touch(&home.join(regular_rel), "regular file, not a socket\n");

    let local_db_dir = tmp.path().join("long-local-cache-path-".repeat(6));
    fs::create_dir_all(&local_db_dir).unwrap();
    let store = Arc::new(Store::open(&local_db_dir.join("wake.db")).unwrap());
    store.add_remote_host("devbox").unwrap();
    store.add_remote_host("down").unwrap();
    let db_dir = store.db_dir().unwrap();
    let cache = wake_core::remote::host_cache_dir(&db_dir, "devbox");
    // Exceeds sun_path on both Darwin (104) and Linux (108), even before rsync
    // adds a temporary suffix. Recreating a socket here must never be attempted.
    assert!(cache.join(socket_rel).as_os_str().len() > 108);
    let devbox = || host_row(&store, "devbox");

    // ① 首次同步:.copilot(缺父目录)之后的 cursor…dsh 必须到位,exclude 与凭证
    // 不进缓存。同时让 opencode-next.db 在探测之后、rsync 之前消失:rsync 报
    // 只含 ENOENT 的 23,sync_host 必须重探一轮并成功,而不是记成 Sync failed
    let vanish = home.join(".local/share/opencode/opencode-next.db");
    let vanish_marker = Path::new(&format!("{}.done", vanish.display())).to_path_buf();
    std::env::set_var("WAKE_TEST_VANISH", &vanish);
    wake_core::remote::sync_hosts(&store, &["devbox".to_string()]);
    std::env::remove_var("WAKE_TEST_VANISH");
    assert!(vanish_marker.exists(), "假 ssh 没触发消失钩子");
    assert_eq!(
        devbox().last_sync_error,
        None,
        "探测后消失的源应重探一轮,不是报错"
    );
    assert!(devbox().last_sync_at.is_some());
    for rel in [socket_rel, fifo_rel] {
        assert!(
            fs::symlink_metadata(cache.join(rel)).is_err(),
            "runtime special file was mirrored: {rel}"
        );
        assert!(fs::symlink_metadata(home.join(rel)).is_ok());
    }
    assert_eq!(
        fs::read_to_string(cache.join(regular_rel)).unwrap(),
        "regular file, not a socket\n"
    );
    assert!(
        !cache
            .join(".local/share/opencode/opencode-next.db")
            .exists(),
        "消失的源不该进缓存"
    );
    assert!(cache.join(".local/share/opencode/opencode.db").is_file());
    for rel in [
        CLAUDE_U1,
        CODEX_R2,
        ".gemini/projects.json",
        ".kimi-code/session_index.jsonl",
        DSH_LOG,
    ] {
        assert!(cache.join(rel).is_file(), "{rel} 没同步到缓存");
    }
    assert!(
        cache.join(GROK_S7).join("updates.jsonl").is_file(),
        "缺席源之后的目录型源被截断"
    );
    assert!(!cache.join(".codex/auth.json").exists(), "凭证进了缓存");
    assert!(!cache.join(".copilot").exists());
    // Kilo:旧版任务到位、检查点仓库挡在外面;新版的库里有 credential 表,整库不拉
    let kilo_task = cache.join(KILO_TASKS).join("migrated-task-0004");
    assert!(
        kilo_task.join("api_conversation_history.json").is_file(),
        "Kilo 旧版任务没同步到缓存"
    );
    assert!(
        !kilo_task.join("checkpoints").exists(),
        "检查点仓库进了缓存"
    );
    assert!(
        !cache.join(".local/share/kilo").exists(),
        "带凭证的 kilo.db 进了缓存"
    );
    // Droid:转录与 settings 到位;settings 的备份与会话附件被 exclude 挡在外面
    let droid = cache.join(DROID_SESSION);
    assert!(
        droid.with_extension("jsonl").is_file(),
        "Droid 会话没同步到缓存"
    );
    assert!(droid.with_extension("settings.json").is_file());
    assert!(!droid.with_extension("settings.json.bak").exists());
    assert!(
        !cache.join(DROID_ATTACHMENTS).exists(),
        "Droid 的附件进了缓存"
    );
    // Craft Agents:会话与回合锚点(认领要读)到位;源配置(可能带 client secret)、
    // 附件、引擎原料与原子写的中间文件被带层级的 exclude 挡在外面
    let craft_ws = cache.join(".craft-agent/workspaces/wakefx-ws");
    let otter = craft_ws.join("sessions/260801-brave-otter");
    assert!(
        otter.join("session.jsonl").is_file(),
        "Craft 会话没同步到缓存"
    );
    assert!(otter.join("meta/claude-turn-anchors.json").is_file());
    assert!(!craft_ws.join("sources").exists(), "Craft 的源配置进了缓存");
    assert!(!otter.join("attachments").exists());
    assert!(!otter.join("session.jsonl.tmp").exists());
    assert!(!craft_ws
        .join("sessions/260802-quiet-lake/.pi-sessions")
        .exists());
    assert!(
        cache
            .join(".gemini/antigravity-cli/conversation_summaries.db")
            .is_file(),
        "SQLite 型的文件源没到"
    );

    // ② 真实 roster + 全量扫描:十五家远程会话以三段 key 入库,host/id/file_path 都对
    let roster = create_adapter_roster_for(&store);
    run_scan(&roster.active, &store, &NullEvents, true).expect("scan ok");
    let all = SessionFilter {
        include_archived: true,
        limit: 1000,
        ..Default::default()
    };
    let (sessions, total) = store.list_sessions(&all).unwrap();
    assert!(total > 0, "没有任何远程会话入库");
    let cache_prefix = cache.to_string_lossy().to_string();
    for s in &sessions {
        assert_eq!(s.host, "devbox", "{}", s.key);
        assert!(
            s.key.starts_with(&format!("{}:devbox:", s.agent.as_str())),
            "key 不是三段格式: {}",
            s.key
        );
        assert!(!s.id.contains(':'), "native id 混进了 host 段: {}", s.id);
        assert!(
            s.file_path.starts_with(&cache_prefix),
            "file_path 不在缓存树内: {}",
            s.file_path
        );
    }
    let agents: HashSet<AgentId> = sessions.iter().map(|s| s.agent).collect();
    for expected in remote_agents() {
        assert!(agents.contains(&expected), "{expected:?} 的远程会话没进库");
    }
    assert_eq!(
        store.host_counts().unwrap().get("devbox").copied(),
        Some(total),
        "Remote hosts 面板计数与列表不一致"
    );
    let count_of = |agent: AgentId| {
        let f = SessionFilter {
            agents: vec![agent],
            ..all.clone()
        };
        store.list_sessions(&f).unwrap().1
    };
    let claude_before = count_of(AgentId::ClaudeCode);

    // ③ 远端变化:删一个 grok 会话目录、整个卸掉 Codex、新增一个 claude 文件;
    // 再同步 + 增量扫描,三种变化都要传播到缓存与库
    fs::remove_dir_all(home.join(GROK_S7)).unwrap();
    fs::remove_dir_all(home.join(".codex")).unwrap();
    let added =
        ".claude/projects/-Users-tester-Github-wakefx/eeeeeeee-aaaa-bbbb-cccc-00000000000e.jsonl";
    fs::copy(home.join(CLAUDE_U1), home.join(added)).unwrap();
    wake_core::remote::sync_hosts(&store, &["devbox".to_string()]);
    assert_eq!(devbox().last_sync_error, None);
    assert!(
        !cache.join(GROK_S7).exists(),
        "源树内的删除未传播(--delete 被缺源压掉)"
    );
    assert!(
        !cache.join(".codex/sessions").exists(),
        "整棵源消失未传播到缓存"
    );
    assert!(cache.join(added).is_file(), "新增文件没同步到缓存");
    assert!(cache.join(CLAUDE_U1).is_file(), "无关的树被误删");
    run_scan(&roster.active, &store, &NullEvents, false).expect("rescan ok");
    assert_eq!(count_of(AgentId::Grok), 0, "远端删掉的 grok 会话还挂在库里");
    assert_eq!(
        count_of(AgentId::Codex),
        0,
        "远端卸掉的 codex 会话还挂在库里"
    );
    assert!(count_of(AgentId::ClaudeCode) >= claude_before);

    // ④ 连不上的 host:错误落库、缓存一字不动(不能把"连不上"当"远端空了")
    let down_cache = wake_core::remote::host_cache_dir(&db_dir, "down");
    touch(&down_cache.join(".claude/projects/p/keep.jsonl"), "{}\n");
    wake_core::remote::sync_hosts(&store, &["down".to_string()]);
    let down = host_row(&store, "down");
    let err = down
        .last_sync_error
        .expect("unreachable host must record an error");
    assert!(err.contains("Connection refused"), "{err}");
    assert!(down.last_sync_at.is_none());
    assert!(
        down_cache.join(".claude/projects/p/keep.jsonl").is_file(),
        "探测失败不得清缓存"
    );

    // ⑤ Remove host 的数据面:配置删掉 → roster 不再含该 host → 扫描把行按
    // "磁盘已删"出清 → 孤儿缓存清理只删它、不碰仍配置着的 down
    store.remove_remote_host("devbox").unwrap();
    let roster = create_adapter_roster_for(&store);
    assert!(
        roster.active.iter().all(|a| a.host() != "devbox"),
        "移除后的 host 仍在 roster 里"
    );
    run_scan(&roster.active, &store, &NullEvents, false).expect("rescan ok");
    assert_eq!(
        store.host_counts().unwrap().get("devbox"),
        None,
        "移除 host 后它的会话还在库里"
    );
    wake_core::remote::purge_orphan_caches(&store);
    assert!(!cache.exists(), "移除 host 的缓存目录没清");
    assert!(down_cache.exists(), "仍配置着的 host 缓存被误清");
}

/// Windows 远端(fake ssh 模拟 Windows 的 OpenSSH:认不出 uname、探测走
/// powershell、镜像走 tar.exe 流):系统家族探测与缓存、
/// PowerShell 探测、整树 tar 快照、树内删除传播、整棵源消失、exclude 挡凭证、
/// 连不上不误判,全部在一条管线上成立。tar 用本机 bsdtar(与 Windows 自带
/// tar.exe 同族);GNU tar 的 --exclude 匹配语义不同,复现不了这条管线,跳过。
#[test]
fn windows_remote_end_to_end() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bsdtar = std::process::Command::new("tar")
        .arg("--version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("bsdtar"))
        .unwrap_or(false);
    if !bsdtar {
        eprintln!("bsdtar not available; skipping windows remote sync e2e");
        return;
    }

    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    // 家目录带空格:ssh 把参数拼成一条远端命令,Windows 路径要自带双引号
    let home = tmp.path().join("remote home");
    let bin = tmp.path().join("bin");
    let local_home = tmp.path().join("local-home");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&local_home).unwrap();
    fs::create_dir_all(&home).unwrap();
    // 假 ssh:host 为 down 模拟连不上(ssh 的 255);uname 报"无法识别"、
    // powershell 探测直接吐测试写好的探测输出(真实脚本的形状由 remote.rs
    // 单测卡);tar 流交给本机 bsdtar 在假 home 里跑
    write_exec(
        &bin.join("ssh"),
        "#!/bin/sh\n\
         while [ $# -gt 0 ]; do case \"$1\" in -*) shift;; *) break;; esac; done\n\
         host=$1; shift\n\
         cmd=\"$*\"\n\
         if [ -n \"$WAKE_TEST_WIN_SSH_LOG\" ]; then printf '%s\\n' \"$cmd\" >> \"$WAKE_TEST_WIN_SSH_LOG\"; fi\n\
         if [ \"$host\" = down ]; then\n\
           echo 'ssh: connect to host down port 22: Connection refused' >&2; exit 255\n\
         fi\n\
         case \"$cmd\" in\n\
           \"uname -s\") echo \"uname : The term 'uname' is not recognized as the name of a cmdlet.\" >&2; exit 1;;\n\
           powershell\\ *) cat \"$WAKE_TEST_WIN_PROBE\";;\n\
           tar\\ *) exec sh -c \"$cmd\";;\n\
           *) echo \"fake ssh: unexpected command: $cmd\" >&2; exit 97;;\n\
         esac\n",
    );
    let probe_file = tmp.path().join("win-probe.txt");
    let ssh_log = tmp.path().join("ssh.log");
    std::env::set_var(
        "PATH",
        format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    common::isolate_home(&local_home);
    std::env::set_var("WAKE_TEST_WIN_PROBE", &probe_file);
    std::env::set_var("WAKE_TEST_WIN_SSH_LOG", &ssh_log);

    let claude_rel =
        ".claude/projects/-C-Users-dev-proj/11111111-aaaa-bbbb-cccc-000000000001.jsonl";
    let added_rel = ".claude/projects/-C-Users-dev-proj/eeeeeeee-aaaa-bbbb-cccc-00000000000e.jsonl";
    touch(&home.join(claude_rel), "{}\n");
    touch(
        &home.join(".codex/sessions/2026/12/29/rollout-2222.jsonl"),
        "{}\n",
    );
    // 凭证在白名单外,必须留在远端
    touch(&home.join(".codex/auth.json"), "NOT-A-REAL-SECRET");
    touch(&home.join(".openclaw/agents/a1/sessions/x.jsonl"), "{}\n");
    touch(
        &home.join(".openclaw/agents/a1/agent/auth-profiles.json"),
        "NOT-A-REAL-SECRET",
    );
    touch(
        &home.join(".openclaw/agents/a1/agent/openclaw-agent.sqlite"),
        "db",
    );
    touch(
        &home.join(".craft-agent/workspaces/w1/sessions/s1/session.jsonl"),
        "{}\n",
    );
    touch(
        &home.join(".craft-agent/workspaces/w1/sessions/s1/attachments/x.png"),
        "png",
    );
    touch(
        &home.join(".craft-agent/workspaces/w1/sources/s.json"),
        "secret",
    );
    touch(&home.join(".grok/sessions/abc/updates.jsonl"), "{}\n");
    touch(
        &home.join(".grok/sessions/abc/session_search.sqlite"),
        "index",
    );
    let present = [
        ".claude/projects",
        ".codex/sessions",
        ".openclaw/agents",
        ".craft-agent/workspaces",
        ".grok/sessions",
    ];
    write_windows_probe(&probe_file, &home, &present);

    let store = Arc::new(Store::open(&tmp.path().join("wake.db")).unwrap());
    store.add_remote_host("winbox").unwrap();
    store.add_remote_host("down").unwrap();
    let db_dir = store.db_dir().unwrap();
    let cache = wake_core::remote::host_cache_dir(&db_dir, "winbox");
    let winbox = || host_row(&store, "winbox");

    // ① 首次同步:先探系统家族(uname 失败 → PowerShell 探测脚本跑通即
    // Windows),再 tar 流镜像
    wake_core::remote::sync_hosts(&store, &["winbox".to_string()]);
    assert_eq!(winbox().last_sync_error, None);
    assert!(winbox().last_sync_at.is_some());
    assert_eq!(
        store.remote_host_os("winbox"),
        Some(wake_core::remote::RemoteOs::Windows),
        "系统家族没有记进库"
    );
    let log = fs::read_to_string(&ssh_log).unwrap();
    assert!(log.contains("uname -s"), "{log}");
    assert!(
        log.contains("powershell -NoProfile -NonInteractive -EncodedCommand"),
        "{log}"
    );
    assert!(
        log.contains(&format!("tar -cf - -C \"{}\"", home.to_string_lossy())),
        "带空格的家目录没带双引号: {log}"
    );
    assert!(cache.join(claude_rel).is_file());
    assert!(cache
        .join(".codex/sessions/2026/12/29/rollout-2222.jsonl")
        .is_file());
    assert!(!cache.join(".codex/auth.json").exists(), "凭证进了缓存");
    assert!(cache.join(".openclaw/agents/a1/sessions/x.jsonl").is_file());
    assert!(
        !cache
            .join(".openclaw/agents/a1/agent/auth-profiles.json")
            .exists(),
        "OpenClaw 凭证进了缓存"
    );
    assert!(
        !cache
            .join(".openclaw/agents/a1/agent/openclaw-agent.sqlite")
            .exists(),
        "OpenClaw 带凭证的库进了缓存"
    );
    assert!(cache
        .join(".craft-agent/workspaces/w1/sessions/s1/session.jsonl")
        .is_file());
    assert!(!cache.join(".craft-agent/workspaces/w1/sources").exists());
    assert!(!cache
        .join(".craft-agent/workspaces/w1/sessions/s1/attachments")
        .exists());
    assert!(cache.join(".grok/sessions/abc/updates.jsonl").is_file());
    assert!(!cache
        .join(".grok/sessions/abc/session_search.sqlite")
        .exists());
    assert!(!cache.join(".wake-incoming").exists(), "暂存目录没清");

    // ② 第二次同步:系统家族已缓存,不再试错 uname
    fs::write(&ssh_log, "").unwrap();
    wake_core::remote::sync_hosts(&store, &["winbox".to_string()]);
    assert_eq!(winbox().last_sync_error, None);
    let log = fs::read_to_string(&ssh_log).unwrap();
    assert!(!log.contains("uname -s"), "缓存了还试 uname: {log}");
    assert!(log.contains("powershell"), "{log}");
    assert!(log.contains("tar -cf -"), "{log}");

    // ③ 远端变化:树内删文件、新增文件、整棵源消失(探测列表里也拿掉)都要
    // 传播到缓存(整树快照 + 缺席清理)
    fs::remove_file(home.join(claude_rel)).unwrap();
    touch(&home.join(added_rel), "{}\n");
    fs::remove_dir_all(home.join(".grok/sessions")).unwrap();
    write_windows_probe(
        &probe_file,
        &home,
        &[
            ".claude/projects",
            ".codex/sessions",
            ".openclaw/agents",
            ".craft-agent/workspaces",
        ],
    );
    wake_core::remote::sync_hosts(&store, &["winbox".to_string()]);
    assert_eq!(winbox().last_sync_error, None);
    assert!(!cache.join(claude_rel).exists(), "树内删除未传播");
    assert!(cache.join(added_rel).is_file(), "新增文件没同步到缓存");
    assert!(
        !cache.join(".grok/sessions").exists(),
        "整棵源消失未传播到缓存"
    );

    // ④ 探测输出缺 %USERPROFILE%:报错,缓存一字不动
    fs::write(&probe_file, "Welcome\r\n.claude/projects\r\n").unwrap();
    wake_core::remote::sync_hosts(&store, &["winbox".to_string()]);
    let err = winbox()
        .last_sync_error
        .expect("probe without home must record an error");
    assert!(err.contains("USERPROFILE"), "{err}");
    assert!(cache.join(added_rel).is_file(), "探测失败不得清缓存");

    // ⑤ 连不上的 host:ssh 255 直接报错,不会误判成 POSIX 或 Windows
    wake_core::remote::sync_hosts(&store, &["down".to_string()]);
    let down = host_row(&store, "down");
    let err = down
        .last_sync_error
        .expect("unreachable host must record an error");
    assert!(err.contains("Connection refused"), "{err}");
    assert!(down.last_sync_at.is_none());
    assert_eq!(store.remote_host_os("down"), None);
}

/// 写一份 Windows 探测输出:`WAKE_HOME_B64=<home>` + 存在的白名单路径
fn write_windows_probe(path: &Path, home: &Path, present: &[&str]) {
    use std::io::Write as _;
    let mut child = std::process::Command::new("base64")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("base64");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(home.to_string_lossy().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let b64 = String::from_utf8(out.stdout).unwrap();
    let mut text = format!("WAKE_HOME_B64={}\r\n", b64.trim());
    for p in present {
        text.push_str(p);
        text.push_str("\r\n");
    }
    fs::write(path, text).unwrap();
}

fn count_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                count_files(&e.path())
            } else {
                1
            }
        })
        .sum()
}

/// 手动 live 检查:对着一台**真实** host(`~/.ssh/config` 别名,或 scratchpad
/// 里的 Docker 容器)跑同一条管线——真 ssh、真远端登录 shell、真 rsync 发送端,
/// 是假 ssh 覆盖不到的那一层。默认 ignore:
/// `WAKE_LIVE_REMOTE_HOST=<host> cargo test -p wake-core --test remote_sync live -- --ignored --nocapture`
/// 不做 fixture 级断言,只要求同步无错、缓存非空、扫描后有该 host 的会话入库,
/// 分家数量打印出来人工看。临时库与缓存都在 tempdir,不碰真实索引。
#[test]
#[ignore]
fn live_remote_host() {
    let Ok(host) = std::env::var("WAKE_LIVE_REMOTE_HOST") else {
        eprintln!("WAKE_LIVE_REMOTE_HOST not set; nothing to do");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let local_home = tmp.path().join("local-home");
    fs::create_dir_all(&local_home).unwrap();
    // 本地 roster 指向空 home(HOME 保留,ssh 要读 ~/.ssh)
    std::env::set_var("WAKE_HOME", &local_home);
    common::clear_agent_env_overrides();
    let store = Arc::new(Store::open(&tmp.path().join("wake.db")).unwrap());
    store.add_remote_host(&host).unwrap();
    let cache = wake_core::remote::host_cache_dir(&store.db_dir().unwrap(), &host);

    wake_core::remote::sync_hosts(&store, std::slice::from_ref(&host));
    let row = host_row(&store, &host);
    assert_eq!(row.last_sync_error, None, "sync failed");
    let files = count_files(&cache);
    eprintln!(
        "[live] {files} files mirrored from {host} into {}",
        cache.display()
    );
    assert!(files > 0, "cache is empty after a successful sync");

    let roster = create_adapter_roster_for(&store);
    run_scan(&roster.active, &store, &NullEvents, true).expect("scan ok");
    let (sessions, total) = store
        .list_sessions(&SessionFilter {
            include_archived: true,
            limit: 1000,
            ..Default::default()
        })
        .unwrap();
    let mut per_agent: std::collections::BTreeMap<&str, i64> = Default::default();
    for s in &sessions {
        assert_eq!(s.host, host, "{}", s.key);
        *per_agent.entry(s.agent.as_str()).or_default() += 1;
    }
    eprintln!("[live] {total} remote sessions from {host}: {per_agent:?}");
    assert!(total > 0, "no remote sessions indexed");
}
