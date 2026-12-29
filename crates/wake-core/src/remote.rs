//! 远程 host 的会话聚合(SSH,2026-09-01 阶段 1)。
//!
//! 形态:**同步到本地缓存,而不是远程直读**——`rsync` 把远程 home 下的会话
//! 数据树按白名单镜像到 `<索引库目录>/remotes/<host>/`,缓存树保持远程 home
//! 的相对布局,由 `adapters::remote::RemoteAdapter`(装饰器)以各家
//! `with_custom_root` 挂进 roster。adapter/解析器/FTS 对远程零感知。
//!
//! shell out 到系统 `ssh`/`rsync` 而不用 SSH 库:`~/.ssh/config` 的别名、
//! ProxyJump、IdentityAgent、ControlMaster 全部免费继承。`BatchMode=yes`
//! 确保 GUI 进程(无 TTY)绝不挂在交互认证上——密钥要么已在 agent 里,
//! 要么明确失败并把 stderr 记进 `remote_hosts.last_sync_error`。
//!
//! 一次同步 = **先探测再镜像**:`ssh host sh -c '…'` 逐个 `[ -e ]` 白名单
//! 路径,只把远端真实存在的交给 `rsync -R --delete`,远端整个不存在的在
//! 缓存里就地删掉。不能把整张白名单直接喂 rsync(2026-09-02 本机实测):
//! ①openrsync(macOS 15+ 的 /usr/bin/rsync)做发送端时,某个源连父目录
//! 都不存在会让它中止整份文件列表,排在后面的源全部静默不传,退出码却
//! 只是 23;②rsync 家族只要发送端遇到任何 I/O 错误(缺源即算)就整体跳过
//! 删除阶段——没有哪台机器各家全装,`--delete` 就永远不会生效。
//!
//! 同步跑在**独立于扫描的线程**(Workbench::spawn_remote_sync):本地扫描
//! 不等网络,不可达 host 只拖慢自己;缓存落盘由 watcher 增量收编,同步
//! 完成事件再补一轮增量兜底。
//!
//! 白名单只含**会话数据与其侧档**,绝不同步凭证(`.claude` 顶层、
//! `.codex/auth.json`、`.gemini/oauth_creds.json`、opencode 的 auth.json
//! 都不在名单上)。新增 adapter 必须在 `REMOTE_LAYOUTS` 补一行,契约测试
//! 卡全家覆盖。

use crate::db::Store;
use crate::models::AgentId;
use crate::services::terminal::sh_quote;
use std::path::{Path, PathBuf};

/// 一家 agent 在远程 home 下的数据布局。
pub struct RemoteAgentLayout {
    pub agent: AgentId,
    /// 缓存树内交给 `with_custom_root` 的目录(相对缓存根 = 相对远程 home)。
    /// 必须选"整形判据在目录**不存在**时也落到正确形态"的那一层——同步是
    /// 异步的,实例构造时缓存树可能还没落盘(各家判据见其 with_custom_root)
    pub mount: &'static str,
    /// rsync 白名单源(相对远程 home 的 POSIX 路径;目录整树,文件单拉)。
    /// SQLite 库连 `-wal` 一起拉(数据在 wal 里),`-shm` 是运行时产物不拉
    ///(缺了 sqlite_ro 的 copy 梯度兜底)。字符集限 `[A-Za-z0-9._/-]`——
    /// 它们不加引号直接进探测脚本(sh -c 单引号串内)与 rsync 源参数(单测卡)
    pub sync_paths: &'static [&'static str],
    /// rsync `--exclude` 模式(按文件名匹配,作用于整次同步)。凭证与本家不读的
    /// 大索引写在自己这一行——不放全局列表,新增带凭证的 agent 在这里声明
    pub exclude: &'static [&'static str],
}

/// 同步的各家的远程布局。远程主机按 Linux/macOS 默认路径假设(两平台一致,
/// 均为 home 相对;OpenCode 的 XDG 变体、CODEX_HOME 这类 env 覆盖在远端
/// 探测不到,阶段 1 不支持非默认远程布局)。
pub const REMOTE_LAYOUTS: &[RemoteAgentLayout] = &[
    RemoteAgentLayout {
        agent: AgentId::ClaudeCode,
        mount: ".claude/projects",
        sync_paths: &[".claude/projects"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Codex,
        // home 形态:sessions/archived_sessions/state_5.sqlite 全相对派生
        mount: ".codex",
        sync_paths: &[
            ".codex/sessions",
            ".codex/archived_sessions",
            ".codex/state_5.sqlite",
            ".codex/state_5.sqlite-wal",
            // 记忆:用户级 Markdown 与逐线程的整合库(list_memories 读);全局指令
            // AGENTS.md 与 rules/*.rules 同属 home 直属、不是凭证
            ".codex/memories",
            ".codex/memories_1.sqlite",
            ".codex/memories_1.sqlite-wal",
            ".codex/AGENTS.md",
            ".codex/rules",
        ],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Qoder,
        mount: ".qoder/projects",
        sync_paths: &[".qoder/projects"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Copilot,
        // 目录层:db = <mount>/session-store.db(is_file 判据对未同步目录失真)
        mount: ".copilot",
        sync_paths: &[".copilot/session-store.db", ".copilot/session-store.db-wal"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Cursor,
        // 只覆盖 CLI 源。Cursor 还有一个 IDE 源(adapters/cursor_ide.rs,
        // `globalStorage/state.vscdb`),**不在远程同步范围内**:本表每个
        // AgentId 一行、create_remote_adapters 按 agent 取首个模板,同家第二
        // 个源拿不到自己的行;且该库路径含空格,过不了下方
        // `sync_paths_are_shell_safe`(路径不加引号直接进 sh -c 与 rsync)。
        // 要补齐得先给同步管线加引用机制,是独立改动(2026-09-14 review)
        mount: ".cursor/projects",
        sync_paths: &[".cursor/projects"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Opencode,
        // custom_db_paths 对目录给出 stable + next 两个固定候选
        mount: ".local/share/opencode",
        sync_paths: &[
            ".local/share/opencode/opencode.db",
            ".local/share/opencode/opencode.db-wal",
            ".local/share/opencode/opencode-next.db",
            ".local/share/opencode/opencode-next.db-wal",
        ],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Kiro,
        mount: ".kiro/sessions/cli",
        sync_paths: &[".kiro/sessions/cli"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Gemini,
        // tmp 层:projects.json 由 parent 派生(.gemini 顶层有凭证,不整树同步)
        mount: ".gemini/tmp",
        sync_paths: &[".gemini/tmp", ".gemini/projects.json"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Pi,
        mount: ".pi/agent/sessions",
        sync_paths: &[".pi/agent/sessions"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Omp,
        mount: ".omp/agent/sessions",
        sync_paths: &[".omp/agent/sessions"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Grok,
        // sessions 目录名判据 → home=parent,summary/chat_history 都在树内
        mount: ".grok/sessions",
        sync_paths: &[".grok/sessions"],
        // Grok 自家的搜索索引库,量大且 Wake 不读
        exclude: &["session_search.sqlite*"],
    },
    RemoteAgentLayout {
        agent: AgentId::Kimi,
        mount: ".kimi-code/sessions",
        sync_paths: &[".kimi-code/sessions", ".kimi-code/session_index.jsonl"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Antigravity,
        // `.gemini` 层:with_custom_root 按目录名认出整套布局(会话索引 + 三个 app 数据
        // 目录下的 brain 转录),未同步时目录还不存在也不失真。brain 只拉会话目录,
        // 浏览器子代理的临时录屏不拉;凭证(oauth_creds.json 等)不在白名单里
        mount: ".gemini",
        sync_paths: &[
            ".gemini/antigravity-cli/conversation_summaries.db",
            ".gemini/antigravity-cli/conversation_summaries.db-wal",
            ".gemini/antigravity/brain",
            ".gemini/antigravity-ide/brain",
            ".gemini/antigravity-cli/brain",
        ],
        exclude: &["brain/tempmediaStorage"],
    },
    RemoteAgentLayout {
        agent: AgentId::Dsh,
        mount: ".dsh/sessions",
        sync_paths: &[".dsh/sessions"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Hermes,
        // 库所在目录层:db = <mount>/state.db(profiles 多档案不同步)
        mount: ".hermes",
        sync_paths: &[".hermes/state.db", ".hermes/state.db-wal"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Openclaw,
        // agents/<id>/ 整树,exclude 挡掉每个 agent 目录里的凭证:auth-profiles.json
        // 与 openclaw-agent.sqlite(库内 auth_profile_store 表存着 API key/OAuth
        // token,会话与凭证同库,只能整库不拉)——远程 OpenClaw 因此只覆盖旧版
        // sessions/*.jsonl 转录
        mount: ".openclaw/agents",
        sync_paths: &[".openclaw/agents"],
        exclude: &["auth-profiles.json", "openclaw-agent.sqlite*"],
    },
    RemoteAgentLayout {
        agent: AgentId::Codebuddy,
        mount: ".codebuddy/projects",
        sync_paths: &[".codebuddy/projects"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Workbuddy,
        mount: ".workbuddy/projects",
        sync_paths: &[".workbuddy/projects"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::QwenWork,
        mount: ".qwenworkcn/projects",
        sync_paths: &[".qwenworkcn/projects"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Finch,
        // 只要会话转录:.finch 同层还有 auth/(凭证)、mcp/ 与 state/ 的 app.db(设置、Bot、
        // 用量),都不在白名单里。标题与工作目录都在转录自己的事件里,pi/sessions.db 这个
        // 索引库不拉(库变更本来也不在监听范围)
        mount: ".finch/pi/sessions",
        sync_paths: &[".finch/pi/sessions"],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Zcode,
        // home 形态:cli/db/db.sqlite、v2/tasks-index.sqlite 与 cli/memories 全相对
        // 派生。只拉两个库文件 + 记忆目录(里面只有 Markdown)——凭证
        // (v2/credentials.json)与网络 CA 私钥(v2/certs/)不在白名单里就不会被碰
        mount: ".zcode",
        sync_paths: &[
            ".zcode/cli/db/db.sqlite",
            ".zcode/cli/db/db.sqlite-wal",
            ".zcode/v2/tasks-index.sqlite",
            ".zcode/v2/tasks-index.sqlite-wal",
            ".zcode/cli/memories",
        ],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::CraftAgents,
        // 工作区集合层(远端建在默认位置之外的工作区同步不到)。只要每个会话的
        // session.jsonl 与 meta/ 里的回合锚点:工作区的 sources/ 是源配置(可能带 OAuth
        // client secret;凭证本体 credentials.enc 在 home 直属、不在白名单里),
        // automations.json 可能带 webhook 头;会话目录里的附件 / 下载 / 数据 / 长回复 /
        // 计划 / 缩小过的图片(tmp)/ 源服务存下的大响应(responses)与引擎原料
        // (.pi-sessions、.pi-agent——Pi 的 agentDir 默认放 auth.json)量大且不读。模式带
        // 层级:不带 `/` 的 rsync 模式按文件名全树匹配,`data` / `sources` 这种泛名会把
        // 同名的工作区整个漏掉(默认位置下叫 "Data" 的工作区目录就是 data/)
        mount: ".craft-agent/workspaces",
        sync_paths: &[".craft-agent/workspaces"],
        exclude: &[
            "workspaces/*/sources",
            "workspaces/*/skills",
            "workspaces/*/automations.json",
            "workspaces/*/events.jsonl",
            "workspaces/*/sessions/*/attachments",
            "workspaces/*/sessions/*/downloads",
            "workspaces/*/sessions/*/data",
            "workspaces/*/sessions/*/long_responses",
            "workspaces/*/sessions/*/plans",
            "workspaces/*/sessions/*/tmp",
            "workspaces/*/sessions/*/responses",
            "workspaces/*/sessions/*/.pi-sessions",
            "workspaces/*/sessions/*/.pi-agent",
            "session.jsonl.tmp",
        ],
    },
    RemoteAgentLayout {
        agent: AgentId::Devin,
        // `cli/sessions.db` 是会话与正文的唯一来源(转录也在库里,transcripts/
        // 是导出副本不拉);凭证在 ~/.config/devin 下、不在数据根里,
        // session_locks/_versions/logs 不进白名单
        mount: ".local/share/devin",
        sync_paths: &[
            ".local/share/devin/cli/sessions.db",
            ".local/share/devin/cli/sessions.db-wal",
        ],
        exclude: &[],
    },
    RemoteAgentLayout {
        agent: AgentId::Kilo,
        // **只覆盖旧版扩展**:Remote-SSH 下扩展跑在远端,任务目录落在远端的
        // vscode-server 用户数据里。新版的 `.local/share/kilo/kilo.db` 不拉——Kilo 每次
        // 启动都把 auth.json 里的 API key / 登录 token 对账进同一个库的 credential 表,
        // 还有存 access / refresh token 的 account 表;SQLite 是整文件,拉会话就得连凭证
        // 一起拷到本机(OpenClaw 的库同样因此不拉)。globalStorage 的 state.vscdb
        // 也不拉(里面有加密的 secret:// 项),缺 history_item.json 的老任务改从正文推
        // 标题与工作区。挂载点按目录名(扩展 id)定形,不看存在性
        mount: ".vscode-server/data/User/globalStorage/kilocode.kilo-code",
        sync_paths: &[".vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks"],
        // 每个任务目录里的 checkpoints/ 是整份影子 git 仓库,量大且不读
        exclude: &["kilocode.kilo-code/tasks/*/checkpoints"],
    },
    RemoteAgentLayout {
        agent: AgentId::Droid,
        // sessions 目录层:转录与每个会话的 `<id>.settings.json`(模型、token、归档)都在树里。
        // 会话附件(`<id>/attachments`)与 settings 的 `.bak` 备份不读;登录态与自带 key 的模型
        // 配置(~/.factory/settings.json)不在这棵树里
        mount: ".factory/sessions",
        sync_paths: &[".factory/sessions"],
        exclude: &["sessions/*/attachments", "*.settings.json.bak"],
    },
];

/// 有意不做远程同步的家:不进 REMOTE_LAYOUTS,也就没有远程实例。覆盖测试要求每家在两张表里
/// 恰好出现一次——新加的家漏写白名单在测试里爆,而不是静默不同步
pub const NOT_SYNCED: &[AgentId] = &[
    // 本机那份是云端对话的缓存:另一台机器上的 app 缓存着同一批对话,同步过来同一个对话会按 host
    // 各列一遍(副本去重的域含 host)。缓存目录名带空格是次要的,白名单补上引号也不该同步
    AgentId::GrokBot,
    // 会话只在 mimocode.db 里,同一个库还有存 access / refresh token 的 account 表;SQLite 是
    // 整文件,拉会话就得连凭证一起拷到本机(Kilo 新版的 kilo.db 与 OpenClaw 的库同样因此不拉)
    AgentId::MimoCode,
    // 豆包电脑版只有 macOS / Windows 版,远程 host 上没有它;会话目录又在 Chromium profile 里,
    // 旁边就是 Cookies、Login Data
    AgentId::DoubaoWork,
    // Alma 的会话只在 chat_threads.db 里,同一个库还有 providers(API key)、secrets、MCP 的
    // OAuth token、邮箱账号与屏幕活动的 OCR 记录;拉会话就得连这些一起拷到本机
    AgentId::Alma,
];

/// host 名合法性:进 session key 作中段(不能有 ':')、直接作为 ssh/rsync
/// 目标(不能以 '-' 开头——那会被当作命令行选项,是参数注入面)。允许
/// `user@host`、别名、IPv4;IPv6 字面量请在 `~/.ssh/config` 里包一个别名。
pub fn valid_host_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// 删掉 `remotes/` 下不再对应任何已配置 host 的缓存目录。同步进行中被
/// Remove 的 host,其 rsync 无法取消、会把刚删的目录写回——每轮同步收工
/// 后按配置表裁决一次,幂等自愈(该目录树只有 Wake 自己写)。
pub fn purge_orphan_caches(store: &Store) {
    let Some(db_dir) = store.db_dir() else { return };
    let known: std::collections::HashSet<String> = store
        .list_remote_hosts()
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.name)
        .collect();
    let Ok(entries) = std::fs::read_dir(remotes_dir(&db_dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_none_or(|n| !known.contains(n)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// 全部镜像的根:`<索引库目录>/remotes/`
fn remotes_dir(db_dir: &Path) -> PathBuf {
    db_dir.join("remotes")
}

/// 单 host 的缓存树(各 host 挂在 `<索引库目录>/remotes/<host>/` 下)。
pub fn host_cache_dir(db_dir: &Path, host: &str) -> PathBuf {
    remotes_dir(db_dir).join(host)
}

/// 全部镜像(`<db 目录>/remotes/`)的磁盘占用。Settings → Data 的 Storage 行把它
/// 并进索引库的大小——"Wake 在这台机器上占了多少盘"得含镜像(0.4.0 遗留)。
/// 逐文件 stat,几千个文件也是毫秒级;调用方别放进每帧的 render,目录不存在即 0
pub fn cache_bytes(db_dir: &Path) -> u64 {
    walkdir::WalkDir::new(remotes_dir(db_dir))
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

/// ssh 的批处理选项:探测与 rsync 的 `-e` 同一份——认证/超时行为两步一致,
/// 探测过了 rsync 就不会再卡在认证上
const SSH_OPTS: [&str; 2] = ["-oBatchMode=yes", "-oConnectTimeout=10"];

/// 远程主机的系统家族。POSIX(Linux/macOS)沿用 `sh -c` 探测 + rsync 镜像;
/// Windows 的 OpenSSH 默认 shell 是 cmd.exe 或 PowerShell,没有 sh、也没有
/// rsync,所以探测改走 PowerShell、镜像改走系统自带的 `tar.exe`(bsdtar,
/// Windows 10 1803+ 随系统提供)流式快照。探测结果缓存在 `remote_hosts.os`,
/// 不每次同步都试错。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOs {
    Posix,
    Windows,
}

impl RemoteOs {
    pub fn as_str(self) -> &'static str {
        match self {
            RemoteOs::Posix => "posix",
            RemoteOs::Windows => "windows",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "posix" => Some(RemoteOs::Posix),
            "windows" => Some(RemoteOs::Windows),
            _ => None,
        }
    }
}

/// 白名单全部 sync_paths,按 REMOTE_LAYOUTS 顺序(探测脚本、rsync 源列表、
/// 缺席清理三处同序)
fn all_sync_paths() -> impl Iterator<Item = &'static str> {
    REMOTE_LAYOUTS
        .iter()
        .flat_map(|layout| layout.sync_paths.iter().copied())
}

/// 远端存在性探测的 ssh 参数(不含程序名)。远端命令是一整条
/// `sh -c '…'`:ssh 把它交给登录 shell 再解析,单引号串在 fish/csh 里同样
/// 原样传给 sh,循环语法不依赖登录 shell 方言(quote 走 terminal::sh_quote,
/// 与本地/远程 resume 命令同一实现)。存在的路径按行回显;循环体用 if 而非
/// `&&`,末项缺席不会把命令退出码带成非零——非零退出只表示 ssh 本身失败
///(认证/不可达/远端无 sh)。
fn probe_args(host: &str) -> Vec<String> {
    let list = all_sync_paths().collect::<Vec<_>>().join(" ");
    let script =
        format!("for p in {list}; do if [ -e \"$p\" ]; then printf \"%s\\n\" \"$p\"; fi; done");
    ssh_args(host, &format!("sh -c {}", sh_quote(&script)))
}

/// 一条远端命令的 ssh 参数:`SSH_OPTS` + host + 远端命令。ssh 把参数用空格
/// 拼成一条命令串交给远端登录 shell,所以带空格的远端路径要由调用方自己带引号
fn ssh_args(host: &str, remote: &str) -> Vec<String> {
    SSH_OPTS
        .iter()
        .map(|s| s.to_string())
        .chain([host.to_string(), remote.to_string()])
        .collect()
}

/// 远端是 POSIX 还是 Windows。先问 `uname -s`:POSIX 上必成功;Windows 的
/// 默认 shell(cmd / PowerShell)认不出 uname,非零退出后再跑一遍 PowerShell
/// 探测脚本本身——能跑通并报出家目录的就是 Windows(POSIX 远端没有
/// powershell,同样非零退出)。ssh 自己的失败(255 = 连接/认证)直接报错,
/// 不当成"不是 POSIX"。
///
/// 不用 `cmd /c ver` 判 Windows:Windows OpenSSH 把命令串交给 `cmd.exe /c`
/// 时会再套一层引号,`cmd /c ver` 被拆成 `'ver"'`(2026-12-29 真机实测)。
fn detect_remote_os(host: &str) -> Result<RemoteOs, String> {
    let output = run_tool("ssh", "OpenSSH", &ssh_args(host, "uname -s"), None)?;
    if output.status.success() {
        return Ok(RemoteOs::Posix);
    }
    if output.status.code() == Some(255) {
        return Err(exit_error("ssh", &output));
    }
    let output = run_tool("ssh", "OpenSSH", &windows_probe_args(host), None)?;
    if output.status.success()
        && parse_windows_probe(&String::from_utf8_lossy(&output.stdout)).is_ok()
    {
        return Ok(RemoteOs::Windows);
    }
    Err(exit_error("ssh", &output))
}

/// PowerShell 脚本 → `-EncodedCommand` 参数(UTF-16LE + base64)。编码后的参数
/// 只有 base64 字符,不依赖远端默认 shell 是 cmd 还是 PowerShell 的引号规则,
/// 也不怕脚本里的 `$`、引号被外层 PowerShell 提前展开
fn powershell_encoded(script: &str) -> String {
    use base64::Engine as _;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "\"{}\"",
        base64::engine::general_purpose::STANDARD.encode(utf16)
    )
}

/// Windows 探测脚本。存在的路径按行回显(白名单项都是 ASCII,不受远端代码页
/// 影响);家目录 `%USERPROFILE%` 可能含中文,以 base64(UTF-8)回传,避免
/// PowerShell 5.1 重定向输出的代码页把非 ASCII 字符编坏
fn windows_probe_script() -> String {
    let list = all_sync_paths()
        .map(|p| format!("'{p}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; \
         Write-Output ('WAKE_HOME_B64=' + [Convert]::ToBase64String(\
         [System.Text.Encoding]::UTF8.GetBytes($env:USERPROFILE))); \
         foreach ($p in @({list})) {{ \
         if (Test-Path -LiteralPath (Join-Path $env:USERPROFILE $p)) {{ Write-Output $p }} }}"
    )
}

fn windows_probe_args(host: &str) -> Vec<String> {
    SSH_OPTS
        .iter()
        .map(|s| s.to_string())
        .chain([
            host.to_string(),
            "powershell".to_string(),
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-EncodedCommand".to_string(),
            powershell_encoded(&windows_probe_script()),
        ])
        .collect()
}

/// Windows 探测的输出:`%USERPROFILE%` 与按白名单顺序确认存在的路径
struct WindowsProbe {
    home: String,
    present: Vec<&'static str>,
}

fn parse_windows_probe(stdout: &str) -> Result<WindowsProbe, String> {
    use base64::Engine as _;
    let home = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("WAKE_HOME_B64="))
        .and_then(|b64| {
            base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .ok()
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "remote Windows probe did not report %USERPROFILE%".to_string())?;
    Ok(WindowsProbe {
        home,
        present: present_remote_paths(stdout),
    })
}

/// 远端路径要经 ssh 拼成一条命令串,含空格/特殊字符时自带双引号(cmd 与
/// PowerShell 都按双引号切参数);Windows 路径里的 `"` 非法,直接去掉
fn quote_remote_arg(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '\\' | '/' | ':' | '.' | '_' | '-'));
    if safe {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('"', ""))
    }
}

/// 单 host 的 Windows tar 参数(不含程序名)。`tar -cf - -C <home> …` 把
/// 探测确认存在的源整树流到 stdout,不写远端任何东西。`--exclude` 的语义
/// 与 rsync 那套模式对齐(bsdtar 按路径后缀/通配匹配,已按同一份 exclude
/// 实测);tar.exe 在 Windows 10 1803+ 随系统提供。
fn windows_tar_args(host: &str, home: &str, paths: &[&str]) -> Vec<String> {
    let mut args = SSH_OPTS
        .iter()
        .map(|s| s.to_string())
        .chain([
            host.to_string(),
            "tar".to_string(),
            "-cf".to_string(),
            "-".to_string(),
            "-C".to_string(),
            quote_remote_arg(home),
        ])
        .collect::<Vec<_>>();
    args.extend(
        REMOTE_LAYOUTS
            .iter()
            .flat_map(|l| l.exclude.iter())
            .map(|pat| format!("--exclude={pat}")),
    );
    args.extend(paths.iter().map(|p| p.to_string()));
    args
}

/// 探测输出 → 白名单顺序的存在路径。只认与白名单**逐字相等**的行:远端
/// rc 文件的 echo、MOTD、警告之类都不能变成 rsync 的源参数。
fn present_remote_paths(stdout: &str) -> Vec<&'static str> {
    let lines: std::collections::HashSet<&str> = stdout.lines().map(str::trim).collect();
    all_sync_paths().filter(|p| lines.contains(p)).collect()
}

/// 单 host 的 rsync 参数(不含程序名),`paths` 是探测确认存在的源。纯函数,
/// 单测卡命令形状。`-R`(--relative)让 `host:./<相对路径>` 在目标重建相对
/// 布局;`--delete` 让远程删除传播到缓存(watcher 收 Remove 后清库内行)——
/// 它只作用于各源树**内部**,整棵源消失由 sync_host 的缺席清理负责。
fn rsync_args(host: &str, paths: &[&str]) -> Vec<String> {
    // -a enables special files. Override it afterwards: sockets/FIFOs carry no
    // session data, and recreating sockets under a long cache path can exceed
    // sun_path and abort openrsync's receiver (#47).
    let mut args = vec![
        "-az".to_string(),
        "-R".to_string(),
        "--delete".to_string(),
        "--no-specials".to_string(),
    ];
    args.extend(
        REMOTE_LAYOUTS
            .iter()
            .flat_map(|l| l.exclude.iter())
            .map(|pat| format!("--exclude={pat}")),
    );
    args.extend([
        "--timeout=120".to_string(),
        "-e".to_string(),
        format!("ssh {}", SSH_OPTS.join(" ")),
    ]);
    args.extend(paths.iter().map(|path| format!("{host}:./{path}")));
    // 目标由子进程的 cwd 指定。Windows 的 C:\... / C:/... 会被 rsync
    // 当作 host:path,与远端源一起触发 "both be remote" (#56)。
    args.push(".".to_string());
    args
}

/// 同步指定 host(调用方给"全部启用的"或单个新加的)。**绝不 panic、绝不
/// Err**——任何失败只记进 `remote_hosts.last_sync_error`,面板展示,后续
/// 扫描照常消费既有缓存。各 host 的同步彼此独立(纯网络等待),并行跑,
/// 总耗时 = 最慢一台而非各台之和;状态写库经 write Mutex 天然串行。
pub fn sync_hosts(store: &Store, names: &[String]) {
    let Some(db_dir) = store.db_dir() else {
        return;
    };
    std::thread::scope(|scope| {
        for name in names {
            let dest = host_cache_dir(&db_dir, name);
            scope.spawn(move || {
                // 已入库的 host 也再卡一道:老库可能被未来版本写入过更宽的名字
                let error = if valid_host_name(name) {
                    match sync_host(name, &dest, store.remote_host_os(name)) {
                        Ok(os) => {
                            // 探测出的系统家族记进库:后续同步不再多花一轮 ssh 试错
                            let _ = store.set_remote_host_os(name, os);
                            None
                        }
                        Err(e) => Some(e),
                    }
                } else {
                    Some("invalid host name".to_string())
                };
                let _ = store.record_remote_sync(name, error.as_deref());
            });
        }
    });
}

/// 单 host 的一次同步:探测 → 缺席清理 → 镜像(POSIX 走 rsync,Windows 走
/// tar 流)。探测失败即整体失败,缓存一字不动(不能把"连不上"当成"远端空了"
/// 去清缓存)。返回本次使用的系统家族,由调用方写回 `remote_hosts.os`。
///
/// POSIX 分支:探测到 rsync 之间隔着一次握手,远端 agent 恰好在这个空档
/// 退出会把 `-wal` 之类删掉,rsync 对命令行源 link_stat 失败报 23 且整轮
/// 跳过 --delete——只含 ENOENT 的 23 重探一轮再镜像(第二轮拿到的源集合
/// 已经是消失后的),第二轮结果照实报。
fn sync_host(host: &str, dest: &Path, os: Option<RemoteOs>) -> Result<RemoteOs, String> {
    if let Err(e) = std::fs::create_dir_all(dest) {
        return Err(format!("cannot create cache dir {}: {e}", dest.display()));
    }
    let os = match os {
        Some(os) => os,
        None => detect_remote_os(host)?,
    };
    match os {
        RemoteOs::Posix => sync_host_posix(host, dest)?,
        RemoteOs::Windows => sync_host_windows(host, dest)?,
    }
    Ok(os)
}

fn sync_host_posix(host: &str, dest: &Path) -> Result<(), String> {
    let mut retried = false;
    loop {
        let present = probe_remote(host)?;
        // 远端整个不存在的白名单项(该家卸了、库被清了):镜像也删。rsync 的
        // --delete 只作用于它拿到的源树内部,整棵源消失只有这里能传播
        for path in all_sync_paths() {
            if !present.contains(&path) {
                remove_cached(&dest.join(path))?;
            }
        }
        if present.is_empty() {
            return Ok(());
        }
        match run_rsync(host, dest, &present) {
            Ok(()) => return Ok(()),
            Err(RsyncError::SourcesVanished(_)) if !retried => retried = true,
            Err(RsyncError::SourcesVanished(msg) | RsyncError::Other(msg)) => return Err(msg),
        }
    }
}

/// Windows 分支:PowerShell 探测 → 缺席清理 → `tar -cf -` 流式快照。
/// 快照是整树传输(不是增量),换来的是不依赖远端装任何东西(Windows 10
/// 1803+ 自带 tar.exe),且远端只读。
fn sync_host_windows(host: &str, dest: &Path) -> Result<(), String> {
    let probe = probe_windows_remote(host)?;
    for path in all_sync_paths() {
        if !probe.present.contains(&path) {
            remove_cached(&dest.join(path))?;
        }
    }
    if probe.present.is_empty() {
        return Ok(());
    }
    pull_windows_snapshot(host, dest, &probe.home, &probe.present)
}

fn probe_windows_remote(host: &str) -> Result<WindowsProbe, String> {
    let output = run_tool("ssh", "OpenSSH", &windows_probe_args(host), None)?;
    classify("ssh", &output, &[])?;
    parse_windows_probe(&String::from_utf8_lossy(&output.stdout))
}

/// 把 Windows 远端的白名单源拉成一份 tar 快照,解到缓存里的暂存目录,
/// 成功后逐项替换旧缓存。等价于 rsync 的 `--delete`:远端删掉的文件不会
/// 留在缓存里;中途任何一步失败,旧缓存一字不动。
fn pull_windows_snapshot(
    host: &str,
    dest: &Path,
    home: &str,
    present: &[&'static str],
) -> Result<(), String> {
    let staging = dest.join(".wake-incoming");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|e| format!("cannot create staging dir {}: {e}", staging.display()))?;
    if let Err(e) = pull_tar_stream(host, home, present, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    for path in present {
        let staged = staging.join(path);
        if std::fs::symlink_metadata(&staged).is_err() {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("remote tar stream is missing {path}"));
        }
        let target = dest.join(path);
        remove_cached(&target)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create cache dir {}: {e}", parent.display()))?;
        }
        std::fs::rename(&staged, &target)
            .map_err(|e| format!("cannot move synced {} into place: {e}", target.display()))?;
    }
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

/// 起 `ssh … tar -cf -` 与本地 `tar -xf -`,把远端 tar 流直接解进 `staging`。
/// 两条 stderr 各自在后台线程里收,避免任一边写满管道互相卡死。
fn pull_tar_stream(host: &str, home: &str, present: &[&str], staging: &Path) -> Result<(), String> {
    let mut ssh = std::process::Command::new("ssh")
        .args(windows_tar_args(host, home, present))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| spawn_error("ssh", "OpenSSH", &e))?;
    let ssh_stdout = ssh.stdout.take().expect("ssh stdout is piped");
    let ssh_stderr = drain_pipe(ssh.stderr.take().expect("ssh stderr is piped"));
    let mut tar = std::process::Command::new("tar")
        .args(["-xf", "-", "-C"])
        .arg(staging)
        .stdin(std::process::Stdio::from(ssh_stdout))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| spawn_error("tar", "tar", &e))?;
    let tar_stderr = drain_pipe(tar.stderr.take().expect("tar stderr is piped"));
    let tar_status = tar.wait().map_err(|e| format!("failed to run tar: {e}"))?;
    let ssh_status = ssh.wait().map_err(|e| format!("failed to run ssh: {e}"))?;
    let tar_err = tar_stderr.join().unwrap_or_default();
    let ssh_err = ssh_stderr.join().unwrap_or_default();
    // 远端 tar 出错时 ssh 非零退出、stderr 带远端原话,比本地 tar 报的
    // "Unrecognized archive format" 有用;本地 tar 自己出错(磁盘满等)且
    // 远端正常时,报 tar 的错误
    if !ssh_status.success() && !ssh_err.is_empty() {
        return Err(status_error("ssh", ssh_status.code(), &ssh_err));
    }
    if !tar_status.success() {
        return Err(status_error("tar", tar_status.code(), &tar_err));
    }
    if !ssh_status.success() {
        return Err(status_error("ssh", ssh_status.code(), &ssh_err));
    }
    Ok(())
}

/// 后台读空一条管道(ssh / tar 的 stderr)
fn drain_pipe(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
        buf
    })
}

/// 起子进程失败:不在 PATH 给安装提示,其余给原因(与 run_tool 同一套口径)
fn spawn_error(bin: &str, install_hint: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!("{bin} not found on PATH — install {install_hint} to sync remote hosts")
    } else {
        format!("failed to run {bin}: {e}")
    }
}

/// 删缓存里的一个白名单项(目录整树 / 单文件),不存在即无事;删不掉(权限、
/// 锁着的库文件、瞬时 I/O 错误)要当同步失败上报——否则远端已删的会话留在
/// 缓存和索引里,面板却显示同步成功
fn remove_cached(path: &Path) -> Result<(), String> {
    let not_found = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if not_found(&e) => return Ok(()),
        Err(e) => {
            return Err(format!(
                "cannot inspect stale cache {}: {e}",
                path.display()
            ))
        }
    };
    let removed = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match removed {
        Ok(()) => Ok(()),
        Err(e) if not_found(&e) => Ok(()),
        Err(e) => Err(format!("cannot remove stale cache {}: {e}", path.display())),
    }
}

/// 起 ssh 探测。ssh 非零退出(255 = 连接/认证失败)整体报错,stderr 末几行
/// 是用户能看懂的原话("Permission denied (publickey)"、"Host key
/// verification failed")
fn probe_remote(host: &str) -> Result<Vec<&'static str>, String> {
    let output = run_tool("ssh", "OpenSSH", &probe_args(host), None)?;
    classify("ssh", &output, &[])?;
    Ok(present_remote_paths(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

enum RsyncError {
    /// 只含 ENOENT 的 exit 23:探测过的源在传输前消失(附 rsync 原话,
    /// 调用方重探失败时照实报)
    SourcesVanished(String),
    Other(String),
}

/// 起 rsync。源已经过探测,缺源不再是常态:0 = 全量成功;24(传输中源文件
/// 消失,agent 正在写,下轮自愈)算软成功;23 是"部分传输失败"泛码——错误
/// 行全是 ENOENT 时是探测后消失的源,交调用方重探,权限/读错误同样报 23,
/// 照常报错(记成功会隐藏真实缺数据)。
fn run_rsync(host: &str, dest: &Path, paths: &[&str]) -> Result<(), RsyncError> {
    let output = run_tool("rsync", "rsync", &rsync_args(host, paths), Some(dest))
        .map_err(RsyncError::Other)?;
    if output.status.code() == Some(23) && only_missing_sources(&output.stderr) {
        return Err(RsyncError::SourcesVanished(exit_error("rsync", &output)));
    }
    classify("rsync", &output, &[24]).map_err(RsyncError::Other)
}

/// rsync 的错误行是否**全部**是"源不存在"。GNU rsync 报
/// `rsync: [sender] link_stat "…" failed: No such file or directory (2)`,
/// openrsync 报 `rsync(pid): error: …: (l)stat: No such file or directory`;
/// 总结行(some files/attrs were not transferred)不算错误行;一行错误都
/// 没有的 23 不认(形状未知,当真错误报)
fn only_missing_sources(stderr: &[u8]) -> bool {
    let stderr = String::from_utf8_lossy(stderr);
    let mut errors = stderr
        .lines()
        .filter(|l| l.contains("rsync") && (l.contains("error") || l.contains("failed")))
        .filter(|l| !l.contains("some files/attrs were not transferred"))
        .peekable();
    errors.peek().is_some() && errors.all(|l| l.contains("No such file or directory"))
}

/// 起一个外部工具:程序不在 PATH → 安装提示,起不来 → 原因;退出码不在这里
/// 裁决(见 classify),调用方还要看原始 stderr
fn run_tool(
    bin: &str,
    install_hint: &str,
    args: &[String],
    working_dir: Option<&Path>,
) -> Result<std::process::Output, String> {
    let mut command = std::process::Command::new(bin);
    command.args(args).stdin(std::process::Stdio::null());
    if let Some(dir) = working_dir {
        // 每个 host 并行同步,只能设置子进程 cwd,不能改整个 Wake 进程的 cwd。
        command.current_dir(dir);
    }
    let output = command.output();
    match output {
        Ok(o) => Ok(o),
        // Remove host 可能同时删掉缓存目录;这种启动失败不是缺少 rsync。
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound && working_dir.is_none_or(Path::is_dir) =>
        {
            Err(format!(
                "{bin} not found on PATH — install {install_hint} to sync remote hosts"
            ))
        }
        Err(e) => Err(format!("failed to run {bin}: {e}")),
    }
}

/// 退出码归类:{0} ∪ `soft_ok` 通过,其余给 exit_error
fn classify(bin: &str, output: &std::process::Output, soft_ok: &[i32]) -> Result<(), String> {
    match output.status.code() {
        Some(0) => Ok(()),
        Some(c) if soft_ok.contains(&c) => Ok(()),
        _ => Err(exit_error(bin, output)),
    }
}

/// `<bin> exited with N: <stderr 末几行>`——ssh/rsync 都把决定性错误留在
/// 最后,字符封顶防单行巨量输出
fn exit_error(bin: &str, output: &std::process::Output) -> String {
    status_error(bin, output.status.code(), &output.stderr)
}

fn status_error(bin: &str, code: Option<i32>, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let mut lines: Vec<&str> = stderr.trim().lines().rev().take(3).collect();
    lines.reverse();
    let tail: String = lines.join("; ").chars().take(500).collect();
    match code {
        Some(c) => format!("{bin} exited with {c}: {tail}"),
        None => format!("{bin} terminated by signal: {tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_sources_recognizes_both_rsync_dialects() {
        // GNU rsync(Linux 远端做发送端,经本地客户端转出)
        let gnu = b"rsync: [sender] link_stat \"/home/u/.codex/state_5.sqlite-wal\" failed: No such file or directory (2)\n\
                    rsync error: some files/attrs were not transferred (see previous errors) (code 23) at main.c(1338)\n";
        assert!(only_missing_sources(gnu));
        // openrsync(macOS 远端做发送端)
        let openrsync =
            b"rsync(63771): error: .codex/state_5.sqlite-wal: (l)stat: No such file or directory\n";
        assert!(only_missing_sources(openrsync));
        // 混进一条权限错误就不算"只是消失"
        let mixed = b"rsync: [sender] link_stat \"/x\" failed: No such file or directory (2)\n\
                      rsync: [sender] send_files failed to open \"/y\": Permission denied (13)\n";
        assert!(!only_missing_sources(mixed));
        // 一行错误都没有的 23:形状未知,不认
        assert!(!only_missing_sources(b""));
        assert!(!only_missing_sources(
            b"rsync error: some files/attrs were not transferred (code 23)\n"
        ));
    }

    #[test]
    fn remove_cached_reports_failures_but_not_absence() {
        let dir = tempfile::tempdir().unwrap();
        // 不存在:无事
        assert_eq!(remove_cached(&dir.path().join("nope")), Ok(()));
        // 文件与目录都删得掉
        let file = dir.path().join("f");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(remove_cached(&file), Ok(()));
        assert!(!file.exists());
        let sub = dir.path().join("d/e");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(remove_cached(&dir.path().join("d")), Ok(()));
        assert!(!sub.exists());
        // 路径穿过一个普通文件(ENOTDIR):不是"不存在",必须报错。Windows 对
        // 这种路径报 ERROR_PATH_NOT_FOUND → NotFound,函数按约定当作缺席返回
        // Ok,断言只在 POSIX 上成立(CI windows-2022 自 v0.4.0 起因此红)
        #[cfg(not(windows))]
        {
            std::fs::write(&file, b"x").unwrap();
            let err = remove_cached(&file.join("child")).unwrap_err();
            assert!(err.contains("cannot inspect stale cache"), "{err}");
        }
    }

    #[test]
    fn layouts_cover_every_agent_exactly_once() {
        // 新增 agent 忘了补远程布局表,这里就是第一道报警
        let mut seen = std::collections::HashSet::new();
        for layout in REMOTE_LAYOUTS {
            assert!(
                seen.insert(layout.agent),
                "duplicate layout {:?}",
                layout.agent
            );
            assert!(!layout.sync_paths.is_empty());
            for path in layout.sync_paths {
                assert!(!path.starts_with('/'), "sync path must be home-relative");
                assert!(!path.contains(".."));
            }
            assert!(!layout.mount.starts_with('/'));
        }
        for agent in NOT_SYNCED {
            assert!(
                seen.insert(*agent),
                "{agent:?} is both synced and not synced"
            );
        }
        for agent in AgentId::ALL {
            assert!(seen.contains(&agent), "missing remote layout for {agent:?}");
        }
    }

    #[test]
    fn host_name_validation_blocks_injection() {
        assert!(valid_host_name("devbox"));
        assert!(valid_host_name("corey@192.168.1.5"));
        assert!(valid_host_name("my-host.example.com"));
        assert!(valid_host_name("a"));
        // 选项注入与 key 分隔符
        assert!(!valid_host_name("-oProxyCommand=evil"));
        assert!(!valid_host_name(""));
        assert!(!valid_host_name("host:22"));
        assert!(!valid_host_name("host name"));
        assert!(!valid_host_name("host/../x"));
        assert!(!valid_host_name(".hidden"));
    }

    #[test]
    fn sync_paths_are_shell_safe() {
        // 白名单路径不加引号直接进探测脚本(sh -c 单引号串内)与 rsync 源参数
        for path in all_sync_paths() {
            assert!(
                path.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-')),
                "sync path {path:?} needs quoting"
            );
        }
        // 凭证绝不在名单上
        assert!(!all_sync_paths().any(|p| p.contains("auth.json") || p.contains("oauth_creds")));
    }

    #[test]
    fn probe_args_shape() {
        let args = probe_args("devbox");
        assert_eq!(
            args[..3].to_vec(),
            ["-oBatchMode=yes", "-oConnectTimeout=10", "devbox"]
        );
        // 一整条 sh -c '…':每个白名单路径都在 for 列表里,循环体按行回显存在项
        let script = &args[3];
        assert!(script.starts_with("sh -c 'for p in "));
        for path in all_sync_paths() {
            assert!(
                script.contains(&format!(" {path} ")) || script.contains(&format!(" {path};")),
                "{path} 不在探测列表里"
            );
        }
        assert!(script.ends_with("; do if [ -e \"$p\" ]; then printf \"%s\\n\" \"$p\"; fi; done'"));
    }

    #[test]
    fn present_remote_paths_keeps_only_whitelist_in_layout_order() {
        // 乱序、重复、rc 文件的杂音、白名单项的父目录/子路径、绝对路径都要滤掉
        let out = "Welcome to devbox\n.grok/sessions\n.codex/sessions\n.codex\n\
                   .codex/sessions\n  .claude/projects  \n.claude/projects/evil\n/etc/passwd\n";
        assert_eq!(
            present_remote_paths(out),
            vec![".claude/projects", ".codex/sessions", ".grok/sessions"]
        );
        assert!(present_remote_paths("").is_empty());
    }

    #[test]
    fn rsync_args_shape() {
        let present = [".claude/projects", ".codex/state_5.sqlite"];
        let args = rsync_args("devbox", &present);
        assert_eq!(args[0], "-az");
        let archive = args.iter().position(|a| a == "-az").unwrap();
        let no_specials = args.iter().position(|a| a == "--no-specials").unwrap();
        assert!(
            no_specials > archive,
            "--no-specials must follow -a, which enables special files"
        );
        assert!(args.contains(&"-R".to_string()));
        assert!(args.contains(&"--delete".to_string()));
        assert!(args
            .iter()
            .any(|a| a == "ssh -oBatchMode=yes -oConnectTimeout=10"));
        // 只有探测确认存在的源,且都是 host:./ 锚定的 home 相对路径
        let sources: Vec<&str> = args
            .iter()
            .filter(|a| a.starts_with("devbox:"))
            .map(String::as_str)
            .collect();
        assert_eq!(
            sources,
            vec![
                "devbox:./.claude/projects",
                "devbox:./.codex/state_5.sqlite"
            ]
        );
        // 目标在最后
        assert_eq!(args.last().unwrap(), ".");
        // 各家声明的 exclude 全部落到命令行(OpenClaw 的凭证靠它挡)。`/` 在字符集里:
        // exclude 是单独一个 argv 交给本地 rsync、经协议传给发送端,不过任何 shell;
        // 带层级的模式(Craft 的 workspaces/*/sources)只匹配那一层,不误伤同名目录
        for pat in REMOTE_LAYOUTS.iter().flat_map(|l| l.exclude.iter()) {
            assert!(
                args.contains(&format!("--exclude={pat}")),
                "{pat} 未进 rsync 参数"
            );
            assert!(
                pat.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '*' | '/')),
                "exclude {pat:?} needs quoting"
            );
            assert!(
                !pat.starts_with('/'),
                "exclude {pat:?} 锚在传输根上,别家的树对不上"
            );
        }
        assert!(args.contains(&"--exclude=openclaw-agent.sqlite*".to_string()));
        assert!(args.contains(&"--exclude=workspaces/*/sources".to_string()));
    }

    #[test]
    fn windows_probe_args_encode_script_with_every_whitelisted_path() {
        let args = windows_probe_args("winbox");
        assert_eq!(
            args[..3].to_vec(),
            ["-oBatchMode=yes", "-oConnectTimeout=10", "winbox"]
        );
        assert_eq!(
            args[3..7].to_vec(),
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand"
            ]
        );
        // 编码参数自带双引号(ssh 拼命令串,base64 里的 '=' 在 cmd 下要引起来)
        let quoted = &args[7];
        let encoded = quoted
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .expect("encoded command must be quoted");
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let script = String::from_utf16(&units).unwrap();
        for path in all_sync_paths() {
            assert!(
                script.contains(&format!("'{path}'")),
                "{path} 不在探测脚本里"
            );
        }
        assert!(script.contains("Test-Path -LiteralPath"));
        assert!(script.contains("Join-Path $env:USERPROFILE"));
        assert!(script.contains("WAKE_HOME_B64="));
    }

    #[test]
    fn parse_windows_probe_reads_home_and_present_paths() {
        use base64::Engine as _;
        let home = r"C:\Users\唐伟";
        let b64 = base64::engine::general_purpose::STANDARD.encode(home);
        let out = format!(
            "Welcome\r\nWAKE_HOME_B64={b64}\r\n.grok/sessions\r\n.codex/sessions\r\n\
             .codex\r\n  .claude/projects  \r\n.claude/projects/evil\r\n"
        );
        let probe = parse_windows_probe(&out).unwrap();
        assert_eq!(probe.home, home);
        assert_eq!(
            probe.present,
            vec![".claude/projects", ".codex/sessions", ".grok/sessions"]
        );
        // 缺家目录行:报错,不能把空 home 交给 tar -C
        assert!(parse_windows_probe("Welcome\n.claude/projects\n").is_err());
        // base64 解出来不是 UTF-8:同样报错
        assert!(parse_windows_probe("WAKE_HOME_B64=//8=\n").is_err());
    }

    #[test]
    fn windows_tar_args_shape() {
        let present = [".claude/projects", ".codex/state_5.sqlite"];
        let args = windows_tar_args("winbox", r"C:\Users\dev", &present);
        assert_eq!(
            args[..3].to_vec(),
            ["-oBatchMode=yes", "-oConnectTimeout=10", "winbox"]
        );
        assert_eq!(
            args[3..8].to_vec(),
            ["tar", "-cf", "-", "-C", r"C:\Users\dev"]
        );
        // 各家声明的 exclude 全部落到 tar 参数(Windows 分支挡凭证同样靠它)
        for pat in REMOTE_LAYOUTS.iter().flat_map(|l| l.exclude.iter()) {
            assert!(
                args.contains(&format!("--exclude={pat}")),
                "{pat} 未进 tar 参数"
            );
        }
        assert_eq!(
            args[args.len() - present.len()..].to_vec(),
            [".claude/projects", ".codex/state_5.sqlite"]
        );
        // 带空格的家目录自带双引号:ssh 把参数用空格拼成一条远端命令,
        // 远端 shell(cmd / PowerShell)按双引号切参数
        let spaced = windows_tar_args("winbox", r"C:\Users\John Doe", &present);
        assert!(spaced.contains(&r#""C:\Users\John Doe""#.to_string()));
        // 无空格的反斜杠路径不加引号
        assert!(args.contains(&r"C:\Users\dev".to_string()));
    }
}
