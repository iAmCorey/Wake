//! 各家 adapter 的解析契约测试:全部走公开 API(`AgentAdapter` trait),
//! fixture 为全合成数据(tests/fixtures/,SQLite 型在临时 HOME 里现建,
//! dsh 的 zstd 日志由检入的明文 fixture 在临时 HOME 里压制)。
//!
//! Copilot/OpenCode/Antigravity 的 parse 只认各自 HOME 下的库,Gemini 的 cwd
//! 反查读 `~/.gemini/projects.json`,Kimi 的 cwd 反查读
//! `~/.kimi-code/session_index.jsonl`,因此测试统一把 HOME 指到临时假家目录
//! (OnceLock 保证 set_var 先于一切 adapter 构造,且只发生一次)。文件型
//! agent 的 SessionFileRef 直接指向 fixture 路径,不依赖 HOME。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use wake_core::adapters::alma::AlmaAdapter;
use wake_core::adapters::antigravity::AntigravityAdapter;
use wake_core::adapters::claude::ClaudeAdapter;
use wake_core::adapters::codebuddy::CodebuddyAdapter;
use wake_core::adapters::codex::CodexAdapter;
use wake_core::adapters::copilot::CopilotAdapter;
use wake_core::adapters::craft::CraftAdapter;
use wake_core::adapters::cursor::CursorAdapter;
use wake_core::adapters::cursor_ide::CursorIdeAdapter;
use wake_core::adapters::devin::DevinAdapter;
use wake_core::adapters::doubao::DoubaoAdapter;
use wake_core::adapters::droid::DroidAdapter;
use wake_core::adapters::dsh::DshAdapter;
use wake_core::adapters::finch::FinchAdapter;
use wake_core::adapters::gemini::GeminiAdapter;
use wake_core::adapters::grok::GrokAdapter;
use wake_core::adapters::grok_bot::GrokBotAdapter;
use wake_core::adapters::hermes::HermesAdapter;
use wake_core::adapters::kilo::{legacy_task_key, migrated_session_id, KiloLegacyAdapter};
use wake_core::adapters::kimi::KimiAdapter;
use wake_core::adapters::kiro::KiroAdapter;
use wake_core::adapters::kiro_v3::KiroV3Adapter;
use wake_core::adapters::mimo::MimoAdapter;
use wake_core::adapters::openclaw::OpenclawAdapter;
use wake_core::adapters::opencode::OpencodeAdapter;
use wake_core::adapters::pi::PiAdapter;
use wake_core::adapters::qoder::QoderAdapter;
use wake_core::adapters::zcode::ZcodeAdapter;
use wake_core::adapters::AgentAdapter;
use wake_core::models::*;

mod common;
use common::fixture;

/// 用量明细的简写,断言用:`时间 模型 各类 token`,只写不为 0 的类别(in / out / w5m / w1h / w / r /
/// rest = 输入 / 输出 / 缓存写入 5 分钟、1 小时、没说多久 / 缓存读取 / 分不出类别的),提示长度档
/// 不是 0、快速模式的写在末尾;来源不记的时间与模型写 `-`
fn usage_lines(s: &ParsedSession) -> Vec<String> {
    s.usage
        .iter()
        .map(|event| {
            let at = event.timestamp.map_or("-".to_string(), |ms| {
                chrono::DateTime::from_timestamp_millis(ms)
                    .expect("timestamp in range")
                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
            });
            let k = &event.tokens;
            let mut line = format!("{at} {}", event.model.as_deref().unwrap_or("-"));
            for (name, n) in [
                ("in", k.input),
                ("out", k.output),
                ("w5m", k.cache_write_5m),
                ("w1h", k.cache_write_1h),
                ("w", k.cache_write),
                ("r", k.cache_read),
                ("rest", k.unsplit),
                ("tier", event.tier as i64),
            ] {
                if n != 0 {
                    line.push_str(&format!(" {name}={n}"));
                }
            }
            if event.fast {
                line.push_str(" fast");
            }
            line
        })
        .collect()
}

/// 明细正好是这几笔(`usage_lines` 的写法),并守住各家共同的契约:没有空的一笔,加起来不超过
/// 会话的合计(差的那部分是来源另报的合计,入库时自成一行)
fn assert_usage(s: &ParsedSession, lines: &[&str]) {
    assert_eq!(usage_lines(s), lines);
    assert!(s.usage.iter().all(|event| event.tokens.total() > 0));
    assert!(
        usage_total(&s.usage) <= s.meta.tokens_used,
        "{:?} > {:?}",
        usage_lines(s),
        s.meta.tokens_used
    );
}

// ---------------------------------------------------------------- 测试环境

struct TestEnv {
    copilot_db: PathBuf,
    opencode_db: PathBuf,
    opencode_next_db: PathBuf,
    antigravity_db: PathBuf,
    dsh_log: PathBuf,
    dsh_sub_log: PathBuf,
    hermes_db: PathBuf,
    openclaw_db: PathBuf,
    cursor_ide_db: PathBuf,
    zcode_db: PathBuf,
    devin_db: PathBuf,
    kilo_db: PathBuf,
    kilo_tasks: PathBuf,
    kilo_cursor_tasks: PathBuf,
    mimo_db: PathBuf,
    /// Grok Bot 的缓存目录(`<userData>/sand-client-persistence`)
    grok_bot_store: PathBuf,
    /// 豆包电脑版的用户数据目录(profile 在它下面一层)
    doubao_user_data: PathBuf,
    /// Alma 的 chat_threads.db
    alma_db: PathBuf,
    /// 假 HOME 目录本体,持有 TempDir 保证整个测试进程期间不被清理
    _home: tempfile::TempDir,
}

static ENV: OnceLock<TestEnv> = OnceLock::new();

/// 把文件 mtime 往前拨 `secs` 秒:按 mtime 戳判脏的缓存在同一毫秒内的两次写之间分不出新旧
fn touch_forward(path: &Path, secs: u64) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(secs))
        .unwrap();
}

/// 所有测试的第一步:建假 HOME(含 SQLite fixture 库与 gemini 的
/// projects.json)并把 HOME 指过去。必须先于任何 Adapter::new()。
/// 读一个 adapter 的全部默认来源(项目模式除外——那要项目根);契约测试里的
/// "list_memories()" 就是它
fn all_memories(adapter: &Box<dyn AgentAdapter>) -> anyhow::Result<Vec<MemoryDoc>> {
    adapter.list_memories(&adapter.memory_sources(), &[])
}

/// 共用的假 HOME:各测试只读。要写文件的测试在自己的临时目录里搭——
/// `listed_sessions_round_trip_through_file_ref` 并行地把整个 HOME 枚举一遍,中途被改写、删掉的
/// 文件会让列表与 file_ref 对不上,Windows 上开着的库还删不掉
fn setup() -> &'static TestEnv {
    ENV.get_or_init(|| {
        let home = tempfile::Builder::new()
            .prefix("wake-adapter-contracts-")
            .tempdir()
            .expect("create fake home");

        // 侧档与 SQLite fixture 库的搭建在 tests/common(remote_sync 的假远端
        // home 复用同一份,两边不会各自漂移)
        let sc = common::stage_sidecars(home.path());
        // Grok Bot 单独摆:cli / mcp / remote_sync 也用 stage_sidecars,不往它们的索引里塞会话
        let grok_bot_store = common::stage_grok_bot(home.path());
        let doubao_user_data = common::stage_doubao(home.path());
        let alma_db = common::stage_alma(home.path());

        common::isolate_home(home.path());
        TestEnv {
            copilot_db: sc.copilot_db,
            opencode_db: sc.opencode_db,
            opencode_next_db: sc.opencode_next_db,
            antigravity_db: sc.antigravity_db,
            dsh_log: sc.dsh_log,
            dsh_sub_log: sc.dsh_sub_log,
            hermes_db: sc.hermes_db,
            openclaw_db: sc.openclaw_db,
            cursor_ide_db: sc.cursor_ide_db,
            zcode_db: sc.zcode_db,
            devin_db: sc.devin_db,
            kilo_db: sc.kilo_db,
            kilo_tasks: sc.kilo_tasks,
            kilo_cursor_tasks: sc.kilo_cursor_tasks,
            mimo_db: sc.mimo_db,
            grok_bot_store,
            doubao_user_data,
            alma_db,
            _home: home,
        }
    })
}

// ---------------------------------------------------------------- 小工具

/// 文件型 agent 的 SessionFileRef(直接指 fixture,不走 list_session_files)
fn fs_ref(agent: AgentId, path: &Path, native_id: &str) -> SessionFileRef {
    let meta =
        fs::metadata(path).unwrap_or_else(|e| panic!("fixture missing {}: {e}", path.display()));
    SessionFileRef {
        agent,
        native_id: native_id.to_string(),
        file_path: path.to_string_lossy().to_string(),
        mtime_ms: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
        size: meta.len() as i64,
    }
}

/// 默认 roster 的实例数。**不等于 `AgentId::ALL.len()`**:Cursor 一家有两个
/// 数据源(CLI 的 agent-transcripts 与 IDE 的 state.vscdb),Kilo Code 也是两个
/// (新版的 kilo.db 与旧版扩展的任务目录),千问办公也是两个(现用的 `~/.qwenworkcn`
/// 与前身 QoderWork 的 `~/.qoderworkcn`),Kiro 也是两个(v2 引擎的 `sessions/cli` 与 v3 引擎的
/// 会话目录),各占一个实例。新增 agent 或给某家再加数据源时,这个数跟着加一——契约要卡的是
/// "漏了实例就爆",而不是"每家恰好一个"
const DEFAULT_INSTANCES: usize = AgentId::ALL.len() + 4;

/// SQLite 型 agent 的虚拟路径引用(`<db>#<id>`,与 sqlite_ro::virtual_path 同构)
fn db_ref(agent: AgentId, db: &Path, id: &str) -> SessionFileRef {
    SessionFileRef {
        agent,
        native_id: id.to_string(),
        file_path: format!("{}#{id}", db.display()),
        mtime_ms: 1,
        size: 1,
    }
}

fn ms(rfc3339: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .expect("test timestamp")
        .timestamp_millis()
}

fn roles_kinds(mainline: &[TranscriptMessage]) -> Vec<(Role, MessageKind)> {
    mainline.iter().map(|m| (m.role, m.kind)).collect()
}

/// adapter 报的父子关系,排好序
fn sorted_links(adapter: &dyn AgentAdapter) -> Vec<(String, String)> {
    let mut links = adapter.parent_links().expect("parent links readable");
    links.sort();
    links
}

/// 列出来的会话里父会话写在路径里的(`parent_in_path`):(子会话 key, 父会话 key),按 key 排序
fn path_links(adapter: &dyn AgentAdapter) -> Vec<(String, String)> {
    let Some(parent_in_path) = adapter.parent_in_path() else {
        return Vec::new();
    };
    let mut links: Vec<(String, String)> = adapter
        .list_session_files()
        .unwrap()
        .iter()
        .filter_map(|r| {
            let parent = parent_in_path(Path::new(&r.file_path))?;
            Some((
                session_key(r.agent, "", &r.native_id),
                session_key(r.agent, "", &parent),
            ))
        })
        .collect();
    links.sort();
    links
}

/// 这条会话在 `adapter` 里能不能单独恢复(`adapters::resumable`)
fn resumable(adapter: &Box<dyn AgentAdapter>, meta: &SessionMeta) -> bool {
    wake_core::adapters::resumable(std::slice::from_ref(adapter), meta)
}

/// 列出来的会话里哪些标成了 agent 派出去的(`SessionMeta.spawned`),按 id 排序
fn spawned_ids(adapter: &dyn AgentAdapter) -> Vec<String> {
    let mut refs = adapter.list_session_files().unwrap();
    refs.sort_by(|a, b| a.native_id.cmp(&b.native_id));
    refs.iter()
        .filter(|r| adapter.parse_session(r).unwrap().meta.spawned)
        .map(|r| r.native_id.clone())
        .collect()
}

/// 一条父子关系:(子会话 key, 父会话 key)
fn edge(child: &str, parent: &str) -> (String, String) {
    (child.to_string(), parent.to_string())
}

// 各 fixture 的固定引用
fn claude_ref() -> SessionFileRef {
    fs_ref(
        AgentId::ClaudeCode,
        &fixture("claude/projects/-Users-tester-Github-wakefx/11111111-aaaa-bbbb-cccc-000000000001.jsonl"),
        "11111111-aaaa-bbbb-cccc-000000000001",
    )
}
fn claude_images_ref() -> SessionFileRef {
    fs_ref(
        AgentId::ClaudeCode,
        &fixture("claude/projects/-Users-tester-Github-wakefx/44444444-aaaa-bbbb-cccc-000000000004.jsonl"),
        "44444444-aaaa-bbbb-cccc-000000000004",
    )
}
/// CodeBuddy 与 WorkBuddy 同构,同一份 fixture 两个 agent 复用(仅 root/AgentId 不同)
fn codebuddy_ref(agent: AgentId) -> SessionFileRef {
    fs_ref(
        agent,
        &fixture("codebuddy/projects/Users-fixture-src-wakefx/cb000001-aaaa-bbbb-cccc-000000000001.jsonl"),
        "cb000001-aaaa-bbbb-cccc-000000000001",
    )
}

fn codebuddy_topic_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Codebuddy,
        &fixture("codebuddy/projects/Users-fixture-src-wakefx/cb000002-aaaa-bbbb-cccc-000000000002.jsonl"),
        "cb000002-aaaa-bbbb-cccc-000000000002",
    )
}

fn codex_images_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Codex,
        &fixture("codex/sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl"),
        "55555555-aaaa-bbbb-cccc-000000000005",
    )
}
fn codex_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Codex,
        &fixture("codex/sessions/2026/08/02/rollout-2026-08-02T09-15-00-22222222-aaaa-bbbb-cccc-000000000002.jsonl"),
        "22222222-aaaa-bbbb-cccc-000000000002",
    )
}

#[test]
fn claude_inline_images_only_decode_for_transcripts() {
    setup();
    let adapter = ClaudeAdapter::new();
    let r = claude_images_ref();
    let transcript = adapter.parse_transcript(&r).expect("claude images");
    let users: Vec<_> = transcript
        .mainline
        .iter()
        .filter(|message| message.role == Role::User)
        .collect();

    assert_eq!(users.len(), 4);
    assert_eq!(users[0].text, "这个按钮的颜色对不上");
    assert_eq!(users[0].images.len(), 1);
    assert_eq!(users[0].images[0].text_offset, 0);
    assert_eq!(users[0].images[0].media_type, "image/png");
    assert!(users[0].images[0].bytes.starts_with(b"\x89PNG"));
    assert!(users[1].text.is_empty());
    assert_eq!(users[1].images.len(), 1, "纯图片消息不能被丢掉");
    assert_eq!(users[2].images[0].media_type, "image/heic");
    assert!(users[3].images.is_empty());
    assert_eq!(users[3].text, "[image]");
    assert_eq!(transcript.meta.title, "这个按钮的颜色对不上");

    let session = adapter.parse_session(&r).expect("claude image index");
    let user_units: Vec<_> = session
        .units
        .iter()
        .filter(|unit| unit.role == Role::User)
        .map(|unit| unit.text.as_str())
        .collect();
    assert_eq!(
        user_units,
        vec![
            "[image]\n\n这个按钮的颜色对不上",
            "[image]",
            "[image]",
            "[image]"
        ]
    );
}

/// 图片在前、注入内容在后的一行:扫描不解码(开头是 `[image]`)、详情解码(开头没有字),
/// 两边都得判成隐藏内容,不然搜得到的那条在详情里不见了
#[test]
fn injected_content_behind_an_image_is_hidden_in_both_parses() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let id = "77777777-aaaa-bbbb-cccc-000000000077";
    let row = |n: u32, content: serde_json::Value| {
        serde_json::json!({
            "type": "user", "uuid": format!("t-{n}"), "sessionId": id, "cwd": "/tmp/demo",
            "timestamp": format!("2026-08-01T10:00:{n:02}.000Z"),
            "message": {"role": "user", "content": content},
        })
    };
    let image = serde_json::json!({"type": "image", "source": {
        "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}});
    let rows = [
        row(1, serde_json::json!("Draw the demo chart")),
        row(
            2,
            serde_json::json!([image, {"type": "text", "text": "<bash-stdout>ok</bash-stdout>"}]),
        ),
    ];
    let path = home
        .path()
        .join("projects")
        .join("-tmp-demo")
        .join(format!("{id}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, jsonl(&rows)).unwrap();
    let root = || home.path().to_path_buf();
    let adapters: [Box<dyn AgentAdapter>; 2] = [
        ClaudeAdapter::new().with_custom_root(root()),
        QoderAdapter::new().with_custom_root(root()),
    ];
    for adapter in adapters {
        let r = adapter.file_ref(&path).expect("file_ref");
        let session = adapter.parse_session(&r).unwrap();
        let transcript = adapter.parse_transcript(&r).unwrap();
        let name = session.meta.agent;
        let hidden = transcript.mainline.last().unwrap();
        assert_eq!(hidden.images.len(), 1, "{name:?}: 图片真的解码了");
        assert_eq!(hidden.kind, MessageKind::Meta, "{name:?}");
        let units: Vec<_> = session.units.iter().map(|u| u.text.as_str()).collect();
        assert_eq!(units, ["Draw the demo chart"], "{name:?}");
        assert_eq!(
            session.meta.message_count, transcript.meta.message_count,
            "{name:?}"
        );
    }
}

#[test]
fn codex_inline_images_decode_and_strip_desktop_wrappers() {
    setup();
    let adapter = CodexAdapter::new();
    let r = codex_images_ref();
    let transcript = adapter.parse_transcript(&r).expect("codex images");
    let users: Vec<_> = transcript
        .mainline
        .iter()
        .filter(|message| message.role == Role::User)
        .collect();

    assert_eq!(users.len(), 5);
    assert_eq!(users[0].text, "这个按钮颜色不对");
    assert_eq!(users[0].images.len(), 1);
    assert_eq!(users[0].images[0].text_offset, users[0].text.len());
    assert!(users[0].images[0].bytes.starts_with(b"\x89PNG"));
    assert!(users[1].text.is_empty());
    assert_eq!(users[1].images.len(), 1, "纯图片消息不能被丢掉");
    assert!(users[2].images.is_empty());
    assert_eq!(users[2].text, "[image]");
    assert_eq!(users[3].text, "参考这张图，人物面部不要有任何变化");
    assert_eq!(users[3].kind, MessageKind::Text);
    assert!(users[4].text.is_empty());
    assert_eq!(users[4].images.len(), 1);

    let session = adapter.parse_session(&r).expect("codex image index");
    let user_units: Vec<_> = session
        .units
        .iter()
        .filter(|unit| unit.role == Role::User)
        .map(|unit| unit.text.as_str())
        .collect();
    assert_eq!(
        user_units,
        vec![
            "这个按钮颜色不对\n\n[image]",
            "[image]",
            "[image]",
            "参考这张图，人物面部不要有任何变化\n\n[image]",
            "[image]"
        ]
    );
    assert_eq!(session.meta.title, "这个按钮颜色不对");
}
fn codex_branch_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Codex,
        &fixture("codex/sessions/2026/08/07/rollout-2026-08-07T12-44-01-33333333-aaaa-bbbb-cccc-000000000003.jsonl"),
        "33333333-aaaa-bbbb-cccc-000000000003",
    )
}
fn codex_review_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Codex,
        &fixture("codex/sessions/2026/08/09/rollout-2026-08-09T10-30-00-44444444-aaaa-bbbb-cccc-000000000004.jsonl"),
        "44444444-aaaa-bbbb-cccc-000000000004",
    )
}
fn qoder_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Qoder,
        &fixture(
            "qoder/projects/-Users-tester-Github-wakefx/abababab-aaaa-bbbb-cccc-000000000014.jsonl",
        ),
        "abababab-aaaa-bbbb-cccc-000000000014",
    )
}
fn qoder_null_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Qoder,
        &fixture(
            "qoder/projects/-Users-tester-Github-wakefx/cdcdcdcd-aaaa-bbbb-cccc-000000000015.jsonl",
        ),
        "cdcdcdcd-aaaa-bbbb-cccc-000000000015",
    )
}
fn cursor_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Cursor,
        &fixture("cursor/projects/wakefx-cursor-proj/agent-transcripts/33333333-aaaa-bbbb-cccc-000000000003/33333333-aaaa-bbbb-cccc-000000000003.jsonl"),
        "33333333-aaaa-bbbb-cccc-000000000003",
    )
}
fn kiro_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Kiro,
        &fixture("kiro/sessions/cli/44444444-aaaa-bbbb-cccc-000000000004.jsonl"),
        "44444444-aaaa-bbbb-cccc-000000000004",
    )
}
fn gemini_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Gemini,
        &fixture("gemini/tmp/wakefx-gem/chats/session-2026-08-04T12-00-00.jsonl"),
        "session-2026-08-04T12-00-00",
    )
}
/// pi 与 omp 同构,同一份 fixture 两个 agent 复用(仅 root/AgentId 不同)
fn pi_ref(agent: AgentId) -> SessionFileRef {
    fs_ref(
        agent,
        &fixture("pi/agent/sessions/--Users-tester-Github-wakefx--/2026-08-06T10-00-00-000Z_66666666-aaaa-bbbb-cccc-000000000006.jsonl"),
        "66666666-aaaa-bbbb-cccc-000000000006",
    )
}
fn grok_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Grok,
        &fixture("grok/sessions/%2FUsers%2Ftester%2FGithub%2Fwakefx/77777777-aaaa-bbbb-cccc-000000000007/updates.jsonl"),
        "77777777-aaaa-bbbb-cccc-000000000007",
    )
}
fn kimi_ref() -> SessionFileRef {
    fs_ref(
        AgentId::Kimi,
        &fixture("kimi/sessions/wd_wakefx_abc123/session_88888888-aaaa-bbbb-cccc-000000000008/agents/main/wire.jsonl"),
        "session_88888888-aaaa-bbbb-cccc-000000000008",
    )
}

// ---------------------------------------------------------------- 每家解析

#[test]
fn claude_bridge_metadata_can_pass_cleanup_review() {
    use std::sync::atomic::AtomicBool;
    use wake_core::{cleanup, db::Store};

    setup();
    // A private projects root: the shared synthetic home is read-only for tests.
    // macOS temp paths may start with the /var alias; cleanup requires real paths.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("projects");
    fs::create_dir_all(&root).unwrap();
    let adapter = ClaudeAdapter::new().with_custom_root(root.clone());
    let project = tempfile::tempdir_in(&root).unwrap();
    let path = project.path().join("bridge-cleanup-fixture.jsonl");
    let original = fs::read_to_string(&claude_ref().file_path).unwrap();
    let valid = original
        .lines()
        .filter(|line| !line.contains("wibble-experimental"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&path, &valid).unwrap();
    let reference = fs_ref(AgentId::ClaudeCode, &path, "bridge-cleanup-fixture");
    let parsed = adapter.parse_session(&reference).unwrap();
    assert_eq!(parsed.unknown_line_count, 0);
    assert_eq!(parsed.meta.message_count, 3);
    let transcript = adapter.parse_transcript(&reference).unwrap();
    assert_eq!(transcript.unknown_line_count, 0);
    assert_eq!(transcript.mainline.len(), 5);

    let db_dir = tempfile::tempdir().unwrap();
    let store = Store::open(&db_dir.path().join("test.db")).unwrap();
    store
        .write_session(&parsed.meta, reference.mtime_ms, &parsed.units)
        .unwrap();
    let adapters = vec![adapter];
    let inventory = cleanup::inventory(&store, &adapters).unwrap();
    assert_eq!(inventory.candidates.len(), 1);
    let review = cleanup::review(
        &store,
        &adapters,
        inventory.candidates,
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();
    assert_eq!(review.ready.len(), 1);
    assert!(review.skipped.is_empty());
    cleanup::revalidate(&store, &adapters, &review.ready[0]).unwrap();

    // Supporting known bookkeeping must not allow malformed or unknown records.
    for invalid in [r#"{"type":"unknown-fixture-record"}"#, "{truncated"] {
        fs::write(&path, format!("{valid}{invalid}\n")).unwrap();
        let inventory = cleanup::inventory(&store, &adapters).unwrap();
        let review = cleanup::review(
            &store,
            &adapters,
            inventory.candidates,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert!(review.ready.is_empty());
        assert_eq!(review.skipped.len(), 1);
        assert_eq!(review.skipped[0].reason, "Session has unrecognized content");
        assert!(path.exists());
    }
}

#[test]
fn claude_parse_contract() {
    setup();
    let adapter = ClaudeAdapter::new();
    let r = claude_ref();
    let s = adapter.parse_session(&r).expect("claude parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("claude parse_transcript");

    // 标题=最后一条 custom-title,压过首条用户消息推导(agent-name 的会话名不当标题)
    assert_eq!(s.meta.title, "QR login revamp");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.git_branch.as_deref(), Some("main"));
    assert_eq!(s.meta.model.as_deref(), Some("claude-opus-4-1"));
    // msg_01 拆成两行、各带一份 usage(先写的那行 output 还没数完):只算一次,取大的,含缓存读取
    assert_eq!(s.meta.tokens_used, Some(100 + 50 + 10 + 5000));
    // 一次调用一笔:时间是这次调用头一行的,类别各归各位
    assert_usage(
        &s,
        &["2026-08-01T10:00:05Z claude-opus-4-1 in=100 out=50 w=10 r=5000"],
    );
    assert_eq!(s.meta.message_count, 3);
    assert_eq!(s.meta.created_at, ms("2026-08-01T09:59:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-01T10:02:00Z"));
    // "wibble-experimental" 计 unknown;summary / atis-latch / bridge-session 与 2.1 起的 agent-name /
    // cost-state / api-request* / relocated / worktree-state 不计——项目也不随 relocated 去 worktree
    assert_eq!(s.unknown_line_count, 1);
    assert_eq!(t.unknown_line_count, 1);

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta),             // isMeta caveat
            (Role::User, MessageKind::Text),             // 真实提问
            (Role::Assistant, MessageKind::Text),        // msg_01 两行合并
            (Role::Assistant, MessageKind::Text),        // msg_02
            (Role::System, MessageKind::CompactSummary), // compact_boundary
        ]
    );
    assert_eq!(t.mainline[1].timestamp, Some(ms("2026-08-01T10:00:00Z")));

    // 同 message.id 的逐块行合并成一条:text + thinking + tool_use 同在 seq 2
    let a = &t.mainline[2];
    assert_eq!(a.text, "好的,我先查看现有代码。");
    assert!(a.thinking.as_deref().unwrap_or_default().contains("二维码"));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "Read");
    // tool_result 在后续 user 行,应回填到 tool_use
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("useEffect"));
    assert!(!a.tool_calls[0].is_error);

    // units 只含 Text 消息,tool 名与 input 摘要并入正文
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(s.units[1].text.contains("Login.tsx"));

    // 无真实用户消息的变体 → UNTITLED
    let untitled = fs_ref(
        AgentId::ClaudeCode,
        &fixture("claude/projects/-Users-tester-Github-wakefx/aaaaaaaa-0000-4000-8000-00000000000a.jsonl"),
        "aaaaaaaa-0000-4000-8000-00000000000a",
    );
    let s2 = adapter
        .parse_session(&untitled)
        .expect("claude untitled parse");
    assert_eq!(s2.meta.title, UNTITLED);
    assert_eq!(s2.meta.message_count, 1);
}

/// Claude Code 的子代理转录作为子会话:Task / Agent 派的与 Workflow 跑出来的都列出、挂到派它
/// 的会话下,标题取边车里的任务说明(没有就是派活那句话),算 agent 派出去的;Workflow 的运行
/// 日志 journal.jsonl 不是转录。边车的事件换成它的转录;派活的工具调用指向那条子会话;子代理
/// 不随原件留下(分支才留下),删除带走转录与边车。在私有临时目录里搭(共用的假 HOME 只读)
#[test]
fn claude_subagents_become_child_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let projects = tmp.path().join("projects");
    let dir = projects.join("-Users-tester-Github-subfx");
    let parent = "5ab0a6e0-0000-4000-8000-000000000001";
    let (task, step) = common::stage_claude_subagents(&dir, parent, "p", "toolu_task_1");
    let parent_path = dir.join(format!("{parent}.jsonl"));
    let line = |value: serde_json::Value| format!("{value}\n");
    fs::write(
        &parent_path,
        [
            line(serde_json::json!({
                "parentUuid": null, "isSidechain": false, "cwd": "/Users/tester/Github/subfx",
                "sessionId": parent, "type": "user", "uuid": "p-u1",
                "timestamp": "2026-10-01T10:00:00.000Z",
                "message": { "role": "user", "content": "Review the parser" },
            })),
            line(serde_json::json!({
                "parentUuid": "p-u1", "isSidechain": false, "cwd": "/Users/tester/Github/subfx",
                "sessionId": parent, "type": "assistant", "uuid": "p-a1",
                "timestamp": "2026-10-01T10:00:05.000Z",
                "message": { "id": "msg_p_1", "role": "assistant", "model": "claude-opus-5-5",
                    "content": [{ "type": "tool_use", "id": "toolu_task_1", "name": "Agent",
                        "input": { "description": "Check the parser", "prompt": "Look at src/parser.rs" } }] },
            })),
            line(serde_json::json!({
                "parentUuid": "p-a1", "isSidechain": false, "cwd": "/Users/tester/Github/subfx",
                "sessionId": parent, "type": "user", "uuid": "p-u2",
                "timestamp": "2026-10-01T10:00:30.000Z",
                "message": { "role": "user", "content": [{ "type": "tool_result",
                    "tool_use_id": "toolu_task_1", "content": "The parser handles every case." }] },
            })),
        ]
        .concat(),
    )
    .unwrap();
    let adapter = ClaudeAdapter::new().with_custom_root(projects.clone());

    let listed = adapter.list_session_files().unwrap();
    let mut ids: Vec<&str> = listed.iter().map(|r| r.native_id.as_str()).collect();
    ids.sort();
    assert_eq!(
        ids,
        [parent, step.as_str(), task.as_str()],
        "journal.jsonl 不是转录"
    );

    let subagents = dir.join(parent).join("subagents");
    let transcript = subagents.join(format!("{task}.jsonl"));
    let sidecar = subagents.join(format!("{task}.meta.json"));
    let by_sidecar = adapter.file_ref(&sidecar).expect("边车换成转录的引用");
    let listed_task = listed.iter().find(|r| r.native_id == task).unwrap();
    assert_eq!(by_sidecar.file_path, transcript.to_string_lossy());
    assert_eq!(
        (by_sidecar.mtime_ms, by_sidecar.size),
        (listed_task.mtime_ms, listed_task.size),
        "边车并进引用,watcher 与列表一致"
    );
    let run = subagents.join("workflows").join("wf_p-run");
    assert!(adapter.file_ref(&run.join("journal.jsonl")).is_none());

    let child = adapter.parse_session(&by_sidecar).unwrap();
    assert_eq!(child.meta.key, format!("claude-code:{task}"));
    assert_eq!(child.meta.title, "Check the parser");
    assert!(child.meta.spawned, "子代理是 agent 派出去的");
    assert_eq!(child.meta.message_count, 2);
    assert_eq!(child.meta.tokens_used, Some(15));
    assert_usage(
        &child,
        &["2026-10-01T10:00:20Z claude-opus-5-5 in=10 out=5"],
    );
    assert_seq_contract(adapter.as_ref(), &by_sidecar);
    let workflow = listed.iter().find(|r| r.native_id == step).unwrap();
    let step_meta = adapter.parse_session(workflow).unwrap().meta;
    assert_eq!(
        step_meta.title, "Workflow step: run the tests",
        "没有任务说明就取派活那句话"
    );
    assert!(step_meta.spawned);

    let parent_key = format!("claude-code:{parent}");
    assert_eq!(
        path_links(adapter.as_ref()),
        vec![
            edge(&format!("claude-code:{step}"), &parent_key),
            edge(&format!("claude-code:{task}"), &parent_key),
        ]
    );
    assert!(
        sorted_links(adapter.as_ref()).is_empty(),
        "子代理的关系按路径推,不另外枚举"
    );

    // 父会话:自己的消息里没有子代理的行;派活的调用指向子会话
    let parent_ref = listed.iter().find(|r| r.native_id == parent).unwrap();
    assert!(!adapter.parse_session(parent_ref).unwrap().meta.spawned);
    let t = adapter.parse_transcript(parent_ref).unwrap();
    let call = t
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .find(|c| c.id == "toolu_task_1")
        .expect("派活的调用");
    assert_eq!(call.child_id.as_deref(), Some(task.as_str()));

    // 子代理不能单独恢复(`claude --resume agent-…` 打不开),它的父会话照常
    assert!(!resumable(&adapter, &child.meta));
    assert!(resumable(
        &adapter,
        &adapter.parse_session(parent_ref).unwrap().meta
    ));

    // 删除:子代理随父会话走(分支才留下),自己删时带走转录与边车
    assert!(adapter.child_outlives_parent(&parent_ref.file_path));
    assert!(!adapter.child_outlives_parent(&by_sidecar.file_path));
    assert_eq!(
        adapter.session_paths(&child.meta),
        [
            transcript.to_string_lossy().to_string(),
            sidecar.to_string_lossy().to_string()
        ]
    );
}

/// Cursor 的子代理(Task 派出去的,转录在父会话目录的 subagents/ 里)作为子会话入库:按路径挂到
/// 父会话下、标成派出去的;父会话里派活的调用指向它——头一回派的按子代理收到的第一句对上,
/// 接着派的按 `resume` 点名。对不上派活调用的照样列出、挂在父会话下。在私有临时目录里搭
#[test]
fn cursor_subagents_become_child_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let projects = tmp.path().join("projects");
    let parent = "c0a6e0aa-0000-4000-8000-000000000001";
    let (sub, orphan) = (
        "c0a6e0aa-0000-4000-8000-0000000000a1",
        "c0a6e0aa-0000-4000-8000-0000000000a2",
    );
    let session = projects
        .join("-Users-tester-Github-cursub")
        .join("agent-transcripts")
        .join(parent);
    let subagents = session.join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    let lines = |rows: &[serde_json::Value]| -> String {
        rows.iter().map(|row| format!("{row}\n")).collect()
    };
    let user = |text: &str| {
        serde_json::json!({ "role": "user", "message": { "content": [
            { "type": "text", "text": format!("<user_query>\n{text}\n</user_query>") }] } })
    };
    let reply = |content: serde_json::Value| serde_json::json!({ "role": "assistant", "message": { "content": content } });
    let parent_path = session.join(format!("{parent}.jsonl"));
    fs::write(
        &parent_path,
        lines(&[
            user("Review the parser"),
            reply(serde_json::json!([
                { "type": "text", "text": "Sending a reviewer." },
                { "type": "tool_use", "name": "Task", "input": {
                    "description": "Check the parser", "subagent_type": "explore",
                    "prompt": "Look at src/parser.rs and report problems" } }
            ])),
            serde_json::json!({ "type": "turn_ended" }),
            user("Ask it again"),
            reply(serde_json::json!([
                { "type": "tool_use", "name": "Task", "input": {
                    "description": "Check the parser", "prompt": "Repeat the findings",
                    "resume": sub } }
            ])),
        ]),
    )
    .unwrap();
    let sub_path = subagents.join(format!("{sub}.jsonl"));
    fs::write(
        &sub_path,
        lines(&[
            user("Look at src/parser.rs and report problems"),
            reply(serde_json::json!([{ "type": "text", "text": "Two problems found." }])),
            user("Repeat the findings"),
            reply(serde_json::json!([{ "type": "text", "text": "Same two problems." }])),
        ]),
    )
    .unwrap();
    // 派它的调用没留在主线里;第一句恰好与接着派的那句相同——点了 resume 的调用只认它点名的
    fs::write(
        subagents.join(format!("{orphan}.jsonl")),
        lines(&[
            user("Repeat the findings"),
            reply(serde_json::json!([{ "type": "text", "text": "Done." }])),
        ]),
    )
    .unwrap();
    let adapter = CursorAdapter::new().with_custom_root(projects.clone());

    let listed = adapter.list_session_files().unwrap();
    let mut ids: Vec<&str> = listed.iter().map(|r| r.native_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, [parent, sub, orphan]);
    let sub_ref = adapter.file_ref(&sub_path).expect("监听认子代理的转录");
    assert_eq!(sub_ref.native_id, sub);

    let child = adapter.parse_session(&sub_ref).unwrap().meta;
    let parent_ref = listed.iter().find(|r| r.native_id == parent).unwrap();
    let parent_meta = adapter.parse_session(parent_ref).unwrap().meta;
    assert_eq!(child.key, format!("cursor:{sub}"));
    assert!(child.spawned && !parent_meta.spawned);
    assert_eq!(
        child.title, "Look at src/parser.rs and report problems",
        "没有 IDE 库就取派活那句话"
    );
    assert_eq!(child.message_count, 4);
    assert_eq!(
        child.project_path, parent_meta.project_path,
        "项目按子代理所在的 slug 目录还原"
    );
    assert_seq_contract(adapter.as_ref(), &sub_ref);

    let parent_key = format!("cursor:{parent}");
    assert_eq!(
        path_links(adapter.as_ref()),
        vec![
            edge(&format!("cursor:{sub}"), &parent_key),
            edge(&format!("cursor:{orphan}"), &parent_key),
        ]
    );

    let t = adapter.parse_transcript(parent_ref).unwrap();
    let opened: Vec<Option<String>> = t
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .map(|c| c.child_id.clone())
        .collect();
    assert_eq!(
        opened,
        [Some(sub.to_string()), Some(sub.to_string())],
        "头一回派的按第一句对上,接着派的按 resume"
    );
    let mut sidechains = t.sidechains.clone();
    sidechains.sort_by(|a, b| a.id.cmp(&b.id));
    let described: Vec<(&str, Option<&str>, Option<&str>, Option<String>)> = sidechains
        .iter()
        .map(|s| {
            (
                s.id.as_str(),
                s.description.as_deref(),
                s.agent_type.as_deref(),
                s.session_id.clone(),
            )
        })
        .collect();
    assert_eq!(
        described,
        [
            (
                sub,
                Some("Check the parser"),
                Some("explore"),
                Some(sub.to_string())
            ),
            (orphan, None, None, Some(orphan.to_string())),
        ]
    );
    assert!(adapter
        .parse_transcript(&sub_ref)
        .unwrap()
        .sidechains
        .is_empty());

    // 删除:子代理只带走自己那份转录,父会话整个目录(含 subagents/)
    assert_eq!(
        adapter.session_paths(&child),
        [sub_path.to_string_lossy().to_string()]
    );
    assert_eq!(
        adapter.session_paths(&parent_meta),
        [session.to_string_lossy().to_string()]
    );
    assert!(!adapter.child_outlives_parent(&sub_ref.file_path));
    assert!(!resumable(&adapter, &child), "子代理不能单独恢复");
}

/// 同一句话头一回派了两次(两个子代理收到的第一句一样):分不清哪个调用派的是哪个,两个都不挂
/// 跳转——挂了就是两个按钮都指向枚举到的最后一个
#[test]
fn cursor_identical_dispatches_open_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let projects = tmp.path().join("projects");
    let parent = "c0a6e0aa-0000-4000-8000-000000000002";
    let session = projects
        .join("-Users-tester-Github-cursub")
        .join("agent-transcripts")
        .join(parent);
    let subagents = session.join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    let line = |row: serde_json::Value| format!("{row}\n");
    let user = |text: &str| {
        line(
            serde_json::json!({ "role": "user", "message": { "content": [
            { "type": "text", "text": format!("<user_query>\n{text}\n</user_query>") }] } }),
        )
    };
    let task = serde_json::json!({ "type": "tool_use", "name": "Task", "input": {
        "description": "Run the suite", "prompt": "Run the tests" } });
    fs::write(
        session.join(format!("{parent}.jsonl")),
        user("Run the tests twice")
            + &line(serde_json::json!({ "role": "assistant", "message": { "content": [task.clone(), task] } })),
    )
    .unwrap();
    for sub in [
        "c0a6e0aa-0000-4000-8000-0000000000b1",
        "c0a6e0aa-0000-4000-8000-0000000000b2",
    ] {
        fs::write(
            subagents.join(format!("{sub}.jsonl")),
            user("Run the tests"),
        )
        .unwrap();
    }
    let adapter = CursorAdapter::new().with_custom_root(projects);
    let parent_ref = adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .find(|r| r.native_id == parent)
        .unwrap();
    let t = adapter.parse_transcript(&parent_ref).unwrap();
    let opened: Vec<Option<String>> = t
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .map(|c| c.child_id.clone())
        .collect();
    assert_eq!(opened, [None, None]);
}

/// Claude Code 的分支会话(开头原样复制了原对话的一段):复制来的一段折成一条 Meta、分支
/// 挂到原件下;标题、token、创建时间只算分支自己的行;自定义标题照抄原件的不当标题用。
/// 列表与 file_ref 的引用都把"更早的同根文件有几份"计进 size,原件没了引用随之变化、
/// 分支重解析后露出完整历史。在私有临时目录里搭(共用的假 HOME 只读)
#[test]
fn claude_branches_fold_the_copied_history_and_nest_under_the_original() {
    let tmp = tempfile::tempdir().unwrap();
    let projects = tmp.path().join("projects");
    let (dir, a, b) = common::stage_claude_branch(&projects);
    let adapter = ClaudeAdapter::new().with_custom_root(projects.clone());
    let path_a = dir.join(format!("{a}.jsonl"));
    let path_b = dir.join(format!("{b}.jsonl"));
    let size = |p: &Path| fs::metadata(p).unwrap().len() as i64;

    let listed = adapter.list_session_files().unwrap();
    let listed_ref = |id: &str| listed.iter().find(|r| r.native_id == id).unwrap().clone();
    let (ref_a, ref_b) = (listed_ref(&a), listed_ref(&b));
    assert_eq!(ref_a.size, size(&path_a), "原件之前没有同根文件");
    assert_eq!(ref_b.size, size(&path_b) + 1, "分支之前有一份同根文件");
    let watched = adapter.file_ref(&path_b).unwrap();
    assert_eq!(
        (watched.mtime_ms, watched.size),
        (ref_b.mtime_ms, ref_b.size),
        "watcher 的引用要与列表一致"
    );

    // 原件不受影响
    let sa = adapter.parse_session(&ref_a).unwrap();
    assert_eq!(sa.meta.title, "修复登录超时");
    assert_eq!(sa.meta.message_count, 4);
    assert_eq!(sa.meta.tokens_used, Some(350));
    assert_usage(
        &sa,
        &[
            "2026-09-01T08:00:05Z claude-opus-5-5 in=100 out=20",
            "2026-09-01T08:10:05Z claude-opus-5-5 in=200 out=30",
        ],
    );

    // 分支:复制来的两条折成一条 Meta,自己的一问一答从 seq 1 起
    let sb = adapter.parse_session(&ref_b).unwrap();
    let tb = adapter.parse_transcript(&ref_b).unwrap();
    assert_eq!(
        roles_kinds(&tb.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(tb.mainline[0]
        .text
        .contains("2 messages inherited from the parent session"));
    assert_eq!(tb.mainline[1].text, "换个思路:登录改成异步队列");
    assert_eq!(
        sb.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2],
        "索引的 seq 与详情页一致,复制来的那段不进索引"
    );
    assert_eq!(sb.meta.message_count, 2);
    assert_eq!(sb.meta.title, "换个思路:登录改成异步队列", "照抄的标题不用");
    assert_eq!(sb.meta.tokens_used, Some(340), "复制来的那次调用不重复计");
    // 明细里也只有分支自己的那次调用
    assert_usage(&sb, &["2026-09-02T09:00:15Z claude-opus-5-5 in=300 out=40"]);
    assert_eq!(sb.meta.created_at, ms("2026-09-02T09:00:10Z"));

    assert_eq!(
        adapter.parent_links(),
        Some(vec![(
            format!("claude-code:{b}"),
            format!("claude-code:{a}")
        )])
    );

    // 原件被删(Claude 的 cleanupPeriodDays):引用变了,分支露出完整历史、自己也不再是子会话
    fs::remove_file(&path_a).unwrap();
    let listed = adapter.list_session_files().unwrap();
    let ref_b = listed.iter().find(|r| r.native_id == b).unwrap().clone();
    assert_eq!(ref_b.size, size(&path_b));
    let sb = adapter.parse_session(&ref_b).unwrap();
    assert_eq!(sb.meta.message_count, 4);
    assert_eq!(sb.meta.title, "修复登录超时");
    assert_eq!(sb.meta.tokens_used, Some(460));
    // 展开后复制来的那次调用带着原来的时间在明细里(原会话的数字留着时,入库那一步不算它,见 usage_floors)
    assert_usage(
        &sb,
        &[
            "2026-09-01T08:00:05Z claude-opus-5-5 in=100 out=20",
            "2026-09-02T09:00:15Z claude-opus-5-5 in=300 out=40",
        ],
    );
    assert_eq!(adapter.parent_links(), Some(Vec::new()));
}

/// Claude 桌面端在人说的话前面垫一段状态(`<system-reminder>` 的 "Linked sessions now…"),不管自成
/// 一块还是和话写在同一个字符串里、有没有来源标记,都切下来单独一条 Meta,话照常是正文、进搜索、
/// 当标题;isMeta 的行与桌面端自己合成的消息(来源 host_synthetic / sdk)开头也垫着它,整条照旧
/// 是 Meta、不切。Qoder 是同一种行格式、同一个切法
#[test]
fn desktop_status_does_not_hide_the_question() {
    setup();
    let projects = fixture("claude-desktop/projects");
    let path =
        projects.join("-Users-tester-Github-wakefx/77777777-aaaa-bbbb-cccc-000000000007.jsonl");
    use MessageKind::{Meta, Text};
    let expected = [
        (Role::User, Meta),
        (Role::User, Text),
        (Role::Assistant, Text),
        (Role::User, Meta),
        (Role::User, Text),
        (Role::Assistant, Text),
        (Role::User, Meta), // isMeta:整条一条
        (Role::User, Meta), // 只有状态
        (Role::User, Meta), // 桌面端合成(host_synthetic):整条一条
        (Role::User, Meta), // 桌面端合成(sdk):整条一条
        (Role::User, Meta), // 图片在前:扫描(不解码)与详情(解码)一样切
        (Role::User, Text),
        (Role::User, Meta), // 用户按停时补写的 `[Request interrupted by user]`
    ];
    for adapter in [
        ClaudeAdapter::new().with_custom_root(projects.clone()),
        QoderAdapter::new().with_custom_root(projects.clone()),
    ] {
        let r = adapter.file_ref(&path).unwrap();
        let t = adapter.parse_transcript(&r).unwrap();
        assert_seq_contract(adapter.as_ref(), &r);
        assert_eq!(roles_kinds(&t.mainline), expected, "{:?}", r.agent);
        assert!(t.mainline[0].text.starts_with("<system-reminder>"));
        assert_eq!(t.mainline[1].text, "看下部署成功没有");
        assert_eq!(t.mainline[4].text, "下一步做什么");
        assert!(t.mainline[8].text.contains("Background (from the session"));
        assert_eq!(t.mainline[11].text, "截图里这个按钮对吗");
        // 来源徽章:Claude 按每行的 entrypoint(claude-desktop);Qoder 的会话文件不在
        // transcript/ 里就是命令行写的
        let surface = if r.agent == AgentId::ClaudeCode {
            "Desktop"
        } else {
            "CLI"
        };
        assert_eq!(t.meta.source.as_deref(), Some(surface), "{:?}", r.agent);
    }

    let claude = ClaudeAdapter::new().with_custom_root(projects);
    let s = claude
        .parse_session(&claude.file_ref(&path).unwrap())
        .unwrap();
    assert_eq!(s.meta.title, "看下部署成功没有");
    assert_eq!(s.meta.message_count, 5);
    let indexed: String = s
        .units
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(indexed.contains("看下部署成功没有"));
    assert!(indexed.contains("下一步做什么"));
    for hidden in [
        "Linked sessions",
        "Background (from the session",
        "side-sessions-event",
        "Request interrupted",
    ] {
        assert!(!indexed.contains(hidden), "{hidden} 不进搜索");
    }
}

/// claude.ai 项目里起的本机会话:人说的话包在 `<wake>` 里,取原话当正文与标题;协调者转来的
/// `<relay>`(开场那条带 isMeta,中途来的不带)与没有人说话的 `<wake>` 都是隐藏内容
#[test]
fn claude_project_sessions_show_what_was_said() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("projects/-w");
    fs::create_dir_all(&dir).unwrap();
    let relay =
        "<relay from=\"coordinator\" session=\"s\">\n  <note>coordinator note</note>\n</relay>";
    let wake = |attrs: &str, body: &str| {
        format!("<wake reason=\"mention\" current-time=\"2026-12-28T01:00:00Z\">\n  <project id=\"chan_1\" type=\"project\">\n    <message {attrs} id=\"cmsg_1\">{body}</message>\n  </project>\n</wake>\n")
    };
    let human = "trigger=\"true\" from=\"human\" trust=\"principal\"";
    let asked = format!(
        "@\"/Users/tester/.claude/uploads/x/shot.png\" {}",
        wake(human, "标题里的 &lt;T&gt; 丢了\n      <attachment kind=\"image\" name=\"shot.png\" id=\"file_1\"></attachment>\n    ")
    );
    let row = |n: usize, extra: serde_json::Value, content: serde_json::Value| {
        let mut row = serde_json::json!({
            "type": "user", "uuid": format!("u{n}"), "sessionId": "p", "cwd": "/w",
            "timestamp": format!("2026-12-28T01:00:0{n}.000Z"),
            "message": {"role": "user", "content": content},
        });
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        row
    };
    let from_human = serde_json::json!({"turnOrigin": "human", "origin": {"kind": "human"}});
    let lines = [
        serde_json::json!({"type": "custom-title", "customTitle": "Local session (from a project)", "sessionId": "p"}),
        row(1, serde_json::json!({"isMeta": true}), relay.into()),
        row(2, from_human.clone(), asked.into()),
        row(
            3,
            serde_json::json!({"turnOrigin": "peer", "origin": {"kind": "task-notification"}}),
            relay.into(),
        ),
        row(
            4,
            from_human.clone(),
            wake(
                "trigger=\"true\" from=\"webhook\" trust=\"relay\"",
                "CI failed",
            )
            .into(),
        ),
        // 图片在前:扫描(不解码)与详情(解码)一样取
        row(
            5,
            from_human,
            serde_json::json!([
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
                {"type": "text", "text": wake(human, "再看这张")},
            ]),
        ),
    ];
    let path = dir.join("p.jsonl");
    fs::write(&path, jsonl(&lines)).unwrap();

    let adapter = ClaudeAdapter::new().with_custom_root(tmp.path().join("projects"));
    let r = adapter.file_ref(&path).unwrap();
    assert_seq_contract(adapter.as_ref(), &r);
    let t = adapter.parse_transcript(&r).unwrap();
    use MessageKind::{Meta, Text};
    assert_eq!(
        roles_kinds(&t.mainline),
        [Meta, Text, Meta, Meta, Text].map(|kind| (Role::User, kind))
    );
    assert_eq!(t.mainline[1].text, "标题里的 <T> 丢了\n[image]");
    assert_eq!(t.mainline[4].text.trim(), "再看这张");
    let s = adapter.parse_session(&r).unwrap();
    assert!(s.meta.title.starts_with("标题里的"), "{}", s.meta.title);
    let indexed: String = s.units.iter().map(|u| u.text.as_str()).collect();
    for hidden in ["<wake", "coordinator note", "CI failed", "uploads"] {
        assert!(!indexed.contains(hidden), "{hidden} 不进搜索");
    }
}

/// Claude Code 2.1 起命令行自己给会话起名(`ai-title`,#74):没有 custom-title 时它就是标题,
/// 不算未知行;分支照抄原件的 AI 标题与 custom-title 一样不用;用户改过的名字照旧压过它
#[test]
fn claude_ai_titles_name_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let projects = tmp.path().join("projects");
    let (dir, a, b) = common::stage_claude_branch(&projects);
    // 两份文件里的自定义标题都换成 AI 标题:命令行起的名字,分支照抄了原件那一条
    let path = |id: &str| dir.join(format!("{id}.jsonl"));
    for id in [&a, &b] {
        let text = fs::read_to_string(path(id))
            .unwrap()
            .replace(r#""type":"custom-title""#, r#""type":"ai-title""#)
            .replace(r#""customTitle":"#, r#""aiTitle":"#);
        fs::write(path(id), text).unwrap();
    }
    let adapter = ClaudeAdapter::new().with_custom_root(projects);
    let parse = |id: &str| {
        adapter
            .parse_session(&adapter.file_ref(&path(id)).unwrap())
            .unwrap()
    };

    let sa = parse(&a);
    assert_eq!(sa.meta.title, "修复登录超时");
    assert_eq!(sa.unknown_line_count, 0);
    assert_eq!(
        parse(&b).meta.title,
        "换个思路:登录改成异步队列",
        "照抄的 AI 标题不用"
    );

    let renamed =
        serde_json::json!({"type": "custom-title", "customTitle": "登录超时排查", "sessionId": a});
    let text = fs::read_to_string(path(&a)).unwrap() + &format!("{renamed}\n");
    fs::write(path(&a), text).unwrap();
    assert_eq!(
        parse(&a).meta.title,
        "登录超时排查",
        "改过的名字压过 AI 标题"
    );
}

/// 分支的分支:A 分出 B、B 改了名再分出 C,C 开头照抄的是 B 的名字——只和原件 A 比去不掉,
/// C 就和 B 同名。要与每一份更早的同根文件比。自定义标题与 AI 标题同一条规则,各搭一遍
/// (Codex review 2026-10-21)
#[test]
fn claude_branch_of_a_branch_drops_the_title_it_copied() {
    for (kind, field) in [("custom-title", "customTitle"), ("ai-title", "aiTitle")] {
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        let (dir, a, b) = common::stage_claude_branch(&projects);
        let path = |id: &str| dir.join(format!("{id}.jsonl"));
        let renamed = |session: &str| serde_json::json!({ "type": kind, field: "登录改成异步队列", "sessionId": session });
        if kind == "ai-title" {
            for id in [&a, &b] {
                let text = fs::read_to_string(path(id))
                    .unwrap()
                    .replace(r#""type":"custom-title""#, r#""type":"ai-title""#)
                    .replace(r#""customTitle":"#, r#""aiTitle":"#);
                fs::write(path(id), text).unwrap();
            }
        }
        let text = fs::read_to_string(path(&b)).unwrap() + &format!("{}\n", renamed(&b));
        fs::write(path(&b), text).unwrap();

        // C 从 B 分出:开头照抄 B 的名字与 B 的消息行,之后问了自己的一句;照抄来的名字在分叉点
        // 之后还会再写(本机的分支文件里就是这样)
        let c = "c1a0de00-0000-4000-8000-0000000000c3";
        let mut rows = vec![
            renamed(c),
            serde_json::json!({ "type": "queue-operation", "operation": "enqueue", "timestamp": "2026-09-03T10:00:00.000Z", "sessionId": c }),
        ];
        for line in fs::read_to_string(path(&b)).unwrap().lines() {
            let mut row: serde_json::Value = serde_json::from_str(line).unwrap();
            if row.get("uuid").is_some() {
                row["sessionId"] = c.into();
                rows.push(row);
            }
        }
        rows.push(serde_json::json!({
            "parentUuid": "c1a0de00-2222-4000-8000-000000000004",
            "isSidechain": false,
            "cwd": "/Users/tester/Github/branchfx",
            "sessionId": c,
            "type": "user",
            "message": { "role": "user", "content": "队列满了怎么办" },
            "uuid": "c1a0de00-3333-4000-8000-000000000005",
            "timestamp": "2026-09-03T10:00:10.000Z",
        }));
        rows.push(renamed(c));
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        fs::write(path(c), text).unwrap();

        let adapter = ClaudeAdapter::new().with_custom_root(projects);
        let title = |id: &str| {
            adapter
                .parse_session(&adapter.file_ref(&path(id)).unwrap())
                .unwrap()
                .meta
                .title
        };
        assert_eq!(title(&b), "登录改成异步队列", "{kind}: B 自己改的名字照用");
        assert_eq!(title(c), "队列满了怎么办", "{kind}: C 照抄 B 的名字不用");
    }
}

#[test]
fn codex_parse_contract() {
    setup();
    let adapter = CodexAdapter::new();
    // file_ref 是公开 API:rollout-<ts>-<uuid>.jsonl 应剥出 uuid 作 native_id
    let path = fixture("codex/sessions/2026/08/02/rollout-2026-08-02T09-15-00-22222222-aaaa-bbbb-cccc-000000000002.jsonl");
    let r = adapter.file_ref(&path).expect("codex file_ref");
    assert_eq!(r.native_id, "22222222-aaaa-bbbb-cccc-000000000002");

    let s = adapter.parse_session(&r).expect("codex parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("codex parse_transcript");

    // 标题取首条真实用户消息(environment_context 注入行归 Meta 被跳过)
    assert_eq!(s.meta.title, "扫码登录报错,帮我查一下 useEffect() 依赖数组");
    assert_eq!(s.meta.key, "codex:22222222-aaaa-bbbb-cccc-000000000002");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.source.as_deref(), Some("CLI")); // originator codex_cli_rs
    assert_eq!(s.meta.model.as_deref(), Some("gpt-5.2-codex"));
    assert_eq!(s.meta.git_branch.as_deref(), Some("feat/qr"));
    assert_eq!(s.meta.tokens_used, Some(4321));
    // 老版本的 token_count 只有累计、没有这次调用的数:取累计的差,分不出类别
    assert_usage(&s, &["2026-08-02T09:15:11Z gpt-5.2-codex rest=4321"]);
    assert_eq!(s.meta.message_count, 3);
    assert!(!s.meta.archived);
    assert_eq!(s.meta.created_at, ms("2026-08-02T09:15:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-02T09:15:21Z"));
    assert_eq!(s.unknown_line_count, 1);

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta), // <environment_context> 注入
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text), // reasoning 宿主 + tool call
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
        ]
    );

    // reasoning 只留明文 summary,encrypted_content 必须丢弃
    let host = &t.mainline[2];
    let thinking = host.thinking.as_deref().expect("reasoning summary");
    assert!(thinking.contains("先全局搜 useEffect"));
    assert!(!thinking.contains("OPAQUE-CIPHERTEXT"));
    assert_eq!(host.tool_calls.len(), 1);
    assert_eq!(host.tool_calls[0].name, "shell");
    assert!(host.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner"));

    // 空文本的 reasoning 宿主凭 tool call 进入 units
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
}

/// Codex 把非用户线程与用户会话写进同一棵树;文件边界按首行 session_meta 把
/// 整族挡掉。全量枚举走 file_ref 漏斗,这里两道都断言,守住"不可能分家"。
/// 判不出用途的首行——老写端无 thread_source、exec 的 Feature 标签、2025 老格式、
/// 截断的 JSON——一律保守可见(issue #30)
#[test]
fn codex_internal_threads_are_excluded_at_the_file_boundary() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let day = home.path().join("sessions/2026/09/14");
    fs::create_dir_all(&day).unwrap();
    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());

    fn id(n: u32) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }
    // 一条 session_meta 首行;extra 是要试的 source / thread_source 字段
    let meta = |n: u32, extra: serde_json::Value| {
        let mut payload = serde_json::json!({
            "id": id(n),
            "timestamp": "2026-09-14T00:00:00.000Z",
            "cwd": "/work/wake",
            "originator": "codex_work_desktop"
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let line = serde_json::json!({
            "timestamp": "2026-09-14T00:00:00.000Z",
            "type": "session_meta",
            "payload": payload
        });
        (id(n), line.to_string())
    };
    let spawn = serde_json::json!({
        "parent_thread_id": id(99), "depth": 1, "agent_path": "/root/research"
    });
    // 对象来源默认即噪音,唯一的例外是 `subagent.thread_spawn`(issue #42)。
    // 列全上游各种落盘形态,是为了谁把默认那一侧从"除 thread_spawn 外全挡"
    // 收窄成白名单(只认 review/compact 几个词)时立刻红
    let cases = [
        // guardian auto-review:早期写端 thread_source 仍是 subagent;只带对象;
        // issue #30 的过渡格式只带 thread_source;字符串来源 + thread_source=subagent
        (meta(1, serde_json::json!({"source": {"subagent": {"other": "guardian"}}, "thread_source": "subagent"})), false),
        (meta(2, serde_json::json!({"source": {"subagent": {"other": "guardian"}}})), false),
        (meta(3, serde_json::json!({"source": "cli", "thread_source": "guardian_review"})), false),
        (meta(4, serde_json::json!({"source": "exec", "thread_source": "subagent"})), false),
        // `/review`、compaction
        (meta(5, serde_json::json!({"source": {"subagent": "review"}, "thread_source": "subagent"})), false),
        (meta(6, serde_json::json!({"source": {"subagent": "compact"}, "thread_source": "subagent"})), false),
        // memory consolidation 的 subagent / internal 两种写法;上游今天落盘前会把
        // Internal(Guardian) 改写成 subagent/other,哪天不改写了也要认
        (meta(8, serde_json::json!({"source": {"subagent": "memory_consolidation"}})), false),
        (meta(9, serde_json::json!({"source": {"internal": "memory_consolidation"}, "thread_source": "memory_consolidation"})), false),
        (meta(10, serde_json::json!({"source": {"internal": "guardian"}, "thread_source": "guardian_review"})), false),
        // `spawn_agent` 子代理:同样是 subagent/对象来源,但它是用户自己派的活
        (meta(7, serde_json::json!({"source": {"subagent": {"thread_spawn": spawn}}, "thread_source": "subagent"})), true),
        // 用户线程:字符串来源的各种写法,含 `codex exec --thread-source` 的 Feature 标签
        (meta(11, serde_json::json!({"source": "vscode", "thread_source": "user"})), true),
        (meta(12, serde_json::json!({"source": "exec"})), true),
        (meta(13, serde_json::json!({"source": "exec", "thread_source": "nightly_automation"})), true),
        (meta(14, serde_json::json!({"source": "unknown"})), true),
        // 首行不是 session_meta(2025 老格式)或 JSON 截断:判不出用途就保守放行
        ((id(15), format!(r#"{{"id":"{}","timestamp":"2025-09-15T07:46:43.457Z","instructions":null}}"#, id(15))), true),
        ((id(16), r#"{"timestamp":"2026-09-14T00:20:00.000Z","type":"session_meta","payload":{"id":""#.to_string()), true),
    ];

    let mut expected = HashSet::new();
    for (index, ((id, line), visible)) in cases.into_iter().enumerate() {
        let path = day.join(format!("rollout-2026-09-14T00-{index:02}-00-{id}.jsonl"));
        fs::write(&path, format!("{line}\n")).unwrap();
        assert_eq!(
            adapter.file_ref(&path).is_some(),
            visible,
            "watcher file_ref visibility for {id}"
        );
        if visible {
            expected.insert(id);
        }
    }

    // archived_sessions(平铺布局)走同一漏斗:内部线程照样挡、用户线程照样进
    let archived = home.path().join("archived_sessions");
    fs::create_dir_all(&archived).unwrap();
    for (n, extra, visible) in [
        (
            17,
            serde_json::json!({"source": "cli", "thread_source": "user"}),
            true,
        ),
        (
            18,
            serde_json::json!({"source": {"subagent": "review"}, "thread_source": "subagent"}),
            false,
        ),
    ] {
        let (id, line) = meta(n, extra);
        let path = archived.join(format!("rollout-2026-09-14T01-00-00-{id}.jsonl"));
        fs::write(&path, format!("{line}\n")).unwrap();
        assert_eq!(
            adapter.file_ref(&path).is_some(),
            visible,
            "archived file_ref visibility for {id}"
        );
        if visible {
            expected.insert(id);
        }
    }

    let actual: HashSet<String> = adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    assert_eq!(actual, expected, "full scan must use the same boundary");
}

/// `spawn_agent` 子代理进索引(issue #42),但 `fork_turns` 复制进来的父线程
/// 历史必须整段折掉:原样入库就是子线程偷走父线程的标题、父线程每一轮在
/// FTS 里出现两次、Insights 的 prompt 数翻倍。分界点认首行的
/// `subagent_history_start_ordinal`,子线程自己的工具调用必须活下来——折叠是
/// 按下标 splice 的,而工具调用默认挂在"最后一条助手消息"上,fork 段以助手
/// 消息收尾时那一条正在待删区里
#[test]
fn codex_spawned_subagent_keeps_only_its_own_turns() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let (parent_id, child_id, _) = common::stage_codex_spawn_pair(home.path());
    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());

    let refs = adapter.list_session_files().unwrap();
    let ids: HashSet<String> = refs.iter().map(|r| r.native_id.clone()).collect();
    assert_eq!(
        ids,
        HashSet::from([parent_id.clone(), child_id.clone()]),
        "子代理必须与父线程一起进索引"
    );

    let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
    let parsed = adapter.parse_session(child).unwrap();
    assert_eq!(
        parsed.meta.title, "review_issue17",
        "标题取 spawn_agent 的任务名:子线程自己没有用户消息"
    );
    // Insights 不把 agent 派出去的子会话算成一场会话
    assert!(parsed.meta.spawned);
    let parent = refs.iter().find(|r| r.native_id == parent_id).unwrap();
    assert!(!adapter.parse_session(parent).unwrap().meta.spawned);

    let transcript = adapter.parse_transcript(child).unwrap();
    let visible: Vec<&TranscriptMessage> = transcript
        .mainline
        .iter()
        .filter(|m| m.kind != MessageKind::Meta)
        .collect();
    let text: String = visible
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !text.contains("inherited"),
        "fork 段整段折成一条 Meta:{text}"
    );
    assert!(text.contains("child found the missing dependency array"));
    let tools: Vec<&ToolCallView> = visible.iter().flat_map(|m| &m.tool_calls).collect();
    assert_eq!(
        tools.len(),
        1,
        "子线程自己的工具调用不得随 fork 段一起被删掉"
    );
    assert_eq!(tools[0].output.as_deref(), Some("CHILD_TOOL_OUTPUT"));

    let indexed: String = parsed
        .units
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !indexed.contains("inherited"),
        "父线程的话不得在子线程里再进一次 FTS:{indexed}"
    );
    // seq 契约:两侧解析器同源,FTS 单元的 seq 必须等于详情页的消息序号
    assert_eq!(parsed.units[0].seq, visible[0].seq);

    assert_eq!(
        adapter.parent_links().unwrap(),
        vec![(format!("codex:{child_id}"), format!("codex:{parent_id}"))]
    );

    // 父线程里的 spawn_agent 调用指向它起的子线程(输出的 agent_path 对 state DB)
    let calls: Vec<(String, Option<String>)> = adapter
        .parse_transcript(parent)
        .unwrap()
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .map(|c| (c.name.clone(), c.child_id.clone()))
        .collect();
    assert_eq!(calls, [("spawn_agent".to_string(), Some(child_id.clone()))]);
}

/// 首行没写 `subagent_history_start_ordinal`(老写端)时退回派活信封,并且
/// **认收件人**:fork 段里那封发给 `/root/other_task` 的信不算数
#[test]
fn codex_spawn_cut_falls_back_to_the_dispatch_envelope() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let (_, child_id, child_path) = common::stage_codex_spawn_pair(home.path());
    strip_history_ordinal(&child_path);

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
    let parsed = adapter.parse_session(child).unwrap();
    assert_eq!(parsed.meta.title, "review_issue17");
    let indexed: String = parsed
        .units
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!indexed.contains("inherited"), "{indexed}");
    assert!(indexed.contains("child found the missing dependency array"));
}

/// 既没有权威 ordinal、又认不出发给自己的信封(半写入、未来格式、agent_path
/// 缺失)就**一条都不折**:内容多一份好过凭空消失,与"首行判不出用途一律保守
/// 放行"同一取舍。退回"第一条信封"才是要防的事——那会在 fork 段中间切一刀
#[test]
fn codex_spawn_without_a_usable_cut_keeps_everything() {
    setup();
    for blank_agent_path in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let (_, child_id, child_path) = common::stage_codex_spawn_pair(home.path());
        let mut head = strip_history_ordinal(&child_path);
        if blank_agent_path {
            // agent_path 认不出来:不得退化成"第一条 agent_message 就是分界"
            head["payload"]["source"]["subagent"]["thread_spawn"]
                .as_object_mut()
                .unwrap()
                .remove("agent_path");
            head["payload"]
                .as_object_mut()
                .unwrap()
                .remove("agent_path");
        } else {
            // 信封整行不见了,但子线程首行还在,它仍然是子代理
            let rest = fs::read_to_string(&child_path).unwrap();
            let kept: String = rest
                .lines()
                .filter(|line| !line.contains("\"recipient\":\"/root/review_issue17\""))
                .map(|line| format!("{line}\n"))
                .collect();
            fs::write(&child_path, kept).unwrap();
        }
        if blank_agent_path {
            rewrite_head(&child_path, &head);
        }

        let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
        let refs = adapter.list_session_files().unwrap();
        let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
        let parsed = adapter.parse_session(child).unwrap();
        let indexed: String = parsed
            .units
            .iter()
            .map(|u| u.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            indexed.contains("inherited parent turn") && indexed.contains("missing dependency"),
            "blank_agent_path={blank_agent_path}: {indexed}"
        );
        // 仍然认得出是子代理,所以标题还是任务名(agent_path 抹掉那次退昵称)
        let expected = if blank_agent_path {
            "Wegener"
        } else {
            "review_issue17"
        };
        assert_eq!(
            parsed.meta.title, expected,
            "blank_agent_path={blank_agent_path}"
        );
    }
}

/// 只跑了工具、还没出正文的子代理:`has_real` 为假,折叠若在 event_fallback
/// 里留下标记,那条标记会把子线程自己的 response_item 整条流挤掉
#[test]
fn codex_running_subagent_keeps_its_tool_calls_over_the_event_stream() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let (_, child_id, child_path) = common::stage_codex_spawn_pair(home.path());
    // 权威 ordinal 去掉,改由信封定界(下面要往 fork 段里插行,插了 ordinal 就
    // 对不上了);fork 段补一条 event_msg 让 event_fallback 非空,子线程自己
    // 那段只留工具调用(删掉它的助手正文)
    strip_history_ordinal(&child_path);
    let event = serde_json::json!({
        "timestamp": "2026-09-16T09:05:00.000Z",
        "type": "event_msg",
        "payload": {"type": "user_message", "message": "inherited parent turn about the qr login bug"}
    });
    let mut kept: Vec<String> = Vec::new();
    for line in fs::read_to_string(&child_path).unwrap().lines() {
        if line.contains("child found the missing dependency array") {
            continue;
        }
        if line.contains("\"recipient\":\"/root/review_issue17\"") {
            kept.push(event.to_string());
        }
        kept.push(line.to_string());
    }
    fs::write(
        &child_path,
        kept.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
    let transcript = adapter.parse_transcript(child).unwrap();
    let tools: Vec<&ToolCallView> = transcript
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .collect();
    assert_eq!(tools.len(), 1, "{:#?}", transcript.mainline);
    assert_eq!(tools[0].output.as_deref(), Some("CHILD_TOOL_OUTPUT"));
}

/// 父子关系只认 state DB 的 thread_spawn_edges——它与 quick_meta 的 key 同一
/// id 空间,而且每次都是现问磁盘,不受"本进程扫到哪了"影响。代价写在这里:
/// 没有 state DB 的根认不出关系,子线程降级成带任务名的顶层会话,不是 Untitled
#[test]
fn codex_spawn_links_need_the_state_db_registry() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let (_, child_id, _) = common::stage_codex_spawn_pair(home.path());
    fs::remove_file(home.path().join("state_5.sqlite")).unwrap();

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    assert!(adapter.parent_links().unwrap().is_empty());
    let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
    assert_eq!(
        adapter.parse_session(child).unwrap().meta.title,
        "review_issue17"
    );
}

/// 子代理线程的 state 行没有手工命名时,Codex 自动生成的 title 是按 fork 进来
/// 的父线程对话编的,不能拿它盖掉任务名(0.6.6 修掉的"标题是父会话的副本")
#[test]
fn codex_spawn_title_survives_codex_auto_title() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let (_, child_id, _) = common::stage_codex_spawn_pair(home.path());
    let conn = rusqlite::Connection::open(home.path().join("state_5.sqlite")).unwrap();
    conn.execute(
        "UPDATE threads SET title = 'inherited parent turn about the qr login bug' WHERE id = ?1",
        rusqlite::params![child_id],
    )
    .unwrap();
    drop(conn);

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
    let quick = adapter.quick_meta(&refs).expect("state db readable");
    // quick 先入库的那一刻也要标对:结构化 source 只剩子代理线程
    assert!(quick.get(&child.file_path).unwrap().spawned);
    assert!(quick.values().any(|m| m.id != child_id && !m.spawned));
    let parsed = adapter.parse_session(child).unwrap();
    let merged = adapter.merge_quick_meta(parsed.meta, quick.get(&child.file_path).unwrap());
    assert_eq!(merged.title, "review_issue17");
    assert!(merged.spawned);

    // 用户手工命名(name 列)仍然说了算
    let conn = rusqlite::Connection::open(home.path().join("state_5.sqlite")).unwrap();
    conn.execute(
        "UPDATE threads SET name = 'Renamed by user' WHERE id = ?1",
        rusqlite::params![child_id],
    )
    .unwrap();
    drop(conn);
    let quick = adapter.quick_meta(&refs).unwrap();
    let parsed = adapter.parse_session(child).unwrap();
    let merged = adapter.merge_quick_meta(parsed.meta, quick.get(&child.file_path).unwrap());
    assert_eq!(merged.title, "Renamed by user");
}

/// 复制进子线程的父线程历史里若带着 token_count,那几次调用是父线程花的,不算子线程的
/// (2026-12-25 Codex review);子线程接着父线程的累计往下数,只算它自己的那一次
#[test]
fn codex_spawned_subagent_does_not_count_what_the_parent_spent() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let (_, child_id, child_path) = common::stage_codex_spawn_pair(home.path());
    let count = |at: &str, total: i64, last: i64| {
        serde_json::json!({"timestamp": at, "type": "event_msg",
            "payload": {"type": "token_count", "info": {
                "total_token_usage": {"total_tokens": total},
                "last_token_usage": {"input_tokens": last, "output_tokens": 0, "total_tokens": last}}}})
    };
    let mut rows: Vec<serde_json::Value> = fs::read_to_string(&child_path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    // 继承段(首行说子线程自己的历史从第 7 行起)里插一条父线程的计数,末尾加一条自己的
    rows.insert(4, count("2026-09-16T09:10:00.000Z", 1000, 1000));
    rows.push(count("2026-09-16T09:31:02.000Z", 1100, 100));
    rows[0]["payload"]["subagent_history_start_ordinal"] = serde_json::json!(8);
    for (ordinal, row) in rows.iter_mut().enumerate() {
        row["ordinal"] = serde_json::json!(ordinal);
    }
    fs::write(&child_path, jsonl(&rows)).unwrap();

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    let child = refs.iter().find(|r| r.native_id == child_id).unwrap();
    let s = adapter.parse_session(child).unwrap();
    assert_eq!(s.meta.tokens_used, Some(100));
    assert_usage(&s, &["2026-09-16T09:31:02Z - in=100"]);
}

/// 子线程首行:去掉权威 ordinal,返回改过的首行 JSON 供调用方继续改
fn strip_history_ordinal(child_path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(child_path).unwrap();
    let (head, rest) = text.split_once('\n').unwrap();
    let mut head: serde_json::Value = serde_json::from_str(head).unwrap();
    head["payload"]
        .as_object_mut()
        .unwrap()
        .remove("subagent_history_start_ordinal");
    fs::write(child_path, format!("{head}\n{rest}")).unwrap();
    head
}

fn rewrite_head(child_path: &Path, head: &serde_json::Value) {
    let text = fs::read_to_string(child_path).unwrap();
    let (_, rest) = text.split_once('\n').unwrap();
    fs::write(child_path, format!("{head}\n{rest}")).unwrap();
}

#[test]
fn codex_review_output_is_readable_and_not_duplicated() {
    setup();
    let adapter = CodexAdapter::new();
    let r = codex_review_ref();
    let transcript = adapter
        .parse_transcript(&r)
        .expect("codex review transcript");

    assert_eq!(transcript.mainline.len(), 1);
    let review = &transcript.mainline[0];
    assert_eq!(review.role, Role::Assistant);
    assert_eq!(review.kind, MessageKind::Text);
    assert!(review.text.contains("## Code review"));
    assert!(review.text.contains("Changes requested"));
    assert!(review.text.contains("[P2] Keep the selected row"));
    assert!(review.text.contains("workbench.rs:42–44"));
    assert!(review.text.contains("98%"));
    assert!(!review.text.contains("Fallback review text"));
    assert!(!review.text.contains("\"findings\""));
    assert!(!review.text.contains("<user_action>"));
    assert_eq!(transcript.unknown_line_count, 0);

    let session = adapter.parse_session(&r).expect("codex review session");
    assert_eq!(session.meta.message_count, 1);
    assert_eq!(session.meta.title, UNTITLED);
    assert_eq!(session.units.len(), 1);
    assert!(session.units[0].text.contains("Keep the selected row"));
}

/// 0.156 起的两种记录:`token_usage_record` 每次模型调用一行,`realtime_item` 的起止
/// 标记是语音会话的元数据,都不算未知行(Clean Up 移动前要求整份读懂,否则拒清)。
/// token 以 event_msg 的 token_count 为准,用量记录里整个线程的累计只在文件里没有
/// token_count 时才用;带内容的语音子类型(transcript_segment 等)还没见过样本,照旧计未知行
#[test]
fn codex_usage_and_realtime_records_are_known() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let day = home.path().join("sessions/2026/10/19");
    fs::create_dir_all(&day).unwrap();
    let id = "01a12345-0000-7000-8000-000000000156";
    let usage = |input: i64| {
        serde_json::json!({
            "input_tokens": input, "cached_input_tokens": 0, "cache_write_input_tokens": 0,
            "output_tokens": 10, "reasoning_output_tokens": 0, "total_tokens": input + 10
        })
    };
    let realtime = |kind: &str| {
        serde_json::json!({"timestamp": "2026-10-19T00:00:05.000Z", "type": "realtime_item",
            "payload": {"realtime_session_id": "rs-1", "type": kind}})
    };
    let token_count = serde_json::json!({"timestamp": "2026-10-19T00:00:04.000Z", "type": "event_msg",
        "payload": {"type": "token_count", "info": {"total_token_usage": usage(3000),
            "last_token_usage": usage(100), "model_context_window": 272000}}});
    let lines = vec![
        serde_json::json!({"timestamp": "2026-10-19T00:00:00.000Z", "type": "session_meta",
            "payload": {"id": id, "timestamp": "2026-10-19T00:00:00.000Z", "cwd": "/work/wake",
                "originator": "codex_cli_rs", "source": "cli", "cli_version": "0.156.0"}}),
        realtime("realtime_session_started"),
        serde_json::json!({"timestamp": "2026-10-19T00:00:02.000Z", "type": "response_item",
            "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "Count the tokens"}]}}),
        serde_json::json!({"timestamp": "2026-10-19T00:00:03.000Z", "type": "response_item",
            "payload": {"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Done."}]}}),
        serde_json::json!({"timestamp": "2026-10-19T00:00:03.500Z", "type": "token_usage_record",
            "payload": {"thread_id": id, "turn_id": "t-1", "session_id": id, "root_turn_id": "t-1",
                "response_id": "resp_1", "usage": usage(100), "turn_token_usage": usage(100),
                "thread_token_usage": usage(4000)}}),
        token_count.clone(),
        realtime("realtime_session_closed"),
        realtime("transcript_segment"),
    ];
    let path = day.join(format!("rollout-2026-10-19T00-00-00-{id}.jsonl"));
    let write = |lines: &[serde_json::Value]| {
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(&path, body).unwrap();
    };
    write(&lines);

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let r = adapter.file_ref(&path).expect("用户线程照常列出");
    let transcript = adapter.parse_transcript(&r).unwrap();
    assert_eq!(
        transcript.unknown_line_count, 1,
        "只有 transcript_segment 计未知行"
    );
    let texts: Vec<&str> = transcript
        .mainline
        .iter()
        .filter(|m| m.kind != MessageKind::Meta)
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(texts, ["Count the tokens", "Done."]);
    let session = adapter.parse_session(&r).unwrap();
    assert_eq!(
        session.meta.tokens_used,
        Some(3010),
        "token 以 token_count 的累计为准"
    );

    // 哪天 Codex 不写 token_count 了:退回用量记录里整个线程的累计,不至于没有 token
    let without: Vec<serde_json::Value> = lines.into_iter().filter(|l| *l != token_count).collect();
    write(&without);
    let r = adapter.file_ref(&path).unwrap();
    assert_eq!(
        adapter.parse_session(&r).unwrap().meta.tokens_used,
        Some(4010)
    );
}

/// 2025 年 9 月前后的老格式:首行 `{id, timestamp, instructions, git}` 没有信封,每轮之间夹着
/// `{"record_type":"state"}`,条目是不带信封的 response item、也不带时间。原先整份落进未知行、
/// 入库成 0 条消息的 Untitled(本机 17 条);工作目录只在 `<environment_context>` 里。这些会话
/// 在 state DB 里没有行,标题全靠首条提问——IDE 扩展把编辑器上下文包在提问外面,标题只取
/// 提问,正文原样保留(选中的代码是用户特意附上的)
#[test]
fn codex_legacy_rollouts_are_read() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let day = home.path().join("sessions/2025/09/05");
    fs::create_dir_all(&day).unwrap();
    let id = "5aa9ab7a-0000-4000-8000-000000002025";
    let lines = [
        serde_json::json!({"id": id, "timestamp": "2025-09-05T02:54:37.123Z", "instructions": null,
            "git": {"commit_hash": "abc123", "branch": "main", "repository_url": "git@example.com:me/legacy.git"}}),
        serde_json::json!({"record_type": "state"}),
        serde_json::json!({"type": "message", "id": null, "role": "user", "content": [{"type": "input_text",
            "text": "<environment_context>\n  <cwd>/work/legacy-proj</cwd>\n  <approval_policy>on-request</approval_policy>\n</environment_context>"}]}),
        serde_json::json!({"type": "message", "id": null, "role": "user", "content": [{"type": "input_text",
            "text": "# Context from my IDE setup:\n\n## Active file: src/login.rs\n\n## Active selection of the file:\nfn login() {}\n\n## My request for Codex:\nFix the login button\n"}]}),
        serde_json::json!({"record_type": "state"}),
        serde_json::json!({"type": "reasoning", "id": "rs_1", "content": null, "encrypted_content": "gAAA",
            "summary": [{"type": "summary_text", "text": "Looking at the click handler"}]}),
        serde_json::json!({"type": "function_call", "id": "fc_1", "name": "shell",
            "arguments": "{\"command\":[\"rg\",\"login\"]}", "call_id": "call_1"}),
        serde_json::json!({"type": "function_call_output", "call_id": "call_1",
            "output": "{\"output\":\"src/login.rs:12\",\"metadata\":{\"exit_code\":0}}"}),
        serde_json::json!({"type": "message", "id": "msg_1", "role": "assistant",
            "content": [{"type": "output_text", "text": "Fixed the handler in src/login.rs."}]}),
        serde_json::json!({"record_type": "state"}),
    ];
    let path = day.join(format!("rollout-2025-09-05T10-54-37-{id}.jsonl"));
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(&path, body).unwrap();

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let r = adapter.file_ref(&path).expect("老格式照常列出");
    assert_eq!(r.native_id, id);
    let transcript = adapter.parse_transcript(&r).unwrap();
    assert_eq!(transcript.unknown_line_count, 0);
    let visible: Vec<&TranscriptMessage> = transcript
        .mainline
        .iter()
        .filter(|m| m.kind != MessageKind::Meta)
        .collect();
    let texts: Vec<&str> = visible
        .iter()
        .map(|m| m.text.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    assert!(
        texts[0].starts_with("# Context from my IDE setup:") && texts[0].contains("fn login() {}"),
        "正文原样保留:{}",
        texts[0]
    );
    assert_eq!(texts[1..], ["Fixed the handler in src/login.rs."]);
    let tools: Vec<&ToolCallView> = visible.iter().flat_map(|m| &m.tool_calls).collect();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "shell");
    assert!(
        tools[0]
            .output
            .as_deref()
            .unwrap_or("")
            .contains("src/login.rs:12"),
        "{:?}",
        tools[0].output
    );
    assert!(visible
        .iter()
        .any(|m| m.thinking.as_deref() == Some("Looking at the click handler")));

    let session = adapter.parse_session(&r).unwrap();
    assert_eq!(session.meta.title, "Fix the login button");
    assert_eq!(session.meta.project_path, "/work/legacy-proj");
    assert_eq!(session.meta.git_branch.as_deref(), Some("main"));
    assert_eq!(
        session.meta.created_at,
        ms("2025-09-05T02:54:37.123Z"),
        "创建时间取首行"
    );
    assert_eq!(
        session.meta.updated_at, r.mtime_ms,
        "条目不带时间,活动时间退回文件 mtime"
    );
    assert_seq_contract(adapter.as_ref(), &r);
}

#[test]
fn qoder_parse_contract() {
    setup();
    let adapter = QoderAdapter::new();
    let r = qoder_ref();
    let s = adapter.parse_session(&r).expect("qoder parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("qoder parse_transcript");

    assert_eq!(s.meta.key, "qoder:abababab-aaaa-bbbb-cccc-000000000014");
    assert_eq!(s.meta.title, "Qoder active branch title");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx-relocated");
    assert_eq!(s.meta.project_name, "wakefx-relocated");
    assert_eq!(s.meta.git_branch.as_deref(), Some("feature/qoder"));
    assert_eq!(s.meta.model.as_deref(), Some("qoder-performance"));
    assert_eq!(s.meta.tokens_used, Some(160));
    // total_tokens 比各项之和多的那部分分不出类别
    assert_usage(
        &s,
        &[
            "2026-08-08T09:01:50Z qoder-performance in=90 out=20 rest=10",
            "2026-08-08T09:05:00Z qoder-performance in=30 out=10",
        ],
    );
    assert_eq!(s.meta.message_count, 4);
    assert_eq!(s.meta.source.as_deref(), Some("CLI"));
    assert_eq!(s.unknown_line_count, 1);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(t
        .mainline
        .iter()
        .all(|message| !message.text.contains("废弃")));
    let tool_host = &t.mainline[2];
    assert!(tool_host.text.contains("我先定位相关 effect"));
    assert_eq!(tool_host.tool_calls.len(), 1);
    assert_eq!(tool_host.tool_calls[0].name, "Grep");
    assert!(tool_host.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner.tsx:42"));
    assert!(tool_host
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("清理回调"));
    assert_eq!(
        s.units.iter().map(|unit| unit.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );

    // projects 根枚举 project-key 直属会话,与会话同名目录里派出去的子代理(整份都是
    // sidechain 行,作为子会话按路径挂到父会话下)
    let rooted = QoderAdapter::new().with_custom_root(fixture("qoder/projects"));
    let refs = rooted.list_session_files().expect("qoder list sessions");
    assert_eq!(refs.len(), 3);
    assert!(refs.iter().any(|session| session.native_id == r.native_id));
    assert_eq!(rooted.session_paths(&s.meta).len(), 2);
    let subagent = fixture(
        "qoder/projects/-Users-tester-Github-wakefx/abababab-aaaa-bbbb-cccc-000000000014/subagents/agent-child.jsonl",
    );
    let sub_ref = rooted.file_ref(&subagent).expect("子代理转录作为子会话");
    let child = rooted.parse_session(&sub_ref).unwrap().meta;
    assert_eq!(child.key, "qoder:agent-child");
    assert!(child.spawned);
    assert_eq!(
        child.title, "子代理任务：检查清理回调",
        "sidechain 行照常读"
    );
    assert_eq!(child.source.as_deref(), Some("CLI"), "子代理随派它的会话");
    assert_eq!(
        path_links(rooted.as_ref()),
        vec![edge(
            "qoder:agent-child",
            "qoder:abababab-aaaa-bbbb-cccc-000000000014"
        )]
    );
    assert_seq_contract(rooted.as_ref(), &sub_ref);
}

#[test]
fn qoder_credits_are_not_reported_as_tokens() {
    setup();
    let adapter = QoderAdapter::new();
    let original = qoder_ref();
    let source = fs::read_to_string(&original.file_path).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credits-only.jsonl");

    for (has_real_tokens, expected) in [(false, None), (true, Some(40))] {
        let rows: Vec<String> = source
            .lines()
            .map(|line| {
                let mut row: serde_json::Value = serde_json::from_str(line).unwrap();
                if row["type"] == "assistant" {
                    let reported = has_real_tokens && row["uuid"] == "q-assistant-2";
                    row["message"]["usage"] = serde_json::json!({
                        "input_tokens": if reported { 30 } else { 0 },
                        "output_tokens": if reported { 10 } else { 0 },
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 0,
                        "credits": 1.5362908,
                        "context_usage_ratio": 0.1379833
                    });
                }
                serde_json::to_string(&row).unwrap()
            })
            .collect();
        fs::write(&path, rows.join("\n")).unwrap();
        let r = fs_ref(AgentId::Qoder, &path, &original.native_id);
        let parsed = adapter.parse_session(&r).unwrap();
        assert_eq!(parsed.meta.tokens_used, expected);
        assert_eq!(parsed.meta.message_count, 4);
        assert_eq!(
            adapter.parse_transcript(&r).unwrap().meta.tokens_used,
            expected
        );
    }
}

#[test]
fn qoder_explicit_null_active_leaf_is_empty() {
    setup();
    let adapter = QoderAdapter::new();
    let r = qoder_null_ref();
    let s = adapter
        .parse_session(&r)
        .expect("qoder empty parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("qoder empty parse_transcript");

    assert_eq!(s.meta.title, "Qoder empty rewind");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx-null");
    assert_eq!(s.meta.message_count, 0);
    assert_eq!(s.meta.tokens_used, None);
    assert!(s.units.is_empty());
    assert!(t.mainline.is_empty());
    assert_eq!(s.unknown_line_count, 0);
}

/// Cursor IDE(state.vscdb):正文按 `fullConversationHeadersOnly` 的气泡顺序
/// 组装。fixture 里 KV 的 key 字典序(aa/bb/cc/kk/mm/zz)与对话顺序
/// (zz→aa→mm→bb→cc→kk)**故意相反**——照 key 序读就会把对话打乱,这是
/// 本测试要防的主要回归。
/// Cursor 一家两源:移除其中一条 location 不得连带关掉另一条。
/// 两个实例都必须开 `supports_individual_root_removal`——否则面板的 Remove
/// 会退回 `removed_defaults` 的按 agent 整家压制,用户移除 CLI 转录目录时
/// IDE 会话会一起消失(反之亦然)。
#[test]
fn cursor_two_sources_remove_independently() {
    let env = setup();
    let roster = wake_core::adapters::create_adapters();
    let cursors: Vec<&Box<dyn wake_core::adapters::AgentAdapter>> = roster
        .iter()
        .filter(|a| a.agent() == AgentId::Cursor)
        .collect();
    assert_eq!(cursors.len(), 2, "Cursor 应有 CLI 与 IDE 两个数据源");
    // 同一会话两源各有一份时,scanner 的副本裁决按 dedup_rank 固定让 CLI 源
    // 胜出、IDE 副本作回退(端到端见 scanner_finale::cursor_transcript_outranks_ide_copy)
    let (cli, ide) = (cursors[0], cursors[1]);
    assert_eq!(
        ide.data_roots(),
        vec![env.cursor_ide_db.clone()],
        "roster 顺序:CLI 在前、IDE 库在后"
    );
    let ide_copy = format!("{}#dup", env.cursor_ide_db.display());
    assert!(
        cli.dedup_rank(&cursor_ref().file_path) < ide.dedup_rank(&ide_copy),
        "CLI 源必须排在 IDE 库副本之前"
    );
    for a in &cursors {
        assert!(
            a.supports_individual_root_removal(),
            "两源都要能单独移除,只开一边等于没开"
        );
    }

    // 排除 A 的根:A 交出空根实例(roster 组装处据此丢弃),B 原样保留
    let (a, b) = (cursors[0], cursors[1]);
    let a_root = a.data_roots();
    assert_eq!(a_root.len(), 1, "两源各自单根");
    let trimmed = a
        .excluding_data_roots(&a_root)
        .expect("移除自己的根应给出替代实例");
    assert!(
        trimmed.data_roots().is_empty(),
        "自己的根被移除后不应再声明数据根"
    );
    assert!(
        b.excluding_data_roots(&a_root).is_none(),
        "另一源的根与我无关,应原样保留"
    );
}

/// 同 AgentId 两实例下的路由:会话必须落到**拥有其 file_path 的那个源**。
/// 这条不成立时后果不对称——IDE 会话的虚拟路径 `<db>#<id>` 若被路由到 CLI
/// 实例,`cursor.rs::session_paths` 会取其父目录(= 整个 globalStorage/)
/// 交给删除流程,一次删除就会端掉 Cursor 的全部 IDE 数据。
#[test]
fn cursor_two_sources_route_by_path() {
    let env = setup();
    let roster = wake_core::adapters::create_adapters();

    // IDE 的虚拟路径 → IDE 实例,且它不把库文件的父目录当会话目录
    let ide_path = format!("{}#cide-0001", env.cursor_ide_db.display());
    let ide = wake_core::adapters::adapter_for(&roster, AgentId::Cursor, &ide_path)
        .expect("IDE 虚拟路径必须有实例认领");
    assert_eq!(ide.data_roots(), vec![env.cursor_ide_db.clone()]);
    let ide_meta = ide
        .parse_session(&db_ref(AgentId::Cursor, &env.cursor_ide_db, "cide-0001"))
        .expect("ide parse")
        .meta;
    let targets = ide.session_paths(&ide_meta);
    assert_eq!(
        targets,
        vec![ide_path.clone()],
        "SQLite 型会话的删除目标是虚拟路径本身(磁盘上不存在,trash 会跳过),\
         绝不能是库文件所在目录"
    );
    assert!(
        !targets.iter().any(|t| t.ends_with("globalStorage")),
        "删除目标落到 globalStorage 目录就会端掉整个 Cursor IDE 数据"
    );
    assert!(ide.cleanup_paths(&ide_meta).is_none());
    let cleanup_db = tempfile::tempdir().unwrap();
    let store = wake_core::db::Store::open(&cleanup_db.path().join("cleanup.db")).unwrap();
    store
        .write_session(&ide_meta, ide_meta.updated_at, &[])
        .unwrap();
    let inventory = wake_core::cleanup::inventory(&store, &roster).unwrap();
    assert!(
        inventory.candidates.is_empty(),
        "IDE 数据库会话不能进入文件清理候选"
    );
    assert_eq!(inventory.unavailable.len(), 1);
    assert_eq!(inventory.unavailable[0].session.key, ide_meta.key);
    assert_eq!(
        inventory.unavailable[0].reason,
        "This source does not support independent file cleanup"
    );
    assert!(env.cursor_ide_db.exists());

    // CLI 的真实文件路径 → CLI 实例
    let cli_path = fixture(
        "cursor/projects/wakefx-cursor-proj/agent-transcripts/33333333-aaaa-bbbb-cccc-000000000003/33333333-aaaa-bbbb-cccc-000000000003.jsonl",
    );
    let cli =
        wake_core::adapters::adapter_for(&roster, AgentId::Cursor, &cli_path.to_string_lossy())
            .expect("CLI 路径必须有实例认领");
    assert_ne!(
        cli.data_roots(),
        vec![env.cursor_ide_db.clone()],
        "CLI 转录不该落到 IDE 实例"
    );
}

#[test]
fn cursor_ide_parse_contract() {
    let env = setup();
    let adapter = CursorIdeAdapter::new();

    // 枚举:零气泡的草稿不进列表,有正文的都在——含与 CLI 转录同 id 的
    // 3333…03(谁胜出由 scanner 按 dedup_rank 定,本源只管如实枚举)
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("cursor ide list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        vec![
            "33333333-aaaa-bbbb-cccc-000000000003",
            "44444444-aaaa-bbbb-cccc-000000000004",
            "55555555-aaaa-bbbb-cccc-000000000005",
            "cide-0001",
            "cide-0002",
            "cide-0004"
        ]
    );

    let r = db_ref(AgentId::Cursor, &env.cursor_ide_db, "cide-0001");
    let s = adapter.parse_session(&r).expect("cursor ide parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("cursor ide parse_transcript");

    // 与 cursor.rs(CLI 源)共用 AgentId 与 key 前缀:同一 composer 在两源
    // 各有一份时,scanner 才能按同一 key 去重裁决
    assert_eq!(s.meta.key, "cursor:cide-0001");
    assert_eq!(s.meta.agent, AgentId::Cursor);
    // IDE 库里的会话都是 IDE 起的,快路径给的 meta 也一样
    assert_eq!(s.meta.source.as_deref(), Some("IDE"));
    let quick = adapter.quick_meta(std::slice::from_ref(&r)).unwrap();
    assert_eq!(
        quick.get(&r.file_path).and_then(|m| m.source.as_deref()),
        Some("IDE")
    );
    assert_eq!(s.meta.title, "Cursor IDE QR fix");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.created_at, 1786300000000);
    assert_eq!(s.meta.updated_at, 1786300600000);
    assert!(s.meta.file_path.ends_with("#cide-0001"));
    assert_eq!(s.unknown_line_count, 0);
    // 模型:逐条请求记的实发模型(用户气泡的 modelInfo)压过会话级的 modelConfig;
    // token 是各气泡 tokenCount 的输入加输出按调用累加。详情页与 MCP 读的 parse_transcript
    // 同一口径
    for meta in [&s.meta, &t.meta] {
        assert_eq!(meta.model.as_deref(), Some("claude-4.5-sonnet"));
        assert_eq!(meta.tokens_used, Some(1200 + 80 + 1500 + 120));
    }
    // 记了 token 的气泡各一笔,只分得出输入与输出;这两条回复的气泡自己没记模型,用前面那条
    // 提问的气泡记的(这几个版本把模型写在提问上)——不然中途换过模型的会话会全算给最后那个
    assert_usage(
        &s,
        &[
            "2026-08-09T10:00:08Z claude-4.5-sonnet in=1200 out=80",
            "2026-08-09T10:00:12Z claude-4.5-sonnet in=1500 out=120",
        ],
    );

    // 空壳流式气泡(bb)、已被清理的气泡(cc)与 value 为 NULL 的气泡行(dd)
    // 都不产出消息,也不让整段解析失败
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(t.mainline[0].text.contains("二维码扫描为何闪退"));
    assert_eq!(
        t.mainline[1].thinking.as_deref(),
        Some("先查 effect 依赖和清理函数")
    );
    assert_eq!(t.mainline[2].tool_calls.len(), 1);
    assert_eq!(t.mainline[2].tool_calls[0].name, "grep");
    assert_eq!(t.mainline[2].tool_calls[0].id, "call_ide_1");
    assert!(t.mainline[2].tool_calls[0]
        .output
        .as_deref()
        .is_some_and(|o| o.contains("QrScanner.tsx")));
    assert!(!t.mainline[2].tool_calls[0].is_error);

    // rawArgs 为空、参数只在 params 的形态(真实库里占 11%,且全是
    // 终端命令/文件编辑这类最该被搜到的调用)
    let term = &t.mainline[3].tool_calls[0];
    assert_eq!(term.name, "run_terminal_command_v2");
    assert!(
        term.input
            .as_deref()
            .is_some_and(|i| i.contains("cargo test -p wakefx")),
        "params 里的命令行必须进 input,否则终端调用在索引里是空的"
    );
    assert!(
        term.input_preview.contains("cargo test"),
        "FTS 收的是 preview,命令行必须出现在这里"
    );
    assert_eq!(
        term.output.as_deref(),
        Some("test result: ok. 3 passed"),
        "终端结果包在 {{\"output\":…}} 对象里,应展平成人读文本"
    );
    assert!(t.mainline[4].text.contains("已在清理回调里停止扫描"));
    assert_eq!(
        t.mainline[0].timestamp,
        Some(ms("2026-08-09T10:00:05.000Z"))
    );
    assert_eq!(
        t.mainline[4].timestamp,
        Some(ms("2026-08-09T10:00:12.000Z"))
    );
    // FTS 单元只收 text 与工具名/输入摘要(units_from_messages 的全局口径),
    // seq 1 是纯 thinking 消息、正文为空,故不进索引——详情页仍然有它
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 2, 3, 4]
    );
    assert!(
        s.units.iter().any(|u| u.text.contains("cargo test")),
        "终端命令必须能被搜到"
    );

    // name 为空 + 无 lastUpdatedAt:标题回退首条用户消息,
    // updated_at 回退末条气泡的 ISO createdAt
    let r2 = db_ref(AgentId::Cursor, &env.cursor_ide_db, "cide-0002");
    let s2 = adapter
        .parse_session(&r2)
        .expect("cursor ide fallback parse");
    assert_eq!(s2.meta.title, "空 name 会话的兜底标题应取这句");
    assert_eq!(s2.meta.created_at, 1786310000000);
    // modelConfig 是 "default"(Auto 档,不是模型名)→ 退到 usageData 里请求最多的模型;
    // 没有 tokenCount(新版 Cursor 本地不记)→ 空着,不写 0
    assert_eq!(s2.meta.model.as_deref(), Some("claude-4-sonnet"));
    assert_eq!(s2.meta.tokens_used, None);
    assert_eq!(s2.meta.updated_at, ms("2026-08-09T11:00:20.000Z"));

    // 子代理归属来自 composerHeaders.subagentInfo
    assert!(adapter.manages_parent_links());
    assert_eq!(
        adapter.parent_links().unwrap(),
        vec![(
            "cursor:cide-0004".to_string(),
            "cursor:cide-0001".to_string()
        )]
    );
    // 子代理是 agent 派出去的,Insights 不算它
    assert!(!s.meta.spawned);
    let r4 = db_ref(AgentId::Cursor, &env.cursor_ide_db, "cide-0004");
    assert!(adapter.parse_session(&r4).unwrap().meta.spawned);
}

#[test]
fn copilot_parse_contract() {
    let env = setup();
    let adapter = CopilotAdapter::new();
    let r = db_ref(AgentId::Copilot, &env.copilot_db, "cop-0001");
    let s = adapter.parse_session(&r).expect("copilot parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("copilot parse_transcript");

    assert_eq!(s.meta.title, "Copilot QR fix"); // summary 优先
    assert_eq!(s.meta.git_branch.as_deref(), Some("main"));
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.created_at, ms("2026-08-05T09:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-05T09:30:00Z"));
    assert_eq!(s.meta.message_count, 3);
    assert!(s.meta.file_path.ends_with("#cop-0001")); // 虚拟路径原样保留
    assert_eq!(s.unknown_line_count, 0);

    // turn = user+assistant 两条;第二轮 assistant 为 NULL 只出 user
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
        ]
    );
    assert_eq!(t.mainline[0].timestamp, Some(ms("2026-08-05T09:05:00Z")));
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );

    // summary 为空的会话回退首条用户消息作标题
    let r2 = db_ref(AgentId::Copilot, &env.copilot_db, "cop-0002");
    let s2 = adapter.parse_session(&r2).expect("copilot fallback parse");
    assert_eq!(s2.meta.title, "空 summary 会话的兜底标题应取这句");
    assert_eq!(s2.meta.git_branch, None);
}

#[test]
fn cursor_parse_contract() {
    setup();
    let adapter = CursorAdapter::new();
    let r = cursor_ref();
    let s = adapter.parse_session(&r).expect("cursor parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("cursor parse_transcript");

    // 标题取 <user_query> 壳内正文;无壳的注入行(<workspace>)归 Meta 被跳过
    assert_eq!(
        s.meta.title,
        "把二维码扫描组件抽出来,注意 useEffect() 的清理"
    );
    // slug 目录 "wakefx-cursor-proj" 磁盘上无对应真实路径 → 直译回退
    assert_eq!(s.meta.project_path, "/wakefx/cursor/proj");
    assert_eq!(s.meta.project_name, "proj");
    assert_eq!(s.meta.created_at, ms("2026-08-01T09:30:00+08:00"));
    assert_eq!(s.meta.updated_at, ms("2026-08-01T09:40:00+08:00"));
    assert_eq!(s.meta.message_count, 3);
    assert_eq!(s.unknown_line_count, 1); // session_started;turn_ended 不计

    // 转录不记模型:向 IDE 库里同一个 composer("CLI twin")的会话级设置借,两条解析路径
    // 一致。只读 composer 那一行、不读气泡——那份气泡里的 tokenCount 不会被算进来;
    // 自定义根(也用于远程缓存)不借本机 IDE 库
    for meta in [&s.meta, &t.meta] {
        assert_eq!(meta.model.as_deref(), Some("gpt-5.6-sol"));
        assert_eq!(meta.tokens_used, None);
        // IDE 库里有这个会话的 composer:IDE 起的(两端都写转录)
        assert_eq!(meta.source.as_deref(), Some("IDE"));
    }
    let custom = CursorAdapter::new()
        .with_custom_root(fixture("cursor"))
        .parse_session(&r)
        .expect("cursor custom-root parse");
    assert_eq!(custom.meta.model, None);
    assert_eq!(custom.meta.tokens_used, None);
    assert_eq!(
        custom.meta.source, None,
        "没有 IDE 库可查,也不在 CLI 的会话库里"
    );

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta), // <workspace> 注入
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text), // 连续 assistant 行合并
            (Role::User, MessageKind::Text),
        ]
    );
    assert_eq!(
        t.mainline[1].timestamp,
        Some(ms("2026-08-01T09:30:00+08:00"))
    );
    let a = &t.mainline[2];
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "read_file");
    assert_eq!(a.tool_calls[0].output, None); // transcript 不落盘工具结果
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
}

#[test]
fn opencode_parse_contract() {
    let env = setup();
    let adapter = OpencodeAdapter::new();
    let r = db_ref(AgentId::Opencode, &env.opencode_db, "oc-0001");
    let s = adapter.parse_session(&r).expect("opencode parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("opencode parse_transcript");

    assert_eq!(s.meta.title, "OpenCode 二维码排查"); // session 表自带标题
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("claude-sonnet-4-5")); // model json 的 id
    assert_eq!(s.meta.tokens_used, Some(175)); // input+output+reasoning
    assert!(!s.meta.archived); // time_archived NULL
    assert_eq!(s.meta.created_at, 1786000000000);
    // 每次调用的数在助手消息行上(推理并进输出),模型是这次调用用的、不是会话最后选的;会话列的合计比它多出来的 25 入库时自成一行
    assert_usage(&s, &["2026-08-06T07:10:00Z claude-haiku-4-5 in=90 out=60"]);
    assert_eq!(s.meta.updated_at, 1786000600000);
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.unknown_line_count, 1); // wibble-part

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta), // 只有 synthetic part
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    let a = &t.mainline[2];
    assert!(a
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("先查 effect 依赖"));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "grep");
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner"));
    assert!(!a.tool_calls[0].is_error);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[test]
fn kiro_parse_contract() {
    setup();
    let adapter = KiroAdapter::new();
    let r = kiro_ref();
    let s = adapter.parse_session(&r).expect("kiro parse_session");
    let t = adapter.parse_transcript(&r).expect("kiro parse_transcript");

    // .json 边车给标题、cwd 与模型(session_state.rts_model_state.model_info)
    assert_eq!(s.meta.title, "Kiro QR session");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(s.meta.created_at, ms("2026-08-03T08:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-03T08:30:00Z")); // 边车晚于消息时间
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.unknown_line_count, 1); // ToolLog

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    // jsonl 的 timestamp 是 unix 秒,应换算成 ms
    assert_eq!(t.mainline[0].timestamp, Some(1785744300000));
    assert_eq!(t.mainline[1].timestamp, Some(1785744360000));
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );
}

const KIRO_V3_SESSION: &str = "sess_55555555-aaaa-bbbb-cccc-000000000005";
const KIRO_V3_SUB: &str = "66666666-aaaa-bbbb-cccc-000000000006";
/// 派子代理时给的理由(子会话的标题)与派活那句话(子会话开头的提问)
const KIRO_V3_WHY: &str = "找出 useEffect 的清理点";
const KIRO_V3_TASK: &str = "列出 src 里所有没有清理函数的 useEffect";

fn kiro_v3() -> Box<dyn AgentAdapter> {
    KiroV3Adapter::new().with_custom_root(fixture("kiro-v3"))
}

fn kiro_v3_session_dir() -> PathBuf {
    let mut dir = fixture("kiro-v3");
    dir.extend(["sessions", "0123456789abcdef", KIRO_V3_SESSION]);
    dir
}

/// Kiro v3:一目录一会话,session.json 给标题、项目与模型;一次模型回复(思考、正文、工具调用)
/// 并成一条助手消息,工具结果按 toolCallId 回填;派出去的子代理画成一次调用、指向它的子会话
#[test]
fn kiro_v3_parse_contract() {
    setup();
    let adapter = kiro_v3();
    let refs = adapter.list_session_files().expect("kiro v3 list");
    let ids: Vec<&str> = refs.iter().map(|r| r.native_id.as_str()).collect();
    assert_eq!(ids, [KIRO_V3_SESSION, KIRO_V3_SUB]);
    // 选 `.kiro`、sessions 本身、单个工作区目录,列出来的是同一批
    let workspace = kiro_v3_session_dir().parent().unwrap().to_path_buf();
    for root in [fixture("kiro-v3").join("sessions"), workspace] {
        let again: Vec<String> = KiroV3Adapter::new()
            .with_custom_root(root)
            .list_session_files()
            .unwrap()
            .into_iter()
            .map(|r| r.native_id)
            .collect();
        assert_eq!(again, ids);
    }
    let (main, sub) = (&refs[0], &refs[1]);
    // 只改了 session.json(改标题)换成同会话的转录,戳与列表里的一样
    let side = adapter
        .file_ref(&kiro_v3_session_dir().join("session.json"))
        .expect("session.json maps to the transcript");
    assert_eq!(side.file_path, main.file_path);
    assert_eq!((side.mtime_ms, side.size), (main.mtime_ms, main.size));
    assert!(adapter
        .file_ref(&kiro_v3_session_dir().join("tool-outputs").join("x.txt"))
        .is_none());

    let s = adapter.parse_session(main).expect("parse_session");
    assert_eq!(s.meta.key, format!("kiro:{KIRO_V3_SESSION}"));
    assert_eq!(s.meta.title, "Kiro v3 QR session");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(s.meta.created_at, ms("2026-12-01T08:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-12-01T08:30:00Z")); // 边车晚于消息时间
    assert_eq!(s.meta.message_count, 5);
    assert_eq!(s.unknown_line_count, 1); // mystery_event
    assert!(!s.meta.spawned);

    let t = adapter.parse_transcript(main).expect("transcript");
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::CompactSummary),
            (Role::User, MessageKind::Text),
        ]
    );
    let m = &t.mainline;
    assert_eq!(m[1].text, "用 Kiro 重构二维码扫描,注意 useEffect() 清理");
    assert_eq!(m[1].timestamp, Some(ms("2026-12-01T08:00:04Z")));
    // 占位的思考("...")不留;正文与它发起的两次调用是一条,失败的调用标错
    assert_eq!(m[2].text, "先看看扫描组件。");
    assert!(m[2].thinking.is_none());
    let calls: Vec<(&str, Option<&str>, bool)> = m[2]
        .tool_calls
        .iter()
        .map(|c| (c.name.as_str(), c.output.as_deref(), c.is_error))
        .collect();
    assert_eq!(
        calls,
        vec![
            ("read_file", Some("export function Qr() {}"), false),
            ("execute_bash", Some("Tests failed: 1"), true),
        ]
    );
    // 拿到结果后的思考是下一次回复;派子代理是一次调用,指向子会话
    assert_eq!(
        m[3].thinking.as_deref(),
        Some("测试失败了,需要先找出没有清理的 useEffect。")
    );
    assert_eq!(m[3].tool_calls.len(), 1);
    let call = &m[3].tool_calls[0];
    assert_eq!(call.id, "call_s1");
    assert_eq!(call.name, "invoke_sub_agent");
    assert_eq!(call.output.as_deref(), Some("src/qr.tsx:12 缺少清理"));
    assert!(!call.is_error);
    assert_eq!(call.child_id.as_deref(), Some(KIRO_V3_SUB));
    assert_eq!(m[4].text, "已修复 useEffect 的清理。");
    assert!(m[5].text.starts_with("## Overview"));
    assert_eq!(m[6].text, "顺便加个测试");

    assert_eq!(t.sidechains.len(), 1);
    let chain = &t.sidechains[0];
    assert_eq!(chain.id, KIRO_V3_SUB);
    assert_eq!(chain.agent_type.as_deref(), Some("context-gatherer"));
    assert_eq!(chain.description.as_deref(), Some(KIRO_V3_WHY));
    assert_eq!(chain.tool_use_id.as_deref(), Some("call_s1"));
    assert_eq!(chain.session_id.as_deref(), Some(KIRO_V3_SUB));
    let loaded = adapter
        .load_sidechain(main, KIRO_V3_SUB)
        .expect("load sidechain");
    assert_eq!(loaded.len(), 3);
    // 侧链 id 拼进路径前要过关,走不出会话目录
    assert!(adapter
        .load_sidechain(main, &format!("../{KIRO_V3_SESSION}"))
        .unwrap()
        .is_empty());

    // 子代理:开头补上派活那句话,标题取派它的理由,项目与模型跟父会话
    let c = adapter.parse_transcript(sub).expect("sub-agent");
    assert!(c.meta.spawned);
    assert_eq!(c.meta.key, format!("kiro:{KIRO_V3_SUB}"));
    assert_eq!(c.meta.title, KIRO_V3_WHY);
    assert_eq!(c.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(c.meta.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(c.meta.created_at, ms("2026-12-01T08:10:00Z"));
    assert_eq!(c.meta.updated_at, ms("2026-12-01T08:10:04Z"));
    assert_eq!(
        roles_kinds(&c.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(c.mainline[0].text, KIRO_V3_TASK);
    assert_eq!(c.mainline[1].tool_calls[0].name, "grep_search");
    assert_eq!(
        c.mainline[1].tool_calls[0].output.as_deref(),
        Some("src/qr.tsx:12: useEffect(() => {")
    );
    assert_eq!(c.mainline[2].text, "src/qr.tsx:12 缺少清理");
    assert!(c.sidechains.is_empty());

    // 子代理挂在父会话下、不能单独恢复;删父会话是整个目录,删子代理只是它的转录
    let parent = adapter
        .parent_in_path()
        .expect("sub-agents hang under their session");
    assert_eq!(
        parent(Path::new(&sub.file_path)).as_deref(),
        Some(KIRO_V3_SESSION)
    );
    assert_eq!(parent(Path::new(&main.file_path)), None);
    assert!(resumable(&adapter, &s.meta));
    assert!(!resumable(&adapter, &c.meta));
    assert_eq!(
        adapter.session_paths(&s.meta),
        vec![kiro_v3_session_dir().to_string_lossy().to_string()]
    );
    assert_eq!(adapter.session_paths(&c.meta), vec![sub.file_path.clone()]);
}

/// 拿掉这个文件或目录的权限跑 `f`,跑完还原、再交结果(断言留给调用方,失败了也已还原)。root 不受
/// 权限位限制,照样读得出就不跑,给 None
#[cfg(unix)]
fn while_unreadable<T>(path: &Path, f: impl FnOnce() -> T) -> Option<T> {
    use std::os::unix::fs::PermissionsExt;
    let before = fs::metadata(path).unwrap().permissions();
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    let result = fs::File::open(path).is_err().then(f);
    fs::set_permissions(path, before).unwrap();
    result
}

/// 读不出不等于没有:工作区目录、会话目录或子代理目录列不出时整家报错(scanner 冻结这一轮),而不是
/// 少列几条、被当成磁盘上已删。根不在仍是没有
#[cfg(unix)]
#[test]
fn kiro_v3_unreadable_directories_freeze_instead_of_vanishing() {
    use std::os::unix::fs::PermissionsExt;
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join(".kiro");
    common::copy_tree(&fixture("kiro-v3"), &root);
    let adapter = KiroV3Adapter::new().with_custom_root(root.clone());
    let listed = || adapter.list_session_files();
    let ids = || -> Vec<String> { listed().unwrap().into_iter().map(|r| r.native_id).collect() };
    let all = [KIRO_V3_SESSION, KIRO_V3_SUB];
    assert_eq!(ids(), all);

    let sessions = root.join("sessions");
    let workspace = sessions.join("0123456789abcdef");
    let session = workspace.join(KIRO_V3_SESSION);
    let subs = session.join("sub-executions");
    // 目录里散落的文件不算读不出
    fs::write(sessions.join(".DS_Store"), "x").unwrap();
    fs::write(workspace.join(".DS_Store"), "x").unwrap();
    for dir in [&sessions, &workspace, &session, &subs] {
        let Some((blocked, claimed)) = while_unreadable(dir, || {
            (listed(), KiroV3Adapter::new().claims_custom_root(&root))
        }) else {
            continue;
        };
        // 报错里写着读不出的是哪里(界面只显示这一句)
        let error = blocked.expect_err("列不出时整家冻结").to_string();
        assert!(error.starts_with(dir.to_str().unwrap()), "{error}");
        // 只有这一个会话:它读不出就没有 v3 的证据了;子代理目录不影响
        assert_eq!(claimed, dir == &subs, "{}", dir.display());
        assert_eq!(ids(), all, "权限恢复后照常列出");
    }

    // 列得出名字、读不出元数据:报的是那个文件
    let sub = subs.join(format!("{KIRO_V3_SUB}.jsonl"));
    fs::set_permissions(&subs, fs::Permissions::from_mode(0o444)).unwrap();
    let blocked = fs::metadata(&sub).is_err().then(listed);
    fs::set_permissions(&subs, fs::Permissions::from_mode(0o755)).unwrap();
    if let Some(blocked) = blocked {
        let error = blocked.expect_err("读不出元数据也冻结").to_string();
        assert!(error.starts_with(sub.to_str().unwrap()), "{error}");
    }

    let missing = KiroV3Adapter::new().with_custom_root(tmp.path().join("missing"));
    assert!(missing.list_session_files().unwrap().is_empty());
}

/// session.json 读不出:入库报错、下一轮再来(不存一条没有标题和项目的),看正文照给,消息与 seq 和
/// 读得出时一样。父会话的转录读不出时子会话两边都报错:少了开头那句派活的话,seq 会错一位
#[cfg(unix)]
#[test]
fn kiro_v3_unreadable_sidecar_blocks_indexing_but_not_reading() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join(".kiro");
    common::copy_tree(&fixture("kiro-v3"), &root);
    let adapter = KiroV3Adapter::new().with_custom_root(root.clone());
    let refs = adapter.list_session_files().unwrap();
    let [main, sub] = refs.as_slice() else {
        panic!("样本里是一个会话加它的子代理");
    };
    let rows = |r: &SessionFileRef| {
        let messages = adapter.parse_transcript(r)?.mainline;
        let rows = messages.into_iter().map(|m| (m.seq, m.text));
        anyhow::Ok(rows.collect::<Vec<_>>())
    };
    let session = Path::new(&main.file_path).parent().unwrap();

    for r in [main, sub] {
        let readable = rows(r).unwrap();
        assert!(!readable.is_empty());
        let Some((indexed, read, again)) = while_unreadable(&session.join("session.json"), || {
            let again = adapter.list_session_files();
            (adapter.parse_session(r), rows(r), again)
        }) else {
            return;
        };
        assert!(indexed.is_err(), "{}", r.native_id);
        assert_eq!(read.unwrap(), readable, "{}", r.native_id);
        assert_eq!(again.unwrap().len(), 2, "读不出内容不影响列出");
        let title = adapter.parse_session(r).unwrap().meta.title;
        assert_ne!(title, UNTITLED, "恢复后照常入库");
    }

    let (indexed, read) = while_unreadable(Path::new(&main.file_path), || {
        (adapter.parse_session(sub), rows(sub))
    })
    .expect("上面确认过权限位管用");
    assert!(indexed.is_err());
    let error = read.expect_err("seq 会错位,不给").to_string();
    assert!(error.starts_with(&main.file_path), "{error}");
}

/// 自定义位置里有一个工作区读不出,别的工作区认得出 v3 会话,就仍由 v3 实例来:退给 v2 的话每个
/// messages.jsonl 都成了同一条会话。读不出的那一轮冻结,恢复后都列得出
#[cfg(unix)]
#[test]
fn kiro_v3_custom_root_survives_one_unreadable_workspace() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("kiro-backup");
    common::copy_tree(&fixture("kiro-v3"), &root);
    let sessions = root.join("sessions");
    let other_id = "sess_77777777-aaaa-bbbb-cccc-000000000007";
    let template = sessions.join("0123456789abcdef").join(KIRO_V3_SESSION);
    // 两边各挡一次:先列到的是哪个由文件系统定
    let workspaces = [
        sessions.join("0123456789abcdef"),
        sessions.join("fedcba9876543210"),
    ];
    let other = workspaces[1].join(other_id);
    fs::create_dir_all(&other).unwrap();
    for name in ["session.json", "messages.jsonl"] {
        fs::copy(template.join(name), other.join(name)).unwrap();
    }
    for workspace in &workspaces {
        let Some((adapter, blocked)) = while_unreadable(workspace, || {
            let adapter =
                wake_core::adapters::create_adapters_with(&[(AgentId::Kiro, root.clone())], &[])
                    .pop()
                    .expect("自定义实例");
            let blocked = adapter.list_session_files();
            (adapter, blocked)
        }) else {
            return;
        };
        assert!(blocked.is_err(), "全量枚举仍然严格");
        let ids: Vec<String> = adapter
            .list_session_files()
            .unwrap()
            .into_iter()
            .map(|r| r.native_id)
            .collect();
        assert_eq!(ids, [KIRO_V3_SESSION, KIRO_V3_SUB, other_id]);
    }
}

/// 自定义 location 与远程挂载点按形状交给对的那一代:只有 v3 会话目录的归 v3;v2 的形态
/// (`cli` 目录、两代都有的 `.kiro`)照旧归 v2。两边都留着的迁移会话让 v3 那份胜出
#[test]
fn kiro_custom_roots_and_copies_pick_the_engine() {
    setup();
    let v3 = KiroV3Adapter::new();
    assert!(v3.claims_custom_root(&fixture("kiro-v3")));
    assert!(v3.claims_custom_root(&fixture("kiro-v3").join("sessions")));
    assert!(!v3.claims_custom_root(&fixture("kiro")));
    assert!(!v3.claims_custom_root(&fixture("kiro").join("sessions").join("cli")));
    // 远程挂载点在同步落盘前就要定形:不存在也按 `cli` 判给 v2
    let empty = tempfile::tempdir().unwrap();
    assert!(!v3.claims_custom_root(&empty.path().join(".kiro").join("sessions").join("cli")));
    assert!(!v3.claims_custom_root(empty.path()));
    assert!(KiroAdapter::new().dedup_rank("") > v3.dedup_rank(""));
}

#[test]
fn gemini_parse_contract() {
    setup();
    let adapter = GeminiAdapter::new();
    let r = gemini_ref();
    let s = adapter.parse_session(&r).expect("gemini parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("gemini parse_transcript");

    // $set 是覆盖式快照:只认最后一条,旧快照文本不得出现
    assert_eq!(t.mainline.len(), 2);
    assert!(t.mainline.iter().all(|m| !m.text.contains("旧快照")));
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );

    // id 取 header 的 sessionId(非文件名 stem)
    assert_eq!(s.meta.id, "55555555-aaaa-bbbb-cccc-000000000005");
    assert_eq!(s.meta.key, "gemini:55555555-aaaa-bbbb-cccc-000000000005");
    assert_eq!(s.meta.title, "Gemini 帮我调试二维码解码,顺带看 useEffect()");
    // cwd 经假 HOME 的 projects.json 路径→slug 反查
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.created_at, ms("2026-08-04T12:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-04T12:20:00Z"));
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.unknown_line_count, 1);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );
}

/// OpenCode / Kilo 的 task 工具派出去的子会话:调用 state 里的 `metadata.sessionId` 就是它,
/// 详情页按它跳
#[test]
fn opencode_task_calls_open_the_session_they_spawned() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("opencode.db");
    common::build_opencode_db(&db);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            r#"
            INSERT INTO message VALUES
                ('msg-d','oc-0001','{"id":"msg-d","role":"assistant","time":{"created":1786000300000}}',1786000300000);
            INSERT INTO part VALUES
                ('prt-d-01','oc-0001','msg-d','{"type":"tool","callID":"oc_call_task","tool":"task","state":{"status":"completed","input":{"description":"Check the parser","prompt":"Look at src/parser.rs","subagent_type":"explore"},"output":"Two problems.","metadata":{"sessionId":"oc-child"}}}');
            "#,
        )
        .unwrap();
    for adapter in [OpencodeAdapter::new(), OpencodeAdapter::kilo()] {
        let adapter = adapter.with_custom_root(db.clone());
        let r = db_ref(adapter.agent(), &db, "oc-0001");
        let t = adapter.parse_transcript(&r).unwrap();
        let calls: Vec<(&str, Option<&str>)> = t
            .mainline
            .iter()
            .flat_map(|m| &m.tool_calls)
            .map(|c| (c.id.as_str(), c.child_id.as_deref()))
            .collect();
        assert_eq!(
            calls,
            [("oc_call_1", None), ("oc_call_task", Some("oc-child"))],
            "只有派了子会话的调用能跳"
        );
    }
}

#[test]
fn opencode_v2_parse_contract() {
    let env = setup();
    let adapter = OpencodeAdapter::new();

    // 两代表 UNION:v2 会话 + 仅存于 v1 表的会话都在列表里,不重不漏
    let ids: HashSet<String> = adapter
        .list_session_files()
        .expect("opencode list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    assert!(ids.contains("ocv2-0001"), "v2 会话应在列表");
    assert!(ids.contains("oc-0001"), "仅存于 v1 表的会话应被 UNION 回捞");

    let r = db_ref(AgentId::Opencode, &env.opencode_db, "ocv2-0001");
    let s = adapter
        .parse_session(&r)
        .expect("opencode v2 parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("opencode v2 parse_transcript");

    assert_eq!(s.meta.title, "OpenCode v2 greeting");
    assert_eq!(s.meta.model.as_deref(), Some("nemotron-3.5-lightning-free"));
    assert_eq!(s.meta.source.as_deref(), Some("opencode2")); // beta 版本号 → 徽章/resume 换 bin
    assert_eq!(s.meta.tokens_used, Some(17));
    // 新消息表同一个形状
    assert_usage(
        &s,
        &["2026-08-07T10:53:22Z nemotron-3.5-lightning-free in=8 out=5 w=1 r=3"],
    );
    assert_eq!(s.meta.created_at, 1786100000000);
    // wibble-row(未知消息 type)+ wibble-block(未知内容块)各计一次
    assert_eq!(s.unknown_line_count, 2);

    // user 的 text 在 data 顶层;synthetic 行归 Meta;assistant 的 content 块数组
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::User, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(t.mainline[0].text, "OpenCode v2 看看二维码组件");
    let a = &t.mainline[2];
    assert_eq!(a.text, "看完了,组件没有泄漏。");
    assert!(a
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("扫描组件"));
    assert_eq!(a.model.as_deref(), Some("nemotron-3.5-lightning-free"));
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 2]
    );

    // 仅存于 v1 表的会话不带 v2 标记(resume 走 v1 二进制)
    let s1 = adapter
        .parse_session(&db_ref(AgentId::Opencode, &env.opencode_db, "oc-0001"))
        .expect("opencode v1 parse_session");
    assert_eq!(s1.meta.source, None);
}

/// OpenCode 2026-10-29 起把助手回复的内容块拆进 `session_part`,消息行只留 `content: []`
/// 的空壳(issue #97:只读消息行的话新版会话只剩用户的提问)。库在自己的临时目录里搭
#[test]
fn opencode_reads_assistant_content_from_session_part() {
    setup(); // 构造默认 adapter 时会探环境变量与默认位置,先换成假 HOME
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("opencode.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE session_v2 (
            id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
            time_created INTEGER, time_updated INTEGER, model TEXT,
            tokens_input INTEGER, tokens_output INTEGER, tokens_reasoning INTEGER,
            tokens_cache_read INTEGER, tokens_cache_write INTEGER,
            time_archived INTEGER, version TEXT
        );
        CREATE TABLE session_message (
            id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER,
            time_created INTEGER, time_updated INTEGER, data TEXT
        );
        CREATE TABLE session_part (
            message_id TEXT NOT NULL, session_id TEXT NOT NULL, ordinal INTEGER NOT NULL,
            type TEXT NOT NULL, call_id TEXT, time_created INTEGER NOT NULL,
            time_updated INTEGER NOT NULL, data TEXT NOT NULL,
            PRIMARY KEY (message_id, ordinal)
        );
        INSERT INTO session_v2 VALUES
            ('ocp-0001', NULL, '/Users/tester/Github/wakefx', 'OpenCode split parts',
             1795000000000, 1795000600000, '{"id":"demo-model","providerID":"opencode"}',
             10, 5, 2, 900, 30, NULL, '2.3.0');
        INSERT INTO session_message VALUES
            ('p-0','ocp-0001','user',0,1795000000000,1795000000000,
             '{"text":"OpenCode 查一下二维码组件"}'),
            ('p-1','ocp-0001','assistant',1,1795000001000,1795000001000,
             '{"model":{"id":"demo-model","providerID":"opencode"},"time":{"created":1795000001000,"completed":1795000001900},"content":[]}'),
            ('p-2','ocp-0001','skill',2,1795000002000,1795000002000,
             '{"skill":"sk_1","name":"review","text":"Review skill body"}'),
            ('p-3','ocp-0001','assistant',3,1795000003000,1795000003000,
             '{"content":[{"type":"text","text":"没拆过的老行,内容还在消息行里。"}]}'),
            ('p-4','ocp-0001','assistant',4,1795000004000,1795000004000,
             '{"content":[{"type":"text","text":"后写进消息行的一段"}]}'),
            ('p-5','ocp-0001','location-switched',5,1795000005000,1795000005000,'{}'),
            ('p-6','ocp-0001','idle',6,1795000006000,1795000006000,'{}'),
            -- 出错的一轮、还在生成的一轮:没有内容是正常的
            ('p-7','ocp-0001','assistant',7,1795000007000,1795000007000,
             '{"time":{"created":1795000007000,"completed":1795000007500},"error":{"type":"aborted"},"content":[]}'),
            ('p-8','ocp-0001','assistant',8,1795000008000,1795000008000,
             '{"time":{"created":1795000008000},"content":[]}'),
            -- 正常答完却一块内容都没有:内容多半又换了地方存
            ('p-9','ocp-0001','assistant',9,1795000009000,1795000009000,
             '{"time":{"created":1795000009000,"completed":1795000009500},"content":[]}');
        -- 故意不按 ordinal 的先后插入
        INSERT INTO session_part VALUES
            ('p-1','ocp-0001',2,'text',NULL,1795000001300,1795000001300,
             '{"type":"text","text":"找到泄漏点,已补清理回调。"}'),
            ('p-1','ocp-0001',0,'reasoning',NULL,1795000001100,1795000001100,
             '{"type":"reasoning","text":"先找 QrScanner 的挂载点"}'),
            ('p-1','ocp-0001',1,'tool','call_1',1795000001200,1795000001200,
             '{"type":"tool","id":"call_1","name":"grep","state":{"status":"completed","input":{"pattern":"useEffect"},"content":[{"type":"text","text":"src/QrScanner.tsx: useEffect(() => watch())"}]}}'),
            ('p-4','ocp-0001',0,'text',NULL,1795000004100,1795000004100,
             '{"text":"先拆进 session_part 的一段"}'),
            ('p-4','ocp-0001',1,'text',NULL,1795000004200,1795000004200,'not json'),
            -- 挂在用户消息上的块:没有哪条助手消息来领
            ('p-0','ocp-0001',0,'text',NULL,1795000000100,1795000000100,
             '{"type":"text","text":"没人领的一块"}');
        "#,
    )
    .unwrap();
    // 正文长度把 session_part 算上(那一项按字节数):回复写多了,增量扫描才认得出会话变了
    let stored: i64 = conn
        .query_row(
            "SELECT (SELECT SUM(LENGTH(data)) FROM session_message) \
             + (SELECT SUM(octet_length(data)) FROM session_part)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let adapter = OpencodeAdapter::new().with_custom_root(db);
    let refs = adapter.list_session_files().expect("opencode list");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].size, stored);
    // 会话行停在 1795000600000;内容块都更早,更新时间仍是会话行的
    assert_eq!(refs[0].mtime_ms, 1795000600000);

    let s = adapter.parse_session(&refs[0]).expect("parse_session");
    let t = adapter
        .parse_transcript(&refs[0])
        .expect("parse_transcript");
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    // 拆出去的内容按 ordinal 拼回:思考、工具调用、正文
    let a = &t.mainline[1];
    assert_eq!(a.text, "找到泄漏点,已补清理回调。");
    assert_eq!(a.thinking.as_deref(), Some("先找 QrScanner 的挂载点"));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "grep");
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner"));
    assert_eq!(a.model.as_deref(), Some("demo-model"));
    assert_eq!(t.mainline[2].text, "Review skill body");
    // 没拆过的老行照旧读消息行
    assert_eq!(t.mainline[3].text, "没拆过的老行,内容还在消息行里。");
    // 两处都有:先 session_part,后消息行(块里没写 type 的以 type 列为准)
    assert_eq!(
        t.mainline[4].text,
        "先拆进 session_part 的一段\n\n后写进消息行的一段"
    );
    // 未知行三处:解不开的那一行 session_part、正常答完却没有内容的 p-9、没人领的那一块。
    // 出错的 p-7、还在生成的 p-8 不算;location-switched / idle 是已知的状态记录
    assert_eq!(s.unknown_line_count, 3);
    assert_eq!(t.unknown_line_count, 3);
    assert_eq!(s.meta.message_count, 4);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1, 3, 4]
    );

    // 内容块原地改写成一样长的、会话行没动:长度不变,靠块自己的更新时间认出变了
    conn.execute(
        "UPDATE session_part SET data = replace(data, '泄漏点', '问题点'), \
         time_updated = 1795000700000 WHERE message_id = 'p-1' AND ordinal = 2",
        [],
    )
    .unwrap();
    // 库没换文件,列表按库戳缓存:换一个实例重读
    let again = OpencodeAdapter::new()
        .with_custom_root(dir.path().join("opencode.db"))
        .list_session_files()
        .expect("opencode list again");
    assert_eq!(again[0].size, stored);
    assert_eq!(again[0].mtime_ms, 1795000700000);

    // tokens_input 不含缓存,缓存读写另有两列
    assert_eq!(s.meta.tokens_used, Some(10 + 5 + 2 + 900 + 30));
}

#[test]
fn opencode_next_real_schema_contract() {
    let env = setup();
    let adapter = OpencodeAdapter::new();
    let roots = adapter.data_roots();
    assert!(
        roots.contains(&env.opencode_db),
        "stable 数据库路径必须保留"
    );
    assert!(
        roots.contains(&env.opencode_next_db),
        "next 数据库路径必须新增扫描"
    );

    let refs = adapter
        .list_session_files()
        .expect("opencode stable + next list");
    let r = refs
        .iter()
        .find(|r| r.native_id == "ocnext-0001")
        .expect("真实 session + session_message 会话应被列出");
    assert!(r
        .file_path
        .starts_with(env.opencode_next_db.to_string_lossy().as_ref()));
    let quick = adapter.quick_meta(&refs).expect("opencode next quick meta");
    assert_eq!(
        quick.get(&r.file_path).and_then(|m| m.source.as_deref()),
        Some("opencode2"),
        "列表快路径也必须带 preview 标记"
    );

    let s = adapter
        .parse_session(r)
        .expect("opencode next parse_session");
    let t = adapter
        .parse_transcript(r)
        .expect("opencode next parse_transcript");
    assert_eq!(s.meta.title, "OpenCode next real schema");
    assert_eq!(s.meta.model.as_deref(), Some("gpt-5.6"));
    assert_eq!(s.meta.tokens_used, Some(32));
    assert_eq!(s.meta.source.as_deref(), Some("opencode2"));
    assert_eq!(s.meta.message_count, 3); // user + assistant + shell tool-only message
    assert_eq!(s.unknown_line_count, 1); // only wibble-next;状态切换是已知元数据

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::User, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
        ]
    );
    let assistant = &t.mainline[2];
    assert_eq!(assistant.text, "next schema 解析成功。");
    assert!(assistant
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("effect 清理"));
    assert_eq!(assistant.tool_calls.len(), 1);
    assert_eq!(assistant.tool_calls[0].id, "tool-1");
    assert_eq!(assistant.tool_calls[0].name, "grep");
    assert_eq!(
        assistant.tool_calls[0].output.as_deref(),
        Some("src/QrScanner.tsx:42")
    );
    assert_eq!(t.mainline[4].tool_calls[0].name, "shell");
    assert_eq!(t.mainline[5].kind, MessageKind::CompactSummary);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 2, 4]
    );
}

#[test]
fn opencode_default_databases_can_be_removed_individually() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    let store = wake_core::db::Store::open(&dir.path().join("wake.db")).unwrap();

    store
        .add_removed_default_root("opencode", env.opencode_next_db.to_str().unwrap())
        .unwrap();
    let roster = wake_core::adapters::create_adapters_for(&store);
    let adapter = roster
        .iter()
        .find(|a| a.agent() == AgentId::Opencode)
        .expect("移除 next 根后 stable adapter 仍应保留");
    assert!(adapter.supports_individual_root_removal());
    assert!(adapter.data_roots().contains(&env.opencode_db));
    assert!(!adapter.data_roots().contains(&env.opencode_next_db));
    assert!(adapter
        .list_session_files()
        .unwrap()
        .iter()
        .any(|r| r.native_id == "oc-0001"));

    store
        .add_removed_default_root("opencode", env.opencode_db.to_str().unwrap())
        .unwrap();
    let roster = wake_core::adapters::create_adapters_for(&store);
    assert!(
        roster.iter().all(|a| a.agent() != AgentId::Opencode),
        "两条默认库都被移除后不应留下空 adapter"
    );
}

#[test]
fn pi_parse_contract() {
    setup();
    let adapter = PiAdapter::new();
    // file_ref 是公开 API:<timestamp>_<uuid>.jsonl 应剥出 uuid 作 native_id
    let path = fixture("pi/agent/sessions/--Users-tester-Github-wakefx--/2026-08-06T10-00-00-000Z_66666666-aaaa-bbbb-cccc-000000000006.jsonl");
    let r = adapter.file_ref(&path).expect("pi file_ref");
    assert_eq!(r.native_id, "66666666-aaaa-bbbb-cccc-000000000006");

    let s = adapter.parse_session(&r).expect("pi parse_session");
    let t = adapter.parse_transcript(&r).expect("pi parse_transcript");

    assert_eq!(s.meta.title, "Pi 查一下二维码组件的 useEffect() 清理");
    assert_eq!(s.meta.key, "pi:66666666-aaaa-bbbb-cccc-000000000006");
    // cwd 来自 session 首行,不反推有损编码目录名
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(s.meta.tokens_used, Some(4242 + 4300)); // 两次调用,含合并前的工具调用
    assert_eq!(t.meta.tokens_used, s.meta.tokens_used);
    // 合计以 totalTokens 为准:fixture 没写缓存那两项,多出来的分不出类别
    assert_usage(
        &s,
        &[
            "2026-08-06T10:00:08Z gpt-5.5 in=100 out=20 rest=4122",
            "2026-08-06T10:00:12Z gpt-5.5 in=200 out=30 rest=4070",
        ],
    );
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.meta.created_at, ms("2026-08-06T10:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-06T10:00:12Z"));
    // wibble-line 计 unknown;model_change/thinking_level_change 不计
    assert_eq!(s.unknown_line_count, 1);

    // 连续 assistant 行(中间只隔 toolResult)合并成一条
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    let a = &t.mainline[1];
    assert_eq!(a.text, "找到泄漏点,已补清理回调。");
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "bash");
    // toolResult 是独立 role 行,按 toolCallId 回填
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner"));
    assert!(!a.tool_calls[0].is_error);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );

    // omp 是 pi 的 fork,同一解析核心,只有 key 前缀不同
    let omp = PiAdapter::omp();
    let s2 = omp
        .parse_session(&pi_ref(AgentId::Omp))
        .expect("omp parse_session");
    assert_eq!(s2.meta.agent, AgentId::Omp);
    assert_eq!(s2.meta.key, "omp:66666666-aaaa-bbbb-cccc-000000000006");
    assert_eq!(s2.meta.title, "Pi 查一下二维码组件的 useEffect() 清理");
    assert_eq!(s2.meta.tokens_used, Some(4242 + 4300));
    assert_eq!(
        omp.parse_transcript(&pi_ref(AgentId::Omp))
            .unwrap()
            .meta
            .tokens_used,
        s2.meta.tokens_used
    );
}

/// Pi 自己会写的每种条目都认得(认不全的会话 Clean Up 不收):名字、摘要、`!` 命令与扩展消息
/// 进标题与转录,给模型看的和内部状态不进。条目形状照 Pi 的 docs/session-format.md
#[test]
fn pi_reads_every_entry_type_pi_writes() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("2026-12-01T10-00-00-000Z_66666666-aaaa-bbbb-cccc-000000000032.jsonl");
    let rows = [
        r#"{"type":"session","version":3,"id":"66666666-aaaa-bbbb-cccc-000000000032","timestamp":"2026-12-01T10:00:00.000Z","cwd":"/Users/tester/Github/wakefx"}"#,
        r#"{"type":"session_info","id":"e01","parentId":null,"timestamp":"2026-12-01T10:00:01.000Z","name":"Old name"}"#,
        r#"{"type":"message","id":"e02","parentId":"e01","timestamp":"2026-12-01T10:00:02.000Z","message":{"role":"system","content":"","sections":{"preamble":"You are a coding assistant"},"toolsAdded":[]}}"#,
        r#"{"type":"message","id":"e03","parentId":"e02","timestamp":"2026-12-01T10:00:03.000Z","message":{"role":"user","content":"Why does the scanner leak?"}}"#,
        r#"{"type":"message","id":"e04","parentId":"e03","timestamp":"2026-12-01T10:00:04.000Z","message":{"role":"assistant","content":[{"type":"text","text":"The watcher is never closed."}],"model":"gpt-5.5","usage":{"input":10,"output":5,"cacheRead":0,"cacheWrite":0,"totalTokens":15}}}"#,
        r#"{"type":"message","id":"e05","parentId":"e04","timestamp":"2026-12-01T10:00:05.000Z","message":{"role":"bashExecution","command":"npm test","output":"1 failing","exitCode":1,"cancelled":false,"truncated":false}}"#,
        r#"{"type":"custom","id":"e06","parentId":"e05","timestamp":"2026-12-01T10:00:06.000Z","customType":"todo","data":{"open":1}}"#,
        r#"{"type":"custom_message","id":"e07","parentId":"e06","timestamp":"2026-12-01T10:00:07.000Z","customType":"todo","content":"1 todo open","display":true}"#,
        r#"{"type":"custom_message","id":"e08","parentId":"e07","timestamp":"2026-12-01T10:00:08.000Z","customType":"todo","content":"for the model only","display":false}"#,
        r#"{"type":"label","id":"e09","parentId":"e08","timestamp":"2026-12-01T10:00:09.000Z","targetId":"e04","label":"cause"}"#,
        r#"{"type":"context_edit","id":"e10","parentId":"e09","timestamp":"2026-12-01T10:00:10.000Z","targetId":"e05","replacement":null}"#,
        r#"{"type":"usage","id":"e11","parentId":"e10","timestamp":"2026-12-01T10:00:11.000Z","kind":"cache_warm","provider":"openai","model":"gpt-5.5","usage":{"input":0,"output":0,"cacheRead":50,"cacheWrite":0,"totalTokens":50}}"#,
        r#"{"type":"compaction","id":"e12","parentId":"e11","timestamp":"2026-12-01T10:00:12.000Z","summary":"Found the leaking watcher","firstKeptEntryId":"e04","tokensBefore":900}"#,
        r#"{"type":"branch_summary","id":"e13","parentId":"e12","timestamp":"2026-12-01T10:00:13.000Z","fromId":"e12","summary":"Tried an AbortController"}"#,
        r#"{"type":"session_info","id":"e14","parentId":"e13","timestamp":"2026-12-01T10:00:14.000Z","name":"Scanner leak"}"#,
    ];
    fs::write(&path, rows.join("\n") + "\n").unwrap();
    let adapter = PiAdapter::new();
    let r = adapter.file_ref(&path).expect("pi file_ref");
    let s = adapter.parse_session(&r).expect("pi parse_session");
    let t = adapter.parse_transcript(&r).expect("pi parse_transcript");

    assert_eq!(s.unknown_line_count, 0);
    assert_eq!(t.unknown_line_count, 0);
    assert_eq!(s.meta.title, "Scanner leak");
    assert_eq!(s.meta.tokens_used, Some(15));
    assert_eq!(s.meta.updated_at, ms("2026-12-01T10:00:13Z"));
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::System, MessageKind::CompactSummary),
            (Role::System, MessageKind::CompactSummary),
        ]
    );
    let command = &t.mainline[2].tool_calls[0];
    assert_eq!(command.name, "bash");
    assert_eq!(command.output.as_deref(), Some("1 failing"));
    assert!(command.is_error);
    assert_eq!(t.mainline[3].text, "1 todo open");
    assert_eq!(t.mainline[4].text, "Found the leaking watcher");
    assert_eq!(t.mainline[5].text, "Tried an AbortController");

    // `/name` 清空后退回首条提问
    let cleared = r#"{"type":"session_info","id":"e15","parentId":"e14","timestamp":"2026-12-01T10:00:15.000Z","name":""}"#;
    fs::write(&path, rows.join("\n") + "\n" + cleared + "\n").unwrap();
    let s = adapter.parse_session(&adapter.file_ref(&path).unwrap());
    assert_eq!(s.unwrap().meta.title, "Why does the scanner leak?");
}

/// 类型认得、该有的字段却读不出来的条目照样计 unknown:Wake 没读到的,Clean Up 不能放行
#[test]
fn pi_counts_known_entries_it_cannot_read() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("2026-12-01T10-00-00-000Z_66666666-aaaa-bbbb-cccc-000000000033.jsonl");
    let adapter = PiAdapter::new();
    for row in [
        r#"{"type":"compaction","firstKeptEntryId":"e01","tokensBefore":900}"#,
        r#"{"type":"branch_summary","fromId":"e01","summary":["not a string"]}"#,
        r#"{"type":"custom_message","customType":"todo","content":"1 todo open"}"#,
        r#"{"type":"custom_message","customType":"todo","display":true}"#,
        r#"{"type":"custom_message","customType":"todo","content":[{"type":"chart"}],"display":true}"#,
        r#"{"type":"message","message":{"role":"bashExecution","output":"1 failing"}}"#,
        r#"{"type":"message","message":{"role":"bashExecution","command":"npm test"}}"#,
    ] {
        fs::write(&path, format!("{row}\n")).unwrap();
        let r = adapter.file_ref(&path).expect("pi file_ref");
        let t = adapter.parse_transcript(&r).expect("pi parse_transcript");
        assert_eq!(t.unknown_line_count, 1, "{row}");
        assert!(t.mainline.is_empty(), "{row}");
    }
}

/// 渲染核心与 Pi 共用,但 `role:"system"` 只在 Pi 的解析里认:OpenClaw 转录里出现仍计 unknown
#[test]
fn openclaw_still_counts_system_messages() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let path = openclaw_copy(tmp.path())
        .join("sessions")
        .join("dddddddd-aaaa-bbbb-cccc-000000000018.jsonl");
    let row = r#"{"type":"message","id":"s1","parentId":"u1","timestamp":"2026-08-07T10:00:06.000Z","message":{"role":"system","content":"prompt"}}"#;
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{}\n{row}\n", text.trim_end())).unwrap();
    let adapter = OpenclawAdapter::new().with_custom_root(tmp.path().join("agents"));
    let r = adapter.file_ref(&path).expect("openclaw file_ref");
    let s = adapter.parse_session(&r).expect("openclaw parse_session");
    assert_eq!(s.unknown_line_count, 1);
}

#[test]
fn finch_parse_contract() {
    setup();
    let adapter = FinchAdapter::new();
    let path = fixture("finch/pi/sessions/--Users-tester-Github-wakefx--/2026-11-20T10-00-00-000Z_7f7f0001-1111-4222-8333-444455556666.jsonl");
    // file_ref 是公开 API:<timestamp>_<uuid>.jsonl 应剥出 uuid 作 native_id
    let r = adapter.file_ref(&path).expect("finch file_ref");
    assert_eq!(r.native_id, "7f7f0001-1111-4222-8333-444455556666");

    let s = adapter.parse_session(&r).expect("finch parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("finch parse_transcript");

    // 改名走 pi.session.name(后写),盖过更早的 finch.session_info
    assert_eq!(s.meta.title, "二维码 useEffect 泄漏");
    assert_eq!(s.meta.key, "finch:7f7f0001-1111-4222-8333-444455556666");
    // cwd 来自 header,不反推有损编码的目录名
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("deepseek-v4.1-flash"));
    // 被重新生成掉的那条 assistant 不在当前分支上:它的 usage 不算
    assert_eq!(s.meta.tokens_used, Some(4242 + 430));
    assert_usage(
        &s,
        &[
            "2026-11-20T10:00:04Z deepseek-v4.1-flash in=4000 out=200 rest=42",
            "2026-11-20T10:00:12Z deepseek-v4.1-flash in=380 out=50",
        ],
    );
    assert_eq!(t.meta.tokens_used, s.meta.tokens_used);
    assert_eq!(s.meta.message_count, 3);
    assert_eq!(s.meta.created_at, 1795168800000);
    assert_eq!(s.meta.updated_at, 1795168812500);
    assert_eq!(s.meta.source, None);
    // wibble 事件计 unknown;value/list/usage 是已知运行时状态,不计
    assert_eq!(s.unknown_line_count, 1);

    // 当前分支:user → assistant(thinking + toolCall,末尾合并进同一条)
    // → compaction 摘要 → assistant;链外的 e4 不出现在转录里
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    let a = &t.mainline[1];
    // 这一轮只有 thinking 与工具调用,正文为空
    assert!(a.text.is_empty());
    assert_eq!(a.thinking.as_deref(), Some("先找 QrScanner 的挂载点。"));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "bash");
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner"));
    assert!(!a.tool_calls[0].is_error);
    assert!(t.mainline[2].text.contains("补 QrScanner 的 resize 清理"));
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1, 3]
    );

    // 会话内 fork:header 的 parentSessionId + finch.session_fork_committed 截点
    let fork_path = fixture("finch/pi/sessions/--Users-tester-Github-wakefx--/2026-11-21T09-00-00-000Z_7f7f0002-aaaa-4bbb-8ccc-ddddeeeeffff.jsonl");
    let fr = adapter.file_ref(&fork_path).expect("finch fork file_ref");
    let fs = adapter
        .parse_session(&fr)
        .expect("finch fork parse_session");
    let ft = adapter
        .parse_transcript(&fr)
        .expect("finch fork parse_transcript");
    // 分支自己没起过名:标题回退首条自己的提问,不是复制来的父会话那句话
    assert_eq!(
        fs.meta.title,
        "接着刚才的修复,把 resize 监听改成 AbortController"
    );
    // 创建时间是分出分支的时刻,复制来的历史不把它推到父会话的旧时间
    assert_eq!(fs.meta.created_at, 1795251600000);
    // 用量只算分支自己的(复制来的 4242 已经算在父会话上)
    assert_eq!(fs.meta.tokens_used, Some(400));
    // fork 复制来的那段的调用不在明细里
    assert_usage(
        &fs,
        &["2026-11-21T09:05:00Z deepseek-v4.1-flash in=300 out=100"],
    );
    // 复制来的两条 Text 折成一条 Meta 标记,分支自己的两句照常
    assert_eq!(
        roles_kinds(&ft.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(ft.mainline[0].text.contains("2 messages"));
    assert!(ft.mainline[0]
        .text
        .contains("inherited from the parent session"));
    assert_eq!(fs.meta.message_count, 2);

    // 父会话 id 写在子会话自己的首行里:关系按会话 key 报,父会话可以单独删
    let rooted = adapter.with_custom_root(fixture("finch"));
    assert_eq!(rooted.homes(), vec![fixture("finch")]);
    assert_eq!(
        sorted_links(rooted.as_ref()),
        vec![(
            "finch:7f7f0002-aaaa-4bbb-8ccc-ddddeeeeffff".to_string(),
            "finch:7f7f0001-1111-4222-8333-444455556666".to_string(),
        )]
    );
    assert!(adapter.child_outlives_parent(&fork_path.to_string_lossy()));
    assert!(!adapter.child_outlives_parent(&path.to_string_lossy()));
    // fork 是用户自己分出去的分支,不是 agent 派出去的子会话
    assert!(!fs.meta.spawned);
}

#[test]
fn grok_parse_contract() {
    setup();
    let adapter = GrokAdapter::new().with_custom_root(fixture("grok"));
    adapter.begin_scan();
    assert!(adapter.parent_links().unwrap().contains(&(
        "grok:aaaaaaaa-aaaa-bbbb-cccc-0000000000aa".into(),
        "grok:77777777-aaaa-bbbb-cccc-000000000007".into(),
    )));
    let parent_meta = fixture("grok/sessions/%2FUsers%2Ftester%2FGithub%2Fwakefx/77777777-aaaa-bbbb-cccc-000000000007/subagents/child-fixture/meta.json");
    assert!(adapter.is_snapshot_event(&parent_meta));
    // file_ref 是公开 API:只认 updates.jsonl,native_id 取会话目录名
    let path = fixture("grok/sessions/%2FUsers%2Ftester%2FGithub%2Fwakefx/77777777-aaaa-bbbb-cccc-000000000007/updates.jsonl");
    assert!(!adapter.is_snapshot_event(&path));
    let r = adapter.file_ref(&path).expect("grok file_ref");
    assert_eq!(r.native_id, "77777777-aaaa-bbbb-cccc-000000000007");
    assert!(adapter
        .file_ref(&path.with_file_name("chat_history.jsonl"))
        .is_none());

    let s = adapter.parse_session(&r).expect("grok parse_session");
    let t = adapter.parse_transcript(&r).expect("grok parse_transcript");

    assert_eq!(s.meta.title, "Grok QR scan cleanup"); // summary.json 标题优先
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx"); // info.cwd
    assert_eq!(s.meta.git_branch.as_deref(), Some("feat/qr"));
    assert_eq!(s.meta.model.as_deref(), Some("grok-composer-2.5-fast"));
    assert_eq!(s.meta.created_at, ms("2026-08-06T11:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-06T11:20:00Z"));
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.unknown_line_count, 1); // wibble_update;auto_compact_started 不计

    // chunk 流按角色段合并:两条 user chunk 拼成一条,thought/message/tool 全并入一条 assistant
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert_eq!(
        t.mainline[0].text,
        "Grok 看看二维码扫描,重点 useEffect() 清理"
    );
    assert_eq!(t.mainline[0].timestamp, Some(1786014300000));
    let a = &t.mainline[1];
    assert_eq!(a.text, "已定位泄漏,补了清理回调。");
    assert!(a
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("effect 泄漏"));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "Grep");
    // tool_call_update 的 content 文本回填 output;字节数组 rawOutput 不碰
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("found 2 matches"));
    assert!(!a.tool_calls[0].is_error);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );
}

/// 主会话 `subagents/` 下登记过的子代理会话是 agent 派出去的,Insights 不算它
#[test]
fn grok_registered_subagents_are_spawned() {
    setup();
    let home = tempfile::tempdir().unwrap();
    common::copy_tree(&fixture("grok"), home.path());
    let project = home
        .path()
        .join("sessions")
        .join("%2FUsers%2Ftester%2FGithub%2Fwakefx");
    let child = project.join("aaaaaaaa-aaaa-bbbb-cccc-0000000000aa");
    fs::create_dir_all(&child).unwrap();
    fs::copy(
        project
            .join("77777777-aaaa-bbbb-cccc-000000000007")
            .join("updates.jsonl"),
        child.join("updates.jsonl"),
    )
    .unwrap();

    let adapter = GrokAdapter::new().with_custom_root(home.path().to_path_buf());
    adapter.begin_scan();
    assert_eq!(
        spawned_ids(adapter.as_ref()),
        ["aaaaaaaa-aaaa-bbbb-cccc-0000000000aa"]
    );
}

/// 没发过消息就关掉的 Grok 会话只剩插件钩子之类的流水,不列(PR #55)。判据与解析器是
/// 同一个分类:只有思考、只有工具调用的会话照列,列出来的都解析得出消息,空壳一条都没有。
/// 钩子行的真实格式还没见过样本,这里只要它不是会起消息的更新;current_mode_update 是
/// 认得的非内容更新
#[test]
fn grok_skips_sessions_without_content() {
    use serde_json::json;
    setup();
    let home = tempfile::tempdir().unwrap();
    let cwd = home
        .path()
        .join("sessions")
        .join("%2FUsers%2Ftester%2FGithub%2Fwakefx");
    fs::create_dir_all(&cwd).unwrap();
    // 根在构造时按目录形状定下,sessions/ 得先在
    let adapter = GrokAdapter::new().with_custom_root(home.path().to_path_buf());
    let text =
        |kind: &str| json!({"sessionUpdate": kind, "content": {"type": "text", "text": "看看"}});
    let hook = json!({"sessionUpdate": "hook_execution", "hook": "session_start"});
    let mode = json!({"sessionUpdate": "current_mode_update", "currentModeId": "default"});
    for (id, updates, listed) in [
        ("shell", vec![hook.clone(), mode.clone()], false),
        ("thought", vec![text("agent_thought_chunk")], true),
        (
            "tool",
            vec![json!({"sessionUpdate": "tool_call", "title": "Grep"})],
            true,
        ),
        ("chat", vec![hook, mode, text("user_message_chunk")], true),
    ] {
        let dir = cwd.join(id);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("updates.jsonl");
        let body: String = updates
            .iter()
            .map(|update| format!("{}\n", json!({"params": {"update": update}})))
            .collect();
        fs::write(&path, body).unwrap();
        // 列表与监听都只经 file_ref
        assert_eq!(adapter.file_ref(&path).is_some(), listed, "{id}");
        let parsed = adapter
            .parse_session(&fs_ref(AgentId::Grok, &path, id))
            .unwrap();
        assert_eq!(parsed.meta.message_count > 0, listed, "{id}");
    }
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["chat", "thought", "tool"]);
}

#[test]
fn kimi_parse_contract() {
    setup();
    let adapter = KimiAdapter::new();
    // file_ref 是公开 API:只认 agents/main/wire.jsonl,native_id 取会话目录名
    let path = fixture("kimi/sessions/wd_wakefx_abc123/session_88888888-aaaa-bbbb-cccc-000000000008/agents/main/wire.jsonl");
    let r = adapter.file_ref(&path).expect("kimi file_ref");
    assert_eq!(r.native_id, "session_88888888-aaaa-bbbb-cccc-000000000008");

    let s = adapter.parse_session(&r).expect("kimi parse_session");
    let t = adapter.parse_transcript(&r).expect("kimi parse_transcript");

    assert_eq!(s.meta.title, "Kimi QR fix"); // state.json 标题优先
                                             // cwd 靠假 HOME 的 session_index.jsonl 反查(目录名 hash 不可反推)
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.created_at, ms("2026-08-06T12:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-06T12:30:00Z"));
    assert_eq!(s.meta.message_count, 2);
    // 走 context.append_loop_event 的只有一条两端都写的 tool.result,助手回复在
    // context.append_message 里:分不出是哪一端(命令行按步写的见 kimi_cli_wire_contract)
    assert_eq!(s.meta.source, None, "tool.result 两端都写,不算");
    // wibble.record 计 unknown;metadata/config/tools/turn.*/append_loop_event 不计
    assert_eq!(s.unknown_line_count, 1);

    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert_eq!(
        t.mainline[0].text,
        "Kimi 修一下二维码组件的 useEffect() 内存泄漏"
    );
    assert!(t.mainline[1].text.contains("QrScanner"));
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );

    // "New Session" 是占位标题,必须回退首条用户消息
    let placeholder = fs_ref(
        AgentId::Kimi,
        &fixture("kimi/sessions/wd_wakefx_abc123/session_99999999-aaaa-bbbb-cccc-000000000009/agents/main/wire.jsonl"),
        "session_99999999-aaaa-bbbb-cccc-000000000009",
    );
    let s2 = adapter
        .parse_session(&placeholder)
        .expect("kimi placeholder parse");
    assert_eq!(s2.meta.title, "占位标题会话应回退到这句");
    assert_eq!(s2.meta.source, None, "还没有助手回复,分不出是哪一端");
}

/// Kimi Code 桌面端(0.4x)的 wire(PR #61):助手回复在 agent.message.appended,包装层
/// `{message, meta}`;一次模型调用一条事件、多半只有 think,同一轮连续的助手事件并成
/// 一条回复(turn.step.* 不分割),think 进 thinking;新的一轮另起一条,哪怕那一轮的输入
/// 渲染不出来(只带视频)、没有用户消息隔开。user 角色与 turn.prompt 重复、跳过,tool 角色
/// 回填到调用上,不认识的角色与缺包装层都计未知行;每行带事件时间。列表走 list_session_files——主代理的 wire.jsonl 按路径分段
/// 认,原先按字符串比 `/agents/main/wire.jsonl`,Windows 的反斜杠路径一条都列不出来;
/// Kimi 在 Windows 上记的 `c:/…` 工作目录换成别家同款写法
#[test]
fn kimi_desktop_wire_contract() {
    setup();
    let session_id = "session_77777777-aaaa-bbbb-cccc-000000000007";
    let adapter = KimiAdapter::new().with_custom_root(fixture("kimi-desktop"));
    let refs = adapter.list_session_files().expect("kimi list");
    let sub_id = format!("{session_id}/sub-1");
    let mut ids: Vec<&str> = refs.iter().map(|r| r.native_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, vec![session_id, sub_id.as_str()]);
    let r = refs.iter().find(|r| r.native_id == session_id).unwrap();
    // 子代理的 wire.jsonl 作为子会话,按路径分段认
    let agents = Path::new(&r.file_path).parent().unwrap().parent().unwrap();
    let sub = agents.join("sub-1").join("wire.jsonl");
    let sub_ref = adapter.file_ref(&sub).expect("子代理作为子会话");
    assert_eq!(sub_ref.native_id, sub_id);
    assert_eq!(
        path_links(adapter.as_ref()),
        vec![edge(
            &format!("kimi:{sub_id}"),
            &format!("kimi:{session_id}")
        )]
    );

    let t = adapter
        .parse_transcript(r)
        .expect("kimi desktop transcript");
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    let reply = &t.mainline[1];
    assert_eq!(reply.text, "QrScanner 的 useEffect 少了清理回调,已补上。");
    assert_eq!(
        reply.thinking.as_deref(),
        Some("先看 QrScanner 的 useEffect\n\n找到了:没有返回清理函数")
    );
    assert_eq!(t.mainline[0].timestamp, Some(ms("2026-10-08T00:00:01Z")));
    assert_eq!(reply.timestamp, Some(ms("2026-10-08T00:00:02Z")));
    assert_eq!(t.mainline[2].text, "谢谢");
    assert_eq!(t.mainline[3].text, "不客气。");
    // 只带视频的那一轮:回复另起一条,不并进上一轮的「不客气。」;同一轮的两步并成一条
    assert_eq!(t.mainline[4].text, "视频里的按钮错位了。\n\n已经对齐。");
    assert_eq!(t.mainline[4].timestamp, Some(ms("2026-10-08T00:00:21Z")));
    // 缺包装层的一行 + 不认识的角色一行
    assert_eq!(t.unknown_line_count, 2);

    let s = adapter.parse_session(r).expect("kimi desktop session");
    assert_eq!(s.meta.title, "Kimi 修一下 QrScanner 的 useEffect 内存泄漏");
    let project = if cfg!(windows) {
        r"C:\Users\tester\Github\wakefx"
    } else {
        "C:/Users/tester/Github/wakefx"
    };
    assert_eq!(s.meta.project_path, project);
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.message_count, 5);
    assert_seq_contract(adapter.as_ref(), r);
    // 桌面端:工具结果偶尔也走 context.append_loop_event,有 agent.message.appended 就是桌面端;
    // 子代理一样
    assert_eq!(s.meta.source.as_deref(), Some("Desktop"));
    let sub = adapter
        .parse_session(&sub_ref)
        .expect("kimi desktop subagent");
    assert_eq!(sub.meta.source.as_deref(), Some("Desktop"));
}

/// Kimi 派出去的子代理(`agents/<id>/wire.jsonl`,state.json 里 `type: "sub"`)作为子会话入库:
/// native id 带上所在会话、按路径挂到会话下、标成派出去的;它收到的任务(origin
/// `system_trigger` / `subagent`)是它的"用户"那句,垫在前面的 `<git-context>` 不进标题。会话
/// 里派活的 Agent 调用按输出里的 `agent_id:` 指向子会话。在私有临时目录里搭
#[test]
fn kimi_subagents_become_child_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let session_id = "session_d1111111-aaaa-bbbb-cccc-000000000001";
    let session = tmp
        .path()
        .join("sessions")
        .join("wd_subfx_1")
        .join(session_id);
    let main = session.join("agents").join("main");
    let sub = session.join("agents").join("agent-1");
    fs::create_dir_all(&main).unwrap();
    fs::create_dir_all(&sub).unwrap();
    let lines = |rows: &[serde_json::Value]| -> String {
        rows.iter().map(|row| format!("{row}\n")).collect()
    };
    let event = |time: i64, event: serde_json::Value| serde_json::json!({ "type": "context.append_loop_event", "time": time, "event": event });
    fs::write(
        session.join("state.json"),
        serde_json::json!({ "title": "Review the parser", "agents": {
            "main": { "type": "main", "parentAgentId": null },
            "agent-1": { "type": "sub", "parentAgentId": "main" } } })
        .to_string(),
    )
    .unwrap();
    fs::write(
        main.join("wire.jsonl"),
        lines(&[
            serde_json::json!({ "type": "turn.prompt", "time": 1791417601000i64,
                "input": [{ "type": "text", "text": "Review the parser" }],
                "origin": { "kind": "user" } }),
            event(1791417602000, serde_json::json!({ "type": "tool.call", "toolCallId": "call-1",
                "name": "Agent", "args": { "description": "Check the parser",
                    "prompt": "Look at src/parser.rs", "subagent_type": "explore" } })),
            event(1791417609000, serde_json::json!({ "type": "tool.result", "toolCallId": "call-1",
                "result": { "isError": false, "output":
                    "agent_id: agent-1\nactual_subagent_type: explore\nstatus: completed\n\n[summary]\nTwo problems." } })),
        ]),
    )
    .unwrap();
    fs::write(
        sub.join("wire.jsonl"),
        lines(&[
            serde_json::json!({ "type": "turn.prompt", "time": 1791417603000i64,
                "input": [{ "type": "text",
                    "text": "<git-context>\nWorking directory: /w\n</git-context>\n\nLook at src/parser.rs" }],
                "origin": { "kind": "system_trigger", "name": "subagent" } }),
            event(1791417605000, serde_json::json!({ "type": "content.part",
                "part": { "type": "text", "text": "Two problems." } })),
        ]),
    )
    .unwrap();
    let adapter = KimiAdapter::new().with_custom_root(tmp.path().to_path_buf());

    let sub_id = format!("{session_id}/agent-1");
    let refs = adapter.list_session_files().unwrap();
    let mut ids: Vec<&str> = refs.iter().map(|r| r.native_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, [session_id, sub_id.as_str()]);
    let sub_ref = refs.iter().find(|r| r.native_id == sub_id).unwrap();
    let child = adapter.parse_session(sub_ref).unwrap().meta;
    assert_eq!(child.key, format!("kimi:{sub_id}"));
    assert!(child.spawned);
    assert_eq!(
        child.title, "Look at src/parser.rs",
        "任务前面垫的仓库现状不进标题"
    );
    assert_eq!(child.message_count, 2, "它收到的任务是它的用户消息");
    assert_eq!(
        (child.created_at, child.updated_at),
        (1791417603000, 1791417605000),
        "时间按它自己的消息算,不用会话的 state.json"
    );
    assert_seq_contract(adapter.as_ref(), sub_ref);
    assert_eq!(
        path_links(adapter.as_ref()),
        vec![edge(
            &format!("kimi:{sub_id}"),
            &format!("kimi:{session_id}")
        )]
    );
    assert_eq!(
        adapter.session_paths(&child),
        [sub.to_string_lossy().to_string()],
        "子代理只带走它自己的 agent 目录"
    );
    assert!(!resumable(&adapter, &child), "子代理不是能单独恢复的会话");

    let main_ref = refs.iter().find(|r| r.native_id == session_id).unwrap();
    let t = adapter.parse_transcript(main_ref).unwrap();
    let call = t
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .find(|c| c.id == "call-1")
        .expect("派活的调用");
    assert_eq!(call.child_id, Some(sub_id.clone()));
    let sidechains: Vec<(&str, Option<&str>, Option<&str>)> = t
        .sidechains
        .iter()
        .map(|s| {
            (
                s.id.as_str(),
                s.description.as_deref(),
                s.agent_type.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        sidechains,
        [("agent-1", Some("Check the parser"), Some("explore"))]
    );
    assert_eq!(
        adapter.load_sidechain(main_ref, "agent-1").unwrap().len(),
        2,
        "MCP 的 subagent 参数读得到"
    );

    // 在 Kimi 里归档会话只改 state.json:子代理跟着归档。它的转录没动、收不到事件——引用里
    // 并着归档那一位,state.json 的事件经 ref_dependents 交出它
    assert!(!child.archived);
    let state = session.join("state.json");
    fs::write(&state, r#"{"title":"Review the parser","archived":true}"#).unwrap();
    let wire = sub.join("wire.jsonl");
    assert_eq!(adapter.ref_dependents(&state), [wire.clone()]);
    assert!(adapter.ref_dependents(&main.join("wire.jsonl")).is_empty());
    let archived = adapter.file_ref(&wire).unwrap();
    assert_ne!(
        (archived.mtime_ms, archived.size),
        (sub_ref.mtime_ms, sub_ref.size),
        "全量扫描认得出它变了"
    );
    assert!(adapter.parse_session(&archived).unwrap().meta.archived);
}

/// Kimi Code CLI(agent-core 0.29)的真实记录流(合成 fixture,形状照 Kimi 自己的
/// `reduceWireRecords`):助手回复按步写在 context.append_loop_event(think / text 块、
/// tool.call 与 tool.result),同一轮的各步并成一条、工具结果回填;用户输入的
/// context.append_message 回声跳过,只带视频的输入渲染不出来时由回声顶上;后台任务通知
/// 这类系统产生的输入记 Meta,注入与目标续跑不显示;压缩摘要单独一条;不认识的 origin 与
/// 记录类型计未知行。另有分叉会话(forked 之前折成一条、挂回父会话、已归档)与从旧版
/// kimi-cli 迁移来的 `ses_` 会话(只有 context.append_message、没有时间)
#[test]
fn kimi_cli_wire_contract() {
    setup();
    let main_id = "session_c1111111-aaaa-bbbb-cccc-000000000001";
    let fork_id = "session_c2222222-aaaa-bbbb-cccc-000000000002";
    let migrated_id = "ses_c3333333-aaaa-bbbb-cccc-000000000003";
    let adapter = KimiAdapter::new().with_custom_root(fixture("kimi-cli"));
    let refs: std::collections::HashMap<String, SessionFileRef> = adapter
        .list_session_files()
        .expect("kimi list")
        .into_iter()
        .map(|r| (r.native_id.clone(), r))
        .collect();
    let mut ids: Vec<&str> = refs.keys().map(String::as_str).collect();
    ids.sort();
    assert_eq!(ids, vec![migrated_id, main_id, fork_id]);

    let r = &refs[main_id];
    let t = adapter.parse_transcript(r).expect("kimi cli transcript");
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
            (Role::User, MessageKind::Meta),
        ]
    );
    let m = &t.mainline;
    assert_eq!(m[0].text, "QrScanner 的 useEffect 有内存泄漏,修一下");
    assert_eq!(m[0].timestamp, Some(ms("2026-10-08T00:00:01Z")));
    // 两步并成一条:think 进 thinking,工具结果回填到调用上
    assert_eq!(m[1].text, "我先看看 QrScanner。\n\n缺了清理回调,已补上。");
    assert_eq!(m[1].thinking.as_deref(), Some("先读 QrScanner"));
    let calls: Vec<(&str, &str, bool)> = m[1]
        .tool_calls
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.output.as_deref().unwrap_or(""),
                c.is_error,
            )
        })
        .collect();
    assert_eq!(
        calls,
        vec![(
            "ReadFile",
            "useEffect(() => { scanner.start() }, [])",
            false
        )]
    );
    assert!(m[2].text.starts_with("<notification"));
    // 只带视频的输入渲染不出来:由进上下文的那份回声顶上
    assert_eq!(m[3].text, "<video path=\"/tmp/demo.mp4\"></video>");
    assert_eq!(m[4].text, "视频里按钮错位了。");
    assert_eq!(m[4].tool_calls[0].output.as_deref(), Some("1 failing"));
    assert!(m[4].tool_calls[0].is_error);
    assert!(m[5].text.contains("QrScanner 的内存泄漏"));
    assert_eq!(m[6].text, "来源不认识的输入");
    // 不认识的 origin 一次 + 不认识的记录类型一次;用量、请求快照、权限等都认得
    assert_eq!(t.unknown_line_count, 2);
    let s = adapter.parse_session(r).expect("kimi cli session");
    assert_eq!(s.meta.title, "修 QrScanner 泄漏");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.message_count, 4);
    assert!(!s.meta.archived);
    assert_eq!(s.meta.source.as_deref(), Some("CLI"));
    assert_seq_contract(adapter.as_ref(), r);

    // 分叉:forked 之前从父会话复制来的那段折成一条;state.json 的 archived 照搬
    let fork = adapter
        .parse_transcript(&refs[fork_id])
        .expect("kimi fork transcript");
    assert_eq!(
        roles_kinds(&fork.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(fork.mainline[0]
        .text
        .contains("2 messages inherited from the parent session"));
    assert_eq!(fork.mainline[2].text, "已抽成 useQrScanner。");
    assert!(fork.meta.archived);
    // 来源看 forked 之后自己的记录(命令行按步写的)
    assert_eq!(fork.meta.source.as_deref(), Some("CLI"));
    assert_eq!(
        adapter.parent_links(),
        Some(vec![(format!("kimi:{fork_id}"), format!("kimi:{main_id}"))])
    );

    // 迁移来的会话:没有 turn 记录,用户消息来自 context.append_message
    let migrated = adapter
        .parse_transcript(&refs[migrated_id])
        .expect("kimi migrated transcript");
    assert_eq!(
        roles_kinds(&migrated.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(
        migrated.mainline[1].text,
        "我来查一下。\n\n目录里只有 README。"
    );
    assert_eq!(
        migrated.mainline[1].tool_calls[0].output.as_deref(),
        Some("README.md")
    );
    assert_eq!(migrated.unknown_line_count, 0);
    assert_eq!(
        migrated.meta.source, None,
        "迁移来的回复在 context.append_message 里,分不出是哪一端"
    );

    // 自定义 location 只选到某个 wd_* 工作目录桶:会话照样列得出,工作目录照样查得到
    let bucket = KimiAdapter::new()
        .with_custom_root(fixture("kimi-cli").join("sessions").join("wd_wakefx_cli1"));
    let listed = bucket.list_session_files().expect("kimi bucket list");
    assert_eq!(listed.len(), 3);
    let one = listed.iter().find(|r| r.native_id == main_id).unwrap();
    assert_eq!(
        bucket.parse_session(one).unwrap().meta.project_path,
        "/Users/tester/Github/wakefx"
    );
}

#[test]
fn antigravity_parse_contract() {
    let env = setup();
    let adapter = AntigravityAdapter::new();

    // 子会话(parent_conversation_id 非空)照列、挂到父会话下;nesting_depth 大于 0
    // 却没记父会话的挂不上,不列
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("antigravity list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["ag-0001", "ag-0002"]);
    assert_eq!(
        sorted_links(&adapter),
        vec![edge("antigravity:ag-0002", "antigravity:ag-0001")]
    );

    let r = db_ref(AgentId::Antigravity, &env.antigravity_db, "ag-0001");
    let s = adapter
        .parse_session(&r)
        .expect("antigravity parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("antigravity parse_transcript");

    assert_eq!(s.meta.title, "QR overlay polish"); // 标题在 preview 列
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx"); // file:// URI 解码
    assert_eq!(s.meta.project_name, "wakefx");
    // 带 +00:00 偏移的 datetime 必须解析成功(不能落到 0/mtime 兜底)
    assert_eq!(s.meta.created_at, ms("2026-08-06T13:00:00Z"));
    assert_eq!(s.meta.message_count, 12); // step_count
    assert!(s.meta.file_path.ends_with("#ag-0001")); // 虚拟路径
    assert_eq!(s.meta.source, None, "老库没有 app_data_dir,分不出是哪一端");

    // 正文加密:唯一一条 System 消息承载 preview 与说明,FTS 搜得到 preview
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![(Role::System, MessageKind::Text)]
    );
    assert!(t.mainline[0].text.contains("QR overlay polish"));
    assert!(t.mainline[0].text.contains("encrypted"));
    assert_eq!(s.units.len(), 1);
    assert!(s.units[0].text.contains("QR overlay polish"));
    // 子会话是 agent 派出去的,Insights 不算它
    assert!(!s.meta.spawned);
    let r2 = db_ref(AgentId::Antigravity, &env.antigravity_db, "ag-0002");
    assert!(adapter.parse_session(&r2).unwrap().meta.spawned);
}

/// 新版本写下的明文转录(PR #52 整理的格式,合成 fixture):转录与索引卡片都如实列出,
/// 同一个 id 由 dedup_rank 让转录胜出;索引里的子会话两种都照列,挂到父会话下
#[test]
fn antigravity_transcripts_replace_index_cards() {
    use common::AgIndexRow;
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let gemini = tmp.path().join(".gemini");
    let db = common::build_antigravity_index(
        &gemini,
        &[
            AgIndexRow {
                id: "ag-1",
                preview: "Dashboard buttons",
                workspace: "/Users/tester/Github/dashboard",
                app: "antigravity-ide",
                ..Default::default()
            },
            AgIndexRow {
                id: "ag-2",
                preview: "Card only conversation",
                workspace: "/Users/tester/Github/wakefx",
                app: "antigravity",
                ..Default::default()
            },
            AgIndexRow {
                id: "ag-3",
                preview: "Spawned helper",
                workspace: "/Users/tester/Github/dashboard",
                parent: "ag-1",
                app: "antigravity-ide",
            },
        ],
    );
    let ide = gemini.join("antigravity-ide").join("brain");
    let desktop = gemini.join("antigravity").join("brain");
    let asked = ms("2026-08-30T02:11:10Z");
    // 第一张贴图在第一轮之后几秒;第二张离哪一轮都差出两个小时,不挂
    let t1 =
        common::stage_antigravity_transcript(&ide, "ag-1", &[asked + 3_000, asked + 2 * 3_600_000]);
    // 指到会话目录外面的贴图(远程镜像原样保留符号链接)不读
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside.png");
        fs::write(&outside, b"\x89PNG\r\n\x1a\noutside").unwrap();
        let uploads = ide.join("ag-1").join(".user_uploaded");
        std::os::unix::fs::symlink(
            &outside,
            uploads.join(format!("media_{}.png", asked + 5_000)),
        )
        .unwrap();
    }
    let t3 = common::stage_antigravity_transcript(&ide, "ag-3", &[]);
    let t4 = common::stage_antigravity_transcript(&desktop, "ag-4", &[]);
    // brain 根下不是会话的目录(浏览器子代理的临时录屏)
    fs::create_dir_all(desktop.join("tempmediaStorage")).unwrap();

    let adapter = AntigravityAdapter::new().with_custom_root(gemini.clone());
    assert_eq!(
        adapter.data_roots(),
        vec![
            db.clone(),
            desktop.clone(),
            ide.clone(),
            gemini.join("antigravity-cli").join("brain")
        ]
    );
    let mut refs = adapter.list_session_files().expect("antigravity list");
    refs.sort_by(|a, b| (&a.native_id, &a.file_path).cmp(&(&b.native_id, &b.file_path)));
    let card = |id: &str| format!("{}#{id}", db.display());
    let listed: Vec<(&str, String)> = refs
        .iter()
        .map(|r| (r.native_id.as_str(), r.file_path.clone()))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("ag-1", card("ag-1")),
            ("ag-1", t1.to_string_lossy().to_string()),
            ("ag-2", card("ag-2")),
            ("ag-3", card("ag-3")),
            ("ag-3", t3.to_string_lossy().to_string()),
            ("ag-4", t4.to_string_lossy().to_string()),
        ]
    );
    assert_eq!(
        sorted_links(adapter.as_ref()),
        vec![edge("antigravity:ag-3", "antigravity:ag-1")]
    );
    // 同一个 id 的完整转录(0) > 精简转录(1) > 索引卡片(2)
    let full_path = t1.with_file_name("transcript_full.jsonl");
    assert_eq!(adapter.dedup_rank(&full_path.to_string_lossy()), 0);
    assert_eq!(adapter.dedup_rank(&refs[1].file_path), 1);
    assert_eq!(adapter.dedup_rank(&refs[0].file_path), 2);
    // 子会话的转录与卡片都标成派出去的;没进索引的转录(ag-4)认不出,按用户的算
    let spawned = |ix: usize| adapter.parse_session(&refs[ix]).unwrap().meta.spawned;
    assert_eq!(
        (0..refs.len()).map(spawned).collect::<Vec<_>>(),
        vec![false, false, false, true, true, false]
    );

    let r = &refs[1];
    let s = adapter.parse_session(r).expect("ag-1 parse_session");
    let t = adapter.parse_transcript(r).expect("ag-1 parse_transcript");
    assert_eq!(s.meta.key, "antigravity:ag-1");
    // 索引没起标题(title 列空),第一轮请求压过 preview
    assert_eq!(s.meta.title, "Fix the button layout on the dashboard");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/dashboard");
    assert_eq!(s.meta.source.as_deref(), Some("IDE"));
    assert_eq!(s.meta.model.as_deref(), Some("Gemini 3.7 Flash (High)"));
    assert_eq!(s.meta.created_at, asked);
    assert_eq!(s.meta.updated_at, ms("2026-08-30T02:12:06Z"));
    assert_eq!(t.unknown_line_count, 1);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    let answer = &t.mainline[1];
    assert!(answer.text.contains("updated the button alignment"));
    assert!(answer
        .thinking
        .as_deref()
        .is_some_and(|thinking| thinking.contains("find where the buttons")));
    // 一轮里的两步并成一条;工具结果按调用顺序回填
    let tools: Vec<(&str, &str)> = answer
        .tool_calls
        .iter()
        .map(|call| (call.name.as_str(), call.output.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(
        tools,
        vec![
            ("view_file", "pub fn render_buttons() {}"),
            ("grep_search", "src/ui.rs:12: pub fn render_buttons() {}"),
            ("run_command", "test result: ok. 5 passed"),
        ]
    );
    assert_eq!(answer.tool_calls[0].input_preview, "View ui.rs");
    // 装在 JSON 字符串里的参数也解开
    assert_eq!(answer.tool_calls[1].input_preview, "render_buttons");
    assert!(answer.tool_calls[1]
        .input
        .as_deref()
        .is_some_and(|input| input.contains("\"SearchPath\"")));
    // 贴图只在详情页解码,挂在正文末尾
    let asked_msg = &t.mainline[0];
    assert_eq!(asked_msg.images.len(), 1);
    assert_eq!(asked_msg.images[0].media_type, "image/png");
    assert_eq!(asked_msg.images[0].text_offset, asked_msg.text.len());
    assert!(t.mainline[3].images.is_empty());
    assert_seq_contract(adapter.as_ref(), r);

    // 卡片:preview 作标题,正文是加密说明;同一会话转录读不出时就是它。来自哪一端按索引记的
    // app 数据目录
    let card1 = adapter.parse_transcript(&refs[0]).expect("ag-1 card");
    assert_eq!(card1.meta.title, "Dashboard buttons");
    assert_eq!(card1.meta.source.as_deref(), Some("IDE"));
    let card2 = adapter.parse_transcript(&refs[2]).expect("ag-2 card");
    assert_eq!(card2.meta.title, "Card only conversation");
    assert_eq!(card2.meta.source.as_deref(), Some("Desktop"));
    assert!(card2.mainline[0].text.contains("encrypted"));

    // 没进索引的会话:工作区取工具的工作目录,来自哪一端看转录所在的 app 数据目录(桌面端)
    let r4 = refs.iter().find(|r| r.native_id == "ag-4").expect("ag-4");
    let s4 = adapter.parse_session(r4).expect("ag-4 parse_session");
    assert_eq!(s4.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s4.meta.source.as_deref(), Some("Desktop"));
    assert_eq!(s4.meta.title, "Fix the button layout on the dashboard");

    // watcher 入口与列表同一个判据(含索引那一行算进的指纹)
    let watched = adapter.file_ref(&t1).expect("ag-1 转录");
    assert_eq!(
        (watched.native_id.as_str(), watched.mtime_ms, watched.size),
        ("ag-1", r.mtime_ms, r.size)
    );
    assert_eq!(
        adapter.file_ref(&t3).map(|r| r.native_id).as_deref(),
        Some("ag-3"),
        "子会话照列"
    );
    // 转录会话整个目录进废纸篓,卡片只记墓碑
    assert_eq!(
        adapter.session_paths(&s.meta),
        vec![ide.join("ag-1").to_string_lossy().to_string()]
    );
    assert_eq!(adapter.cleanup_paths(&card2.meta), None);

    // 一条消息都读不出的转录算解析失败(scanner 据此退回同一会话的卡片)
    let broken = common::stage_antigravity_transcript(&desktop, "ag-5", &[]);
    fs::write(&broken, "{\"type\":\"USER_INPUT\",\"content\":\"trunc").unwrap();
    let broken_ref = adapter.file_ref(&broken).expect("ag-5 转录");
    assert!(adapter.parse_session(&broken_ref).is_err());

    // 索引库删掉了:卡片不再列,不交回上一次读到的
    fs::remove_file(&db).unwrap();
    let after: Vec<String> = adapter
        .list_session_files()
        .expect("antigravity list without index")
        .into_iter()
        .map(|r| r.file_path)
        .collect();
    assert!(
        after.iter().all(|path| path.ends_with("transcript.jsonl")),
        "{after:?}"
    );

    // 自定义 location 的其余形状:单个 brain、app 数据目录、索引所在目录(连同 CLI 的 brain)
    let roots = |dir: PathBuf| AntigravityAdapter::new().with_custom_root(dir).data_roots();
    assert_eq!(roots(ide.clone()), vec![ide.clone()]);
    assert_eq!(roots(gemini.join("antigravity-ide")), vec![ide.clone()]);
    assert_eq!(
        roots(gemini.join("antigravity-cli")),
        vec![db.clone(), gemini.join("antigravity-cli").join("brain")]
    );
}

// ---------------------------------------------------------------- seq 契约

/// 跨文件不变量 1:FTS 单元的 seq 必须能在详情页 mainline 中找到同号消息,
/// 且 mainline seq 从 0 严格递增(搜索跳转按 seq 定位依赖此契约)。
fn assert_seq_contract(adapter: &dyn AgentAdapter, r: &SessionFileRef) {
    let tag = r.agent.as_str();
    let s = adapter
        .parse_session(r)
        .unwrap_or_else(|e| panic!("[{tag}] parse_session: {e}"));
    let t = adapter
        .parse_transcript(r)
        .unwrap_or_else(|e| panic!("[{tag}] parse_transcript: {e}"));

    assert!(!t.mainline.is_empty(), "[{tag}] mainline 不应为空");
    for (i, m) in t.mainline.iter().enumerate() {
        assert_eq!(m.seq, i as i64, "[{tag}] mainline seq 必须从 0 严格递增");
    }

    assert!(
        !s.units.is_empty(),
        "[{tag}] fixture 应产出至少一个 FTS 单元"
    );
    let seqs: HashSet<i64> = t.mainline.iter().map(|m| m.seq).collect();
    for u in &s.units {
        assert!(
            seqs.contains(&u.seq),
            "[{tag}] unit seq {} 在 mainline 中不存在",
            u.seq
        );
        let m = &t.mainline[u.seq as usize];
        assert_eq!(m.role, u.role, "[{tag}] seq {} 两侧角色不一致", u.seq);
    }

    // 两条解析路径共用核心解析器,meta 关键字段必须一致
    assert_eq!(s.meta.key, t.meta.key, "[{tag}] key 两侧不一致");
    assert_eq!(s.meta.title, t.meta.title, "[{tag}] title 两侧不一致");
    assert_eq!(
        s.meta.message_count, t.meta.message_count,
        "[{tag}] message_count 两侧不一致"
    );
}

#[test]
fn watch_paths_derive_from_data_roots() {
    // watch_paths 没有各家实现,统一由 data_roots 的"现存目录"子集派生——
    // 直接断言派生关系本体,外加 SQLite 型必须无监听目录这条语义守卫
    // (watcher 只认 .jsonl,库变更靠启动/手动刷新;有人把库文件的父目录
    // 塞进 data_roots 就会破)
    let _env = setup();
    for a in wake_core::adapters::create_adapters() {
        let tag = a.agent().as_str();
        let watched = a.watch_paths();
        // 唯一的例外:Kilo 旧版扩展的任务目录不进监听(每个任务里一整份 checkpoints 影子
        // git 仓库,见 adapters::kilo);它的新版实例是库文件,本来就没有监听目录。
        // Claude Code 的默认实例另听桌面端的会话记录(见 adapters::claude_desktop),假 HOME
        // 里没有那个目录,所以这里照常相等;它由 claude.rs 的单测卡着
        let expect: Vec<std::path::PathBuf> = if a.agent() == AgentId::Kilo {
            Vec::new()
        } else {
            a.data_roots().into_iter().filter(|p| p.is_dir()).collect()
        };
        assert_eq!(
            watched, expect,
            "[{tag}] watch_paths 必须等于 data_roots 的现存目录子集"
        );
        if matches!(
            a.agent(),
            AgentId::Copilot | AgentId::Opencode | AgentId::Antigravity
        ) {
            assert!(watched.is_empty(), "[{tag}] SQLite 型不该有监听目录");
        }
    }
}

#[test]
fn overlapping_watch_roots_dispatch_to_deepest() {
    // env 自定义根可以落在别家数据树内(CODEX_HOME=~/.claude/projects/codex
    // 这类):事件分派必须取最长匹配根,首个命中会把 codex 的 rollout 交给
    // claude 的 file_ref(对 .jsonl 宽松)以错误 agent 入库。
    // 兄弟目录同名前缀(projects vs projects-old)靠 Path 组件语义天然免疫
    use std::path::{Path, PathBuf};
    let roots = vec![
        (PathBuf::from("/h/.claude/projects"), AgentId::ClaudeCode),
        (
            PathBuf::from("/h/.claude/projects/codex/sessions"),
            AgentId::Codex,
        ),
    ];
    let deep = Path::new("/h/.claude/projects/codex/sessions/2026/08/rollout-x.jsonl");
    assert_eq!(
        wake_core::watcher::resolve_watch_agent(&roots, deep),
        Some(AgentId::Codex),
        "嵌套根必须归最深那家"
    );
    let shallow = Path::new("/h/.claude/projects/p1/sess.jsonl");
    assert_eq!(
        wake_core::watcher::resolve_watch_agent(&roots, shallow),
        Some(AgentId::ClaudeCode)
    );
    let sibling = Path::new("/h/.claude/projects-old/p1/sess.jsonl");
    assert_eq!(
        wake_core::watcher::resolve_watch_agent(&roots, sibling),
        None,
        "同名前缀兄弟目录不该匹配"
    );
}

/// 列会话与 file_ref(watcher 的入口)必须是同一个判据。假 HOME 是 copy_tree 拷出来的,路径
/// 用本平台的分隔符,所以 Windows CI 上这里跑的就是反斜杠路径——拿写死 `/` 的字符串比路径的
/// file_ref 在那里一条都对不上:会话只在全量扫描时出现,实时更新全丢(Kimi 在 PR #61 之前
/// 在 Windows 上连列都列不出来,Cursor / Gemini 的实时更新、Claude 的子代理过滤同病)。
/// 只看真实文件:SQLite 型的 `<db>#<id>` 虚拟路径不走 watcher
#[test]
fn listed_sessions_round_trip_through_file_ref() {
    setup();
    for adapter in wake_core::adapters::create_adapters() {
        let tag = adapter.agent().as_str();
        for r in adapter.list_session_files().unwrap_or_default() {
            let path = Path::new(&r.file_path);
            if !path.is_file() {
                continue;
            }
            let back = adapter
                .file_ref(path)
                .unwrap_or_else(|| panic!("[{tag}] file_ref 不认列表里的 {}", r.file_path));
            assert_eq!(back.native_id, r.native_id, "[{tag}] {}", r.file_path);
            // 戳也得一样:边车并进引用的家,两条路算出来的不一样,增量与全量就互相判脏
            assert_eq!(
                (back.mtime_ms, back.size),
                (r.mtime_ms, r.size),
                "[{tag}] {}",
                r.file_path
            );
        }
    }
    // 反过来:子代理转录(文件确实在)不是会话,按所在目录拒掉。逐段 join,Windows 上同样是
    // 反斜杠路径
    let mut sub = fixture("claude");
    sub.extend([
        "projects",
        "-Users-tester-Github-wakefx",
        "11111111-aaaa-bbbb-cccc-000000000001",
        "subagents",
        "agent-fixture01.jsonl",
    ]);
    assert!(sub.is_file());
    assert!(ClaudeAdapter::new().file_ref(&sub).is_none());
}

#[test]
fn data_roots_contract() {
    // roster 覆盖契约:create_adapters 返回全量各家(不按 detect 过滤,
    // scanner 对缺根家靠各自 list_session_files 降级为空);每个实例必须给出
    // 绝对路径的数据根——"Session locations" 面板、watch_paths 派生、按
    // (agent, 根) 计数全都建立在它上面
    let _env = setup();
    let adapters = wake_core::adapters::create_adapters();
    assert_eq!(
        adapters.len(),
        DEFAULT_INSTANCES,
        "全量 roster 必须含每家(本机没装的也在)与每个数据源"
    );
    for a in &adapters {
        let tag = a.agent().as_str();
        let roots = a.data_roots();
        assert!(!roots.is_empty(), "[{tag}] data_roots 不能为空");
        for r in &roots {
            assert!(r.is_absolute(), "[{tag}] 路径须为绝对路径: {r:?}");
        }
    }
    // 假 HOME 里造过数据的四家必须被 detect(默认实现 = data_roots 任一存在)
    // 认出;其中三家是 SQLite 型,它们 watch_paths 恒空,这正是 data_roots
    // 独立存在的理由
    let detected: Vec<&str> = adapters
        .iter()
        .filter(|a| a.detect())
        .map(|a| a.agent().as_str())
        .collect();
    for expect in [
        "copilot",
        "opencode",
        "antigravity",
        "dsh",
        "kilo",
        "mimo-code",
        "doubao-work",
    ] {
        assert!(
            detected.contains(&expect),
            "{expect} 应被检出,实际 {detected:?}"
        );
    }
}

#[test]
fn dsh_torn_final_frame_terminates() {
    // 半写的末帧:写端每次 append 一帧,扫描与 dsh 天然并发,必然读到。
    // zstd decoder 对断尾**反复**返回 UnexpectedEof 而非 EOF——解析器不就地
    // 收尾就是死循环:扫描线程打满 CPU、ScanFinale 永不 Drop、刷新弹窗按
    // 不变量 6 永久锁死。独立 tempdir,不进 list 以免扰动 dsh_parse_contract
    let env = setup();
    let full = fs::read(&env.dsh_log).expect("read dsh zstd log");
    let dir = tempfile::tempdir().expect("tempdir");
    let torn = dir.path().join("session.jsonl.zstd");
    fs::write(&torn, &full[..full.len() - 12]).expect("write torn log");

    let adapter = DshAdapter::new();
    // header 在首帧、完整,所以断尾会话照常进列表(只是内容截止到断点)
    let r = adapter.file_ref(&torn).expect("torn file_ref");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tx.send(DshAdapter::new().parse_transcript(&r).is_ok()).ok();
    });
    let ok = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("断尾帧把解析器卡住了(死循环)");
    assert!(ok, "断尾应优雅收尾,不是把整个会话判失败");
}

#[test]
fn dsh_parse_contract() {
    let env = setup();
    let adapter = DshAdapter::new();
    // file_ref 是公开 API:只认会话日志(session[.vN].jsonl[.zstd]),native_id 取
    // header 的权威 id(目录名是转义过的 id);子代理会话照常收录(issue #63)
    let r = adapter.file_ref(&env.dsh_log).expect("dsh file_ref");
    assert_eq!(r.native_id, "dsh-e2e4-0001");
    let sub = adapter
        .file_ref(&env.dsh_sub_log)
        .expect("子代理会话也是会话");
    assert_eq!(sub.native_id, "dsh-sub-0002");

    // list 走 <project>/<session>/<日志> 两层布局
    let mut listed: Vec<String> = adapter
        .list_session_files()
        .expect("dsh list_session_files")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    listed.sort();
    assert_eq!(listed, vec!["dsh-e2e4-0001", "dsh-sub-0002"]);
    // 子代理首行的 parentSession 把它挂到派它的会话下
    assert_eq!(
        adapter.parent_links(),
        Some(vec![(
            "dsh:dsh-sub-0002".to_string(),
            "dsh:dsh-e2e4-0001".to_string()
        )])
    );

    // 压缩配置换挡会两后缀并存:陈旧的一份在 file_ref 就让位(裁决单点,
    // watcher 入口同样受保护,不会把旧文件当主文件解析)。在私有拷贝里摆
    let copy = tempfile::tempdir().unwrap();
    let main = copy.path().join(env.dsh_log.file_name().unwrap());
    fs::copy(&env.dsh_log, &main).unwrap();
    let stale = main.with_file_name("session.jsonl");
    fs::write(&stale, "{\"type\":\"session\",\"version\":0,\"id\":\"dsh-e2e4-0001\",\"createdAt\":1786000000000,\"cwd\":\"/Users/tester/Github/wakefx\",\"delegationDepth\":0}\n")
        .expect("write stale sibling");
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::OpenOptions::new()
        .write(true)
        .open(&stale)
        .and_then(|f| f.set_modified(hour_ago))
        .expect("age stale sibling");
    assert!(adapter.file_ref(&stale).is_none(), "陈旧 sibling 应让位");
    assert!(adapter.file_ref(&main).is_some(), "较新主文件不受影响");

    let s = adapter.parse_session(&r).expect("dsh parse_session");
    let t = adapter.parse_transcript(&r).expect("dsh parse_transcript");

    assert_eq!(s.meta.title, "QR scan dependency fix"); // session/title 事件 last-wins
    assert_eq!(s.meta.key, "dsh:dsh-e2e4-0001");
    assert!(!s.meta.spawned);
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx"); // header cwd,不反推目录名
    assert_eq!(s.meta.model.as_deref(), Some("deepseek-chat-v4")); // assistant source.model
                                                                   // usage 是"one model call"的账,按调用累加(1480 + 1560 + 空载体 400)。
                                                                   // surfaceOp={op:replace} 那条是 compaction 的缩短版:整条跳过,它挂的
                                                                   // 99999 不计——它不是新的模型调用,原始节点也不该被它遮蔽
    assert_eq!(s.meta.tokens_used, Some(3440));
    assert_usage(
        &s,
        &[
            "2026-08-07T10:53:23Z deepseek-chat-v4 in=1200 out=80 r=200",
            "2026-08-07T10:53:25Z deepseek-chat-v4 in=1500 out=60",
            "2026-08-07T10:53:26.700Z deepseek-chat-v4 in=300 out=100",
        ],
    );
    assert_eq!(s.meta.created_at, 1786100000000); // header createdAt(epoch ms)
    assert_eq!(s.meta.updated_at, 1786100007000); // 最后事件 time
    assert_eq!(s.meta.message_count, 2); // 注入上下文归 Meta 不计;replace/空载体都不产生气泡
    assert_eq!(s.unknown_line_count, 1); // mystery-row;*-chunks 打包行与 turn/step 边界不计

    // 连续 assistant step(中间只隔 tool/result)合并一条;source.kind 非 "user"
    // 的注入上下文(plugin / agent-instructions,后者不带 system-reminder 壳)归 Meta
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Meta),
        ]
    );
    let a = &t.mainline[1];
    assert!(a.text.starts_with("我先查一下扫码组件"));
    assert!(a.text.contains("依赖数组漏了 device"));
    // reasoning 块分离进 thinking,不混入正文
    assert!(a
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("依赖数组遗漏"));
    assert!(!a.text.contains("crash on unmount"));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "read_file");
    // tool/result 事件按 toolCallId 回填输出
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("useEffect"));
    assert!(!a.tool_calls[0].is_error);
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );
}

/// fork 后端派出的子代理(issue #63):开头原样复制了父会话到截点为止的事件——折成一条,
/// 标题取派活时的任务名,模型与 token 只算子代理自己的调用,父会话的不重复计
#[test]
fn dsh_subagent_keeps_only_its_own_turns() {
    let env = setup();
    let adapter = DshAdapter::new();
    let r = adapter
        .file_ref(&env.dsh_sub_log)
        .expect("dsh subagent file_ref");
    let s = adapter
        .parse_session(&r)
        .expect("dsh subagent parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("dsh subagent parse_transcript");
    assert_eq!(s.meta.key, "dsh:dsh-sub-0002");
    assert!(s.meta.spawned, "委派出去的子代理会话");
    assert_eq!(s.meta.title, "Audit the scanner effects"); // 复制来的 session/title 不算
    assert_eq!(s.meta.model.as_deref(), Some("deepseek-v4-flash"));
    assert_eq!(s.meta.tokens_used, Some(1820)); // 复制来的 1480 是父会话的
    assert_eq!(s.meta.created_at, 1786100005000);
    assert_usage(
        &s,
        &["2026-08-07T10:53:26Z deepseek-v4-flash in=1700 out=120"],
    );
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.unknown_line_count, 0);
    assert_eq!(
        texts(&t.mainline),
        vec![
            (
                Role::System,
                MessageKind::Meta,
                "── 2 messages inherited from the parent session ──"
            ),
            (
                Role::User,
                MessageKind::Text,
                "Check every effect in the scanner page and report which ones never clean up."
            ),
            (
                Role::Assistant,
                MessageKind::Text,
                "Two effects never unsubscribe: the camera stream and the resize listener."
            ),
        ]
    );
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
}

/// dsh 后台续跑的子代理:派它的调用只回一句 `started subagent <子会话 id>`,详情页按它跳到
/// 子会话;前台跑的结果只有最终文字,挂不上
#[test]
fn dsh_background_subagent_calls_open_the_child_session() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sessions").join("--w--").join("dsh-par-1");
    fs::create_dir_all(&dir).unwrap();
    let call = |seq: u32, id: &str| {
        format!(
            r#"{{"type":"assistant/message","seq":{seq},"time":1788000002000,"data":{{"turn":1,"step":1,"message":{{"id":"m-{id}","role":"assistant","content":[{{"type":"tool-call","id":"{id}","name":"subagent","arguments":"{{}}"}}],"source":{{"kind":"model","provider":"deepseek","model":"deepseek-v4-pro"}}}},"stream":[]}},"surfaceOp":"append"}}"#
        )
    };
    let result = |seq: u32, id: &str, text: &str| {
        format!(
            r#"{{"type":"tool/result","seq":{seq},"time":1788000002100,"data":{{"turn":1,"step":1,"message":{{"id":"r-{id}","role":"tool","source":{{"kind":"tool","callId":"{id}"}},"toolCallId":"{id}","content":[{{"type":"text","text":"{text}"}}]}}}},"surfaceOp":"append"}}"#
        )
    };
    let lines = [
        r#"{"type":"session","version":4,"id":"dsh-par-1","createdAt":1788000000000,"cwd":"/w","isSeeded":false,"delegationDepth":0}"#.to_string(),
        r#"{"type":"user/message","seq":1,"time":1788000001000,"data":{"id":"m-u1","role":"user","content":[{"type":"text","text":"Audit the scanner"}],"source":{"kind":"user"}},"surfaceOp":"append"}"#.to_string(),
        call(2, "call-bg"),
        result(3, "call-bg", "started subagent dsh-child-1"),
        call(4, "call-fg"),
        result(5, "call-fg", "Two effects never clean up."),
    ];
    fs::write(dir.join("session.v4.jsonl"), lines.join("\n") + "\n").unwrap();
    let adapter = DshAdapter::new().with_custom_root(tmp.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    assert_eq!(refs.len(), 1);
    let calls: Vec<(String, Option<String>)> = adapter
        .parse_transcript(&refs[0])
        .unwrap()
        .mainline
        .iter()
        .flat_map(|m| &m.tool_calls)
        .map(|c| (c.id.clone(), c.child_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("call-bg".to_string(), Some("dsh-child-1".to_string())),
            ("call-fg".to_string(), None),
        ]
    );
}

#[test]
fn dsh_reads_the_newest_format_generation() {
    // dsh 迁移只新增下一代文件、不删旧代(issue #45:0.1.6 起写 session.v3.jsonl.zstd,
    // master 在写 v4):会话目录里读编号最大的那一代,旧代哪怕 mtime 更新也让位;迁移
    // 临时文件与锁文件不是日志。独立 tempdir,不扰动共享的假 HOME
    let root = tempfile::tempdir().expect("tempdir");
    let project = root.path().join("--Users-tester-Github-wakefx--");
    let header = |version: u32, id: &str| {
        format!(
            r#"{{"type":"session","version":{version},"id":"{id}","createdAt":1788000000000,"cwd":"/Users/tester/Github/wakefx","isSeeded":false,"delegationDepth":0}}"#
        ) + "\n"
    };

    // v4 会话,旁边留着迁移前的 v0 旧代(只有 header 就够:它只在新代消失时接替),
    // 旧代的 mtime 反而更新——按代裁决,不按时间
    let v4_dir = project.join("dsh-v4-0003");
    fs::create_dir_all(&v4_dir).expect("mkdir v4 session dir");
    let v4_log = v4_dir.join("session.v4.jsonl.zstd");
    let v4_plain = fs::read_to_string(fixture("dsh/session.v4.jsonl")).expect("read v4 fixture");
    fs::write(&v4_log, common::dsh_zstd(&v4_plain)).expect("write v4 log");
    let v0_log = v4_dir.join("session.jsonl.zstd");
    fs::write(&v0_log, common::dsh_zstd(&header(0, "dsh-v4-0003"))).expect("write v0 log");
    touch_forward(&v0_log, 3600);
    let migration_tmp = v4_dir.join("session.migration.k3j9.jsonl.zstd.tmp");
    fs::copy(&v4_log, &migration_tmp).expect("write migration temp");
    let lock = v4_dir.join("session.lock");
    fs::write(&lock, "4242").expect("write lock");

    // v3 会话:明文后缀(compression: none);这里只看选代,header 就够
    let v3_dir = project.join("dsh-v3-0004");
    fs::create_dir_all(&v3_dir).expect("mkdir v3 session dir");
    let v3_log = v3_dir.join("session.v3.jsonl");
    fs::write(&v3_log, header(3, "dsh-v3-0004")).expect("write v3 log");

    let adapter = DshAdapter::new().with_custom_root(root.path().to_path_buf());
    let mut listed: Vec<(String, PathBuf)> = adapter
        .list_session_files()
        .expect("dsh list_session_files")
        .into_iter()
        .map(|r| (r.native_id, PathBuf::from(r.file_path)))
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        vec![
            ("dsh-v3-0004".to_string(), v3_log.clone()),
            ("dsh-v4-0003".to_string(), v4_log.clone()),
        ]
    );
    // watcher 入口同一把尺子:旧代、迁移临时文件、锁文件都不是会话的主文件
    for other in [&v0_log, &migration_tmp, &lock] {
        assert!(adapter.file_ref(other).is_none(), "{other:?}");
    }

    let r = adapter
        .file_ref(&v4_log)
        .expect("v4 log is the session's log");
    assert_seq_contract(adapter.as_ref(), &r);
    let s = adapter.parse_session(&r).expect("v4 parse_session");
    let t = adapter.parse_transcript(&r).expect("v4 parse_transcript");
    assert_eq!(s.meta.key, "dsh:dsh-v4-0003");
    assert_eq!(s.meta.title, "README 安装命令改 npx");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("deepseek-v4-pro"));
    // 按调用累加 input + output + cacheRead:(2000+120+800) + (2300+80) + (2400+60)
    assert_eq!(s.meta.tokens_used, Some(7760));
    assert_eq!(s.meta.created_at, 1788000000000);
    assert_eq!(s.meta.updated_at, 1788000004900);
    assert_eq!(s.meta.message_count, 2);
    // 只有 hologram/beam:v2–v4 新增的词汇(assistant/attempt、tool/ptc-dispatch、
    // subagent/catalog、workspace/changes…)与 ignorable 行都不算
    assert_eq!(s.unknown_line_count, 1);
    // 系统提示归 Meta;只有工具增删的 developer/message 没有文字、不出消息;
    // 三个 step 的助手话合并成一条
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::User, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 3]
    );
    let a = &t.mainline[3];
    assert!(a.text.starts_with("我先看一下 README"));
    assert!(a.text.contains("npx @deepseek-ai/dsh web"));
    assert!(a
        .thinking
        .as_deref()
        .unwrap_or_default()
        .contains("找到安装段落"));
    // v4 的结果直接挂在 tool 角色消息上;surfaceOp replace 的裁剪版不盖原文
    assert_eq!(
        a.tool_calls
            .iter()
            .map(|tc| (
                tc.name.as_str(),
                tc.output.as_deref().unwrap_or_default(),
                tc.is_error
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "read_file",
                "## Install\nnpm install -g @deepseek-ai/dsh",
                false
            ),
            (
                "edit_file",
                "permission denied: README.md is read-only",
                true
            ),
        ]
    );

    // 比已知最新一代还新的格式:照样接替、按形状读,但记一笔 unknown——Clean up 靠它
    // 把可能读不全的会话留着
    let v5_log = v3_dir.join("session.v5.jsonl");
    fs::write(&v5_log, header(5, "dsh-v3-0004")).expect("write v5 log");
    assert!(adapter.file_ref(&v3_log).is_none());
    let r5 = adapter.file_ref(&v5_log).expect("v5 takes over");
    assert_eq!(
        adapter
            .parse_session(&r5)
            .expect("v5 parse_session")
            .unknown_line_count,
        1
    );

    // 最新一代没了(手动删了、或同步只拉到一部分),留下的旧代接替
    fs::remove_file(&v4_log).expect("remove v4 log");
    assert_eq!(
        adapter.file_ref(&v0_log).map(|r| r.native_id),
        Some("dsh-v4-0003".to_string())
    );
}

#[test]
fn seq_contract_holds_for_all_agents() {
    let env = setup();
    let mut checks: Vec<(Box<dyn AgentAdapter>, SessionFileRef)> = vec![
        (Box::new(ClaudeAdapter::new()), claude_ref()),
        (Box::new(CodexAdapter::new()), codex_ref()),
        (Box::new(QoderAdapter::new()), qoder_ref()),
        (
            Box::new(CopilotAdapter::new()),
            db_ref(AgentId::Copilot, &env.copilot_db, "cop-0001"),
        ),
        (Box::new(CursorAdapter::new()), cursor_ref()),
        (
            Box::new(OpencodeAdapter::new()),
            db_ref(AgentId::Opencode, &env.opencode_db, "oc-0001"),
        ),
        (Box::new(KiroAdapter::new()), kiro_ref()),
        (Box::new(GeminiAdapter::new()), gemini_ref()),
        (Box::new(PiAdapter::new()), pi_ref(AgentId::Pi)),
        (Box::new(PiAdapter::omp()), pi_ref(AgentId::Omp)),
        (Box::new(GrokAdapter::new()), grok_ref()),
        (Box::new(KimiAdapter::new()), kimi_ref()),
        (
            Box::new(AntigravityAdapter::new()),
            db_ref(AgentId::Antigravity, &env.antigravity_db, "ag-0001"),
        ),
        (
            Box::new(DshAdapter::new()),
            fs_ref(AgentId::Dsh, &env.dsh_log, "dsh-e2e4-0001"),
        ),
        (
            Box::new(DshAdapter::new()),
            fs_ref(AgentId::Dsh, &env.dsh_sub_log, "dsh-sub-0002"),
        ),
        (
            Box::new(HermesAdapter::new()),
            db_ref(AgentId::Hermes, &env.hermes_db, "hs-0001"),
        ),
        (
            Box::new(OpenclawAdapter::new()),
            db_ref(AgentId::Openclaw, &env.openclaw_db, "claw-0001"),
        ),
        (Box::new(OpenclawAdapter::new()), openclaw_legacy_ref(env)),
        (
            Box::new(CodebuddyAdapter::new()),
            codebuddy_ref(AgentId::Codebuddy),
        ),
        (
            Box::new(CodebuddyAdapter::workbuddy()),
            codebuddy_ref(AgentId::Workbuddy),
        ),
        (
            Box::new(ZcodeAdapter::new()),
            db_ref(AgentId::Zcode, &env.zcode_db, "zc-0001"),
        ),
        (
            CraftAdapter::new().with_custom_root(fixture("craft-agents")),
            craft_ref("260801-brave-otter"),
        ),
        (
            CraftAdapter::new().with_custom_root(fixture("craft-agents")),
            craft_ref("260803-bold-pine"),
        ),
        (
            Box::new(DevinAdapter::new()),
            db_ref(AgentId::Devin, &env.devin_db, "dv-0001"),
        ),
        (
            Box::new(DevinAdapter::new()),
            db_ref(AgentId::Devin, &env.devin_db, "dv-0002"),
        ),
        (
            Box::new(OpencodeAdapter::kilo()),
            db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0001"),
        ),
        (
            Box::new(OpencodeAdapter::kilo()),
            db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0002"),
        ),
        (
            Box::new(OpencodeAdapter::kilo()),
            db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0005"),
        ),
        (
            Box::new(KiloLegacyAdapter::new()),
            kilo_task_ref(&env.kilo_tasks, KILO_T1),
        ),
        (
            Box::new(KiloLegacyAdapter::new()),
            kilo_task_ref(&env.kilo_tasks, KILO_T2),
        ),
        (
            Box::new(KiloLegacyAdapter::new()),
            kilo_task_ref(&env.kilo_tasks, KILO_T3),
        ),
        (Box::new(GrokBotAdapter::new()), grok_bot_ref(GB_ADA, false)),
        (
            Box::new(GrokBotAdapter::new()),
            grok_bot_ref(GB_SCOUT, true),
        ),
    ];
    // MiMo Code:主线、道子会话、peer 子会话、旁问宿主、导入后接着聊、fork——各从不同的道读、
    // 各有折叠
    for id in [
        "ses_mimo_0001",
        "ses_mimo_0001/explore-1",
        "ses_mimo_0002",
        "ses_mimo_0004",
        "ses_mimo_0006",
        "ses_mimo_0008",
    ] {
        checks.push((
            Box::new(MimoAdapter::new()),
            db_ref(AgentId::MimoCode, &env.mimo_db, id),
        ));
    }
    // Alma:主线(切换过的版本、贴图)、分支(复制来的那段折叠)、自己工作区的会话
    for id in ["alma-main", "alma-branch", "alma-session"] {
        checks.push((
            Box::new(AlmaAdapter::new()),
            db_ref(AgentId::Alma, &env.alma_db, id),
        ));
    }
    // 豆包工作:列出来的每一条(主代理、组织者、助手、只有一个 agent 的、另一个 profile 的)
    let doubao = DoubaoAdapter::new();
    for r in doubao.list_session_files().unwrap() {
        checks.push((Box::new(DoubaoAdapter::new()), r));
    }
    // Droid:主会话(上下文、垫着的提醒、并起来的同一次调用)、子代理、旁问(复制来的那段折叠)、
    // 老格式
    for r in droid().list_session_files().unwrap() {
        checks.push((droid(), r));
    }
    // Kiro v3:主会话(并起来的回复、子代理调用、摘要)与子代理(补上派活那句话)
    for r in kiro_v3().list_session_files().unwrap() {
        checks.push((kiro_v3(), r));
    }
    for (adapter, r) in &checks {
        assert_seq_contract(adapter.as_ref(), r);
    }
}

fn craft_session_dir(session: &str) -> PathBuf {
    fixture("craft-agents/workspaces/wakefx-ws/sessions").join(session)
}

fn craft_ref(session: &str) -> SessionFileRef {
    fs_ref(
        AgentId::CraftAgents,
        &craft_session_dir(session).join("session.jsonl"),
        &format!("ws_f1x7e5a0/{session}"),
    )
}

#[test]
fn craft_agents_parse_contract() {
    setup();
    let adapter = CraftAdapter::new().with_custom_root(fixture("craft-agents"));
    // 选中 `.craft-agent` 本身、工作区集合、单个工作区,枚举出同一批会话。隐藏的 mini
    // 编辑会话(260804)不进列表;原子写的 .tmp、Pi 引擎的 .pi-sessions/ 都不是会话
    let listed = adapter.list_session_files().expect("craft list");
    let ids: Vec<String> = listed.iter().map(|r| r.native_id.clone()).collect();
    assert_eq!(
        ids,
        [
            "ws_f1x7e5a0/260801-brave-otter",
            "ws_f1x7e5a0/260802-quiet-lake",
            "ws_f1x7e5a0/260803-bold-pine",
            "ws_f1x7e5a0/260805-calm-reed",
        ]
    );
    for root in [
        fixture("craft-agents/workspaces"),
        fixture("craft-agents/workspaces/wakefx-ws"),
    ] {
        let again: Vec<String> = CraftAdapter::new()
            .with_custom_root(root)
            .list_session_files()
            .unwrap()
            .into_iter()
            .map(|r| r.native_id)
            .collect();
        assert_eq!(again, ids);
    }
    let otter = craft_session_dir("260801-brave-otter");
    assert!(adapter.file_ref(&otter.join("session.jsonl.tmp")).is_none());
    assert!(adapter
        .file_ref(&craft_session_dir("260802-quiet-lake").join(
            ".pi-sessions/2026-08-09T09-00-00-000Z_01a0d3b2-0000-7000-8000-000000000002.jsonl"
        ))
        .is_none());
    assert!(
        adapter
            .file_ref(&craft_session_dir("260804-tiny-fern").join("session.jsonl"))
            .is_none(),
        "隐藏的 mini 会话不进列表"
    );

    // Claude 后端的主会话:标题是 craft 的 name,项目是用户设的工作目录,活动时间取
    // lastMessageAt(lastUsedAt 连"点开看一眼"都会刷新)
    let r = craft_ref("260801-brave-otter");
    let s = adapter.parse_session(&r).expect("craft parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("craft parse_transcript");
    assert_eq!(s.meta.key, "craft-agents:ws_f1x7e5a0/260801-brave-otter");
    assert_eq!(s.meta.title, "Fix QR scanner crash");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(s.meta.tokens_used, Some(1500));
    // 只有会话级的合计:一笔,时间与模型入库时跟会话走
    assert_usage(&s, &["- - in=1200 out=300"]);
    assert_eq!(s.meta.created_at, 1786200000000);
    assert_eq!(s.meta.updated_at, 1786200060000);
    assert_eq!(s.meta.message_count, 3);
    assert_eq!(s.unknown_line_count, 1, "词汇表外的行计数(漂移金丝雀)");
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta), // 压缩完成
            (Role::User, MessageKind::Meta),   // 只给模型看的推动消息
        ]
    );
    assert!(t.mainline[0].text.contains("crashes on unmount"));
    assert!(t.mainline[0].text.contains("[Attached file: crash.png]"));
    // 工具挂在发起它的那段助手话上;子代理(Task)内部的工具与话不进主线
    let tools = &t.mainline[1].tool_calls;
    assert_eq!(
        tools.iter().map(|tc| tc.name.as_str()).collect::<Vec<_>>(),
        ["Read", "Bash"]
    );
    assert!(tools[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("useEffect"));
    assert!(!tools[0].is_error);
    assert!(tools[1].is_error);
    let bash_input = tools[1].input.as_deref().unwrap_or_default();
    assert!(!bash_input.contains("{{SESSION_PATH}}"), "{bash_input}");
    assert!(bash_input.contains("260801-brave-otter/plans/notes.md"));
    assert!(!t.mainline.iter().any(|m| m.text.contains("Subagent notes")));

    // Pi 后端(连 ChatGPT 的那种):模型剥掉 pi/ 前缀;没设工作目录就归到工作区本身——
    // 取首行记的工作区路径(~ 形态按家目录展开),不是文件此刻所在的位置;归档与
    // "自动化建的"如实带上
    let lake = adapter.parse_session(&listed[1]).unwrap().meta;
    assert_eq!(lake.model.as_deref(), Some("gpt-6-astra"));
    assert_eq!(
        lake.tokens_used,
        Some(1000),
        "totalTokens 为 0 时退回 input + output"
    );
    assert!(lake.archived);
    assert_eq!(lake.source.as_deref(), Some("automation"));
    assert_eq!(
        lake.project_path,
        wake_core::adapters::expand_tilde("~/.craft-agent/workspaces/wakefx-ws")
    );
    assert_eq!(lake.project_name, "wakefx-ws");

    // 分支:从父会话复制来的那段折成一条标记;标题取分支自己的第一句,不拿父会话的
    // 预览顶替;紧跟分叉点的工具起一条新的承载,不挂到被折掉的父会话消息上
    let pine = adapter.parse_transcript(&listed[2]).unwrap();
    assert_eq!(
        roles_kinds(&pine.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(pine.mainline[0].text.contains("2 messages inherited"));
    assert_eq!(pine.mainline[1].tool_calls.len(), 1);
    assert_eq!(pine.meta.title, "Try the camera module instead");

    // 子任务:计划(SubmitPlan 交上来的 Markdown)是助手正文,授权请求与报错是系统事件
    let reed = adapter.parse_transcript(&listed[3]).unwrap();
    assert_eq!(
        roles_kinds(&reed.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::System, MessageKind::Meta),
        ]
    );
    assert!(reed.mainline[1].text.contains("Regression test plan"));
    // lastMessageAt 只跟到用户那句;之后的计划 / 报错也是活动
    assert_eq!(reed.meta.updated_at, 1786700004000);

    // 子任务与分支挂回原会话
    assert!(adapter.manages_parent_links());
    let mut links = adapter.parent_links().unwrap();
    links.sort();
    let otter_key = "craft-agents:ws_f1x7e5a0/260801-brave-otter".to_string();
    assert_eq!(
        links,
        vec![
            (
                "craft-agents:ws_f1x7e5a0/260803-bold-pine".to_string(),
                otter_key.clone()
            ),
            (
                "craft-agents:ws_f1x7e5a0/260805-calm-reed".to_string(),
                otter_key
            ),
        ]
    );

    // 认领 Claude 引擎的转录:首行的 sdkSessionId、锚点边车里更早的那份、隐藏会话的;
    // Pi 后端的 sdkSessionId 是 Pi 自己的 id,不认
    assert!(adapter.manages_claims());
    let claims = adapter.claimed_sessions().unwrap();
    assert!(claims
        .iter()
        .all(|(agent, _)| *agent == AgentId::ClaudeCode));
    assert_eq!(
        claims.iter().map(|(_, id)| id.as_str()).collect::<Vec<_>>(),
        [
            "c1a0de00-aaaa-4bbb-8ccc-000000000001",
            "c1a0de00-aaaa-4bbb-8ccc-000000000003",
            "c1a0de00-aaaa-4bbb-8ccc-000000000004",
            "c1a0de00-aaaa-4bbb-8ccc-000000000005",
            "c1a0de00-aaaa-4bbb-8ccc-00000000000a",
        ],
        "排好序、去过重(锚点边车里又出现了一次首行那份)"
    );
    // 快照事件:任何会话的首行(含隐藏会话)与回合锚点边车,别的文件不算
    assert!(adapter.is_snapshot_event(&craft_session_dir("260804-tiny-fern").join("session.jsonl")));
    assert!(adapter.is_snapshot_event(&otter.join("meta/claude-turn-anchors.json")));
    assert!(!adapter.is_snapshot_event(&otter.join("attachments/crash.png")));
}

/// 合成一条 craft 会话:首行 + 一句用户消息
fn write_craft_session(workspace: &Path, session: &str, header: serde_json::Value) {
    let dir = workspace.join("sessions").join(session);
    fs::create_dir_all(&dir).unwrap();
    let mut header = header;
    header["id"] = serde_json::json!(session);
    let line = serde_json::json!({
        "id": "m1", "type": "user", "content": "hello", "timestamp": 1786200000000i64
    });
    fs::write(dir.join("session.jsonl"), format!("{header}\n{line}\n")).unwrap();
}

/// Tasks Conductor 跑出来的子节点(首行带 taskRunId / taskNodeId)是 agent 派出去的,Insights
/// 不算。只带 parentSessionId 的子任务分不出是看板上手建的(提示词是用户写的标题)还是 agent
/// 用 spawn_session 派的——两条路落盘一模一样——照用户的算
#[test]
fn craft_conductor_nodes_are_spawned() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("notes");
    write_craft_session(&ws, "260901-task", serde_json::json!({"taskSlug": "ship"}));
    write_craft_session(
        &ws,
        "260902-node",
        serde_json::json!({
            "parentSessionId": "260901-task", "taskSlug": "ship",
            "taskRunId": "run_1", "taskNodeId": "build"
        }),
    );
    write_craft_session(
        &ws,
        "260903-subtask",
        serde_json::json!({"parentSessionId": "260901-task"}),
    );
    let adapter = CraftAdapter::new().with_custom_root(ws);
    assert_eq!(spawned_ids(adapter.as_ref()), ["notes/260902-node"]);
}

#[test]
fn craft_keys_are_namespaced_by_the_workspace_id() {
    // 会话 id 只在工作区内唯一:两个同名文件夹的工作区同一天各生成一条同名会话,key 不能撞
    // (撞了会被 scanner 当成副本吞掉一条);命名空间取工作区 config.json 的 id,没有
    // config.json 或 id 缺席才退回目录名
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a/notes");
    let b = tmp.path().join("b/notes");
    let bare = tmp.path().join("c/bare");
    let idless = tmp.path().join("d/idless");
    for ws in [&a, &b, &bare, &idless] {
        write_craft_session(ws, "260901-same-name", serde_json::json!({}));
    }
    fs::write(
        a.join("config.json"),
        r#"{"id":"ws_aaaa1111","slug":"notes"}"#,
    )
    .unwrap();
    fs::write(
        b.join("config.json"),
        r#"{"id":"ws_bbbb2222","slug":"notes"}"#,
    )
    .unwrap();
    fs::write(idless.join("config.json"), r#"{"slug":"idless"}"#).unwrap();
    let native_of = |ws: &Path| -> Vec<String> {
        CraftAdapter::new()
            .with_custom_root(ws.to_path_buf())
            .list_session_files()
            .unwrap()
            .into_iter()
            .map(|r| r.native_id)
            .collect()
    };
    assert_eq!(native_of(&a), ["ws_aaaa1111/260901-same-name"]);
    assert_eq!(native_of(&b), ["ws_bbbb2222/260901-same-name"]);
    assert_eq!(native_of(&bare), ["bare/260901-same-name"]);
    assert_eq!(native_of(&idless), ["idless/260901-same-name"]);

    // 父子关系两端都在同一个命名空间里拼
    write_craft_session(
        &a,
        "260902-child",
        serde_json::json!({"parentSessionId": "260901-same-name"}),
    );
    let adapter = CraftAdapter::new().with_custom_root(a.clone());
    assert_eq!(
        adapter.parent_links().unwrap(),
        [(
            "craft-agents:ws_aaaa1111/260902-child".to_string(),
            "craft-agents:ws_aaaa1111/260901-same-name".to_string()
        )]
    );
    // config.json 写坏了:沿用上次读到的 id,不退回目录名换 key
    fs::write(a.join("config.json"), "{ not json").unwrap();
    assert_eq!(
        adapter.list_session_files().unwrap()[0].native_id,
        "ws_aaaa1111/260901-same-name"
    );
    // 没读到过就不知道:这一刻不列,别拿目录名顶
    assert!(CraftAdapter::new()
        .with_custom_root(a)
        .list_session_files()
        .unwrap()
        .is_empty());
}

#[test]
fn craft_snapshots_tell_unreadable_from_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let claude = |n: u8| format!("c1a0de00-0000-4000-8000-0000000000{n:02}");
    write_craft_session(
        &ws,
        "260901-one",
        serde_json::json!({"sdkSessionId": claude(1)}),
    );
    write_craft_session(
        &ws,
        "260902-two",
        serde_json::json!({"sdkSessionId": claude(2)}),
    );
    let ids = |adapter: &dyn AgentAdapter| -> Option<Vec<String>> {
        Some(
            adapter
                .claimed_sessions()?
                .into_iter()
                .map(|(_, id)| id)
                .collect(),
        )
    };
    let adapter = CraftAdapter::new().with_custom_root(ws.clone());
    assert_eq!(ids(adapter.as_ref()).unwrap(), [claude(1), claude(2)]);

    // 首行写坏了(不是 JSON):craft 自己也列不出,当它没有——快照照样完整
    let two = ws.join("sessions/260902-two/session.jsonl");
    fs::write(&two, "{ torn\n").unwrap();
    assert_eq!(ids(adapter.as_ref()).unwrap(), [claude(1)]);
    // 原子写的空档(正本已删、.tmp 还没改名过来):沿用上次读到的,认领不撤
    let one = ws.join("sessions/260901-one/session.jsonl");
    let parked = one.with_extension("jsonl.tmp");
    fs::rename(&one, &parked).unwrap();
    assert_eq!(ids(adapter.as_ref()).unwrap(), [claude(1)]);
    fs::rename(&parked, &one).unwrap();

    // 读不出来(权限)又没读到过:整份快照交回 None,scanner 保留库里的认领与父子关系;
    // 读到过的沿用上次那份
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&one, fs::Permissions::from_mode(0o000)).unwrap();
        // root 跑测试时权限拦不住,这一段没有意义
        if fs::File::open(&one).is_err() {
            assert_eq!(ids(adapter.as_ref()).unwrap(), [claude(1)]);
            let fresh = CraftAdapter::new().with_custom_root(ws.clone());
            assert!(fresh.claimed_sessions().is_none());
            assert!(fresh.parent_links().is_none());
            assert!(
                fresh.list_session_files().unwrap().is_empty(),
                "没读到过首行的会话不列:分不清它是不是隐藏会话"
            );
        }
        fs::set_permissions(&one, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn craft_custom_root_lifts_a_chosen_sessions_dir_to_its_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("Notes");
    fs::create_dir_all(workspace.join("sessions")).unwrap();
    let normalize =
        |dir: PathBuf| wake_core::adapters::normalize_custom_root(AgentId::CraftAgents, dir);
    assert_eq!(normalize(workspace.join("sessions")), workspace);
    assert_eq!(normalize(workspace.clone()), workspace);
    // 一个恰好叫 sessions 的工作区(底下还有自己的 sessions/)不上提
    let odd = tmp.path().join("sessions");
    fs::create_dir_all(odd.join("sessions")).unwrap();
    assert_eq!(normalize(odd.clone()), odd);
}

/// 旧版转录取假 HOME 里 stage_sidecars 拷入的那份(file_ref 只认自己根下的路径)
fn openclaw_legacy_ref(env: &TestEnv) -> SessionFileRef {
    let sessions = env
        .openclaw_db
        .parent()
        .and_then(Path::parent)
        .expect("openclaw agent dir")
        .join("sessions");
    fs_ref(
        AgentId::Openclaw,
        &sessions.join("cccccccc-aaaa-bbbb-cccc-000000000017.jsonl"),
        "cccccccc-aaaa-bbbb-cccc-000000000017",
    )
}

/// ZCode:cli/db/db.sqlite 是 OpenCode 形状的转录源,v2/tasks-index.sqlite 只借
/// deleted / migration_source 两个过滤位;任务列表里的类型顶层列出,辅助对话 / 子代理 /
/// 工作流子会话挂到父会话下;semantics.origin 白名单归 Meta、缺席放行;title_source=default
/// 是占位;model 逐消息、token 按调用累加;分叉与辅助对话复制来的历史不算它们自己的
#[test]
fn zcode_parse_contract() {
    let env = setup();
    let adapter = ZcodeAdapter::new();
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("zcode list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    // zc-0003 桌面端软删、zc-0004 是向导从 Claude Code 导入的,zc-0010 挂在被删的
    // zc-0003 下、跟着藏,zc-0013 的类型没见过;zc-0008 是 fork——带 parent_id 但在
    // 任务列表里,顶层列出
    assert_eq!(
        ids,
        vec![
            "zc-0001", "zc-0002", "zc-0005", "zc-0006", "zc-0007", "zc-0008", "zc-0009", "zc-0011",
            "zc-0012"
        ]
    );
    // 子代理、辅助对话、工作流子会话挂到父会话下;fork 不挂。藏起来的 zc-0010 照报,
    // 库里没有那一行,写不进去
    assert_eq!(
        sorted_links(&adapter),
        vec![
            edge("zcode:zc-0005", "zcode:zc-0001"),
            edge("zcode:zc-0009", "zcode:zc-0001"),
            edge("zcode:zc-0010", "zcode:zc-0003"),
            edge("zcode:zc-0012", "zcode:zc-0011"),
        ]
    );

    let r = db_ref(AgentId::Zcode, &env.zcode_db, "zc-0001");
    let s = adapter.parse_session(&r).expect("zcode parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("zcode parse_transcript");
    assert_eq!(s.meta.key, "zcode:zc-0001");
    assert_eq!(s.meta.title, "ZCode QR fix");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    // 中途换过模型,取最后用的;token 按调用累加(120 + 30)
    assert_eq!(s.meta.model.as_deref(), Some("GLM-5.3-Flash"));
    assert_eq!(s.meta.tokens_used, Some(150));
    // 同一会话换过模型:各次调用记各自的
    assert_usage(
        &s,
        &[
            "2026-09-10T00:26:45Z GLM-5.3 in=100 out=20",
            "2026-09-10T00:27:35Z GLM-5.3-Flash in=25 out=5",
        ],
    );
    assert_eq!(s.meta.created_at, 1789000000000);
    assert_eq!(s.meta.updated_at, 1789000060000);
    assert_eq!(s.meta.message_count, 4);
    assert!(!s.meta.archived);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            // compaction 摘要:user 角色、hidden、kind=compact_summary → 折成一条
            (Role::User, MessageKind::CompactSummary),
        ]
    );
    let a = &t.mainline[1];
    assert_eq!(a.text, "是依赖数组问题,我给出了修复补丁。");
    assert_eq!(a.thinking.as_deref(), Some("先读一下组件源码"));
    assert_eq!(a.model.as_deref(), Some("GLM-5.3"));
    assert_eq!(a.timestamp, Some(1789000005000));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "Bash");
    assert!(a.tool_calls[0].input_preview.contains("QrScanner"));
    assert_eq!(
        a.tool_calls[0].output.as_deref(),
        Some("src/QrScanner.tsx:12: useEffect(() => {")
    );
    assert!(!a.tool_calls[0].is_error);
    assert_eq!(t.mainline[3].model.as_deref(), Some("GLM-5.3-Flash"));
    // seq 契约:FTS 单元的 seq 等于详情页序号(Meta / CompactSummary 不进 FTS)
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        t.mainline
            .iter()
            .filter(|m| m.kind == MessageKind::Text)
            .map(|m| m.seq)
            .collect::<Vec<_>>()
    );

    // 占位标题退回首条真人消息;注入上下文归 Meta、不计数
    let r2 = db_ref(AgentId::Zcode, &env.zcode_db, "zc-0002");
    let s2 = adapter.parse_session(&r2).unwrap();
    let t2 = adapter.parse_transcript(&r2).unwrap();
    assert_eq!(s2.meta.title, "空标题会话取这句");
    assert_eq!(s2.meta.message_count, 2);
    assert_eq!(
        roles_kinds(&t2.mainline),
        vec![
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );

    // 老写端没有 semantics:按真人放行,不能整条会话归 Meta
    let r6 = db_ref(AgentId::Zcode, &env.zcode_db, "zc-0006");
    let s6 = adapter.parse_session(&r6).unwrap();
    assert_eq!(s6.meta.title, "老写端没有 semantics");
    assert_eq!(s6.meta.message_count, 2);

    let r7 = db_ref(AgentId::Zcode, &env.zcode_db, "zc-0007");
    assert!(adapter.parse_session(&r7).unwrap().meta.archived);

    // fork:从 zc-0001 复制来的两条连同 fork_notice 折成一条标记,时间线分隔条不算未知;
    // token 与模型只算分叉之后的,复制来的那句提问不进 FTS
    let r8 = db_ref(AgentId::Zcode, &env.zcode_db, "zc-0008");
    let s8 = adapter.parse_session(&r8).unwrap();
    let t8 = adapter.parse_transcript(&r8).unwrap();
    assert_eq!(s8.meta.title, "Fork of ZCode QR fix");
    assert_eq!(s8.meta.tokens_used, Some(7));
    // 只写了 tokens.total 的调用:分不出类别
    assert_usage(&s8, &["2026-09-10T00:40:05Z GLM-5.3-Flash rest=7"]);
    assert_eq!(s8.meta.model.as_deref(), Some("GLM-5.3-Flash"));
    assert_eq!(s8.meta.message_count, 2);
    assert_eq!(t8.unknown_line_count, 0);
    assert_eq!(
        roles_kinds(&t8.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(t8.mainline[0]
        .text
        .contains("2 messages inherited from the parent task"));
    assert!(s8.units.iter().all(|u| !u.text.contains("二维码")));
    assert_eq!(
        s8.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );

    // 辅助对话:复制来的同样折成一条——其中父任务的压缩摘要不折就会作为摘要露出来;
    // 固定标题退回首条提问,token 与模型只算边界之后的
    let r9 = db_ref(AgentId::Zcode, &env.zcode_db, "zc-0009");
    let s9 = adapter.parse_session(&r9).unwrap();
    let t9 = adapter.parse_transcript(&r9).unwrap();
    assert_eq!(
        roles_kinds(&t9.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(s9.meta.title, "这个 hook 为什么要清理");
    assert_eq!(s9.meta.tokens_used, Some(9));
    assert_eq!(s9.meta.model.as_deref(), Some("GLM-5.3-Flash"));
    assert_eq!(s9.meta.message_count, 2);
    assert!(s9.units.iter().all(|u| !u.text.contains("二维码")));

    // Insights 不算 agent 派出去的子会话:子代理与工作流的一步算;fork 与辅助对话里的话
    // 是用户自己打的,不算
    let spawned = |id: &str| {
        let r = db_ref(AgentId::Zcode, &env.zcode_db, id);
        adapter.parse_session(&r).unwrap().meta.spawned
    };
    assert!(spawned("zc-0005") && spawned("zc-0012"));
    assert!(!spawned("zc-0001") && !spawned("zc-0008") && !spawned("zc-0009"));
    assert!(!spawned("zc-0011"), "工作流的父任务是用户开的");
}

/// 老库缺列(title_source / task_type / sequence 是 ALTER 追加的;parent_id 在
/// 初始 schema 里,老库按它挂父会话)与没装桌面端(没有 tasks-index)都不能让整家消失
#[test]
fn zcode_degrades_on_old_schema_and_missing_task_index() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let db_dir = home.path().join(".zcode/cli/db");
    fs::create_dir_all(&db_dir).unwrap();
    let conn = rusqlite::Connection::open(db_dir.join("db.sqlite")).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, directory TEXT,
                              title TEXT, version TEXT, time_created INTEGER, time_updated INTEGER,
                              time_archived INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER,
                              time_updated INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
                           time_created INTEGER, time_updated INTEGER, data TEXT);
        INSERT INTO session VALUES ('old-1','p',NULL,'/work/old','old schema','0.15.2',1789000000000,1789000001000,NULL);
        INSERT INTO session VALUES ('old-2','p','old-1','/work/old','old child','0.15.2',1789000002000,1789000003000,NULL);
        INSERT INTO message VALUES ('m1','old-1',1789000000000,1789000000000,'{"role":"user","time":{"created":1789000000000}}');
        INSERT INTO part VALUES ('p1','m1','old-1',1789000000000,1789000000000,'{"type":"text","text":"老库也要能读"}');
        INSERT INTO message VALUES ('m2','old-2',1789000002000,1789000002000,'{"role":"user","time":{"created":1789000002000}}');
        INSERT INTO part VALUES ('p2','m2','old-2',1789000002000,1789000002000,'{"type":"text","text":"老库的子会话"}');
        "#,
    )
    .unwrap();
    drop(conn);

    let adapter = ZcodeAdapter::new().with_custom_root(home.path().join(".zcode"));
    let mut refs = adapter.list_session_files().unwrap();
    refs.sort_by(|a, b| a.native_id.cmp(&b.native_id));
    assert_eq!(refs.len(), 2, "老 schema 不得整家消失");
    // 没有 task_type 时按 parent_id 挂
    assert_eq!(
        sorted_links(adapter.as_ref()),
        vec![edge("zcode:old-2", "zcode:old-1")]
    );
    let s = adapter.parse_session(&refs[0]).unwrap();
    assert_eq!(s.meta.title, "old schema");
    assert_eq!(s.meta.project_path, "/work/old");
    assert_eq!(s.meta.message_count, 1);
    assert!(!s.meta.archived);
    assert!(!s.meta.spawned);
    // 分不出类型时挂着的都算派出去的
    assert!(adapter.parse_session(&refs[1]).unwrap().meta.spawned);
}

/// 库在却读不出(不是 SQLite、表结构对不上)时列表报错,父子关系给 None:scanner 冻结这一家
/// 这一轮,库里的会话与关系原样留着——当成没有会话会被当"磁盘已删"整批清掉(不变量 8①)。
/// 刚建好、还没有会话表的库是确定没有
#[test]
fn unreadable_session_databases_freeze_instead_of_emptying() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let not_sqlite = |path: &Path| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"not a sqlite database").unwrap();
    };

    let bad = |file: &str| {
        let path = tmp.path().join("bad").join(file);
        not_sqlite(&path);
        path
    };
    let fresh = |file: &str| {
        let path = tmp.path().join("fresh").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE other (x)")
            .unwrap();
        path
    };

    let opencode = OpencodeAdapter::new().with_custom_root(bad("opencode.db"));
    assert!(opencode.list_session_files().is_err());
    assert_eq!(opencode.parent_links(), None);
    let opencode = OpencodeAdapter::new().with_custom_root(fresh("opencode.db"));
    assert!(opencode.list_session_files().unwrap().is_empty());
    assert_eq!(opencode.parent_links(), Some(Vec::new()));

    // 刷新一定重读别家库之后(#70),读不出不再有缓存兜着:折成空列表就是整家会话被清掉
    let builds: [(&str, fn() -> Box<dyn AgentAdapter>); 3] = [
        ("session-store.db", || Box::new(CopilotAdapter::new())),
        ("state.vscdb", || Box::new(CursorIdeAdapter::new())),
        ("state.db", || Box::new(HermesAdapter::new())),
    ];
    for (file, build) in builds {
        let adapter = build().with_custom_root(bad(file));
        assert!(adapter.list_session_files().is_err(), "{file}");
        let adapter = build().with_custom_root(fresh(file));
        assert!(adapter.list_session_files().unwrap().is_empty(), "{file}");
    }

    let agents = tmp.path().join(".openclaw").join("agents");
    not_sqlite(&agents.join("main/agent/openclaw-agent.sqlite"));
    let openclaw = OpenclawAdapter::new().with_custom_root(agents);
    assert!(openclaw.list_session_files().is_err());
    assert_eq!(openclaw.parent_links(), None);

    let mimo = MimoAdapter::new().with_custom_root(bad("mimocode.db"));
    assert!(mimo.list_session_files().is_err());
    assert_eq!(mimo.parent_links(), None);
    let mimo = MimoAdapter::new().with_custom_root(fresh("mimocode.db"));
    assert!(mimo.list_session_files().unwrap().is_empty());
    assert_eq!(mimo.parent_links(), Some(Vec::new()));

    let alma = AlmaAdapter::new().with_custom_root(bad("chat_threads.db"));
    assert!(alma.list_session_files().is_err());
    assert_eq!(alma.parent_links(), None);
    let alma = AlmaAdapter::new().with_custom_root(fresh("chat_threads.db"));
    assert!(alma.list_session_files().unwrap().is_empty());
    assert_eq!(alma.parent_links(), Some(Vec::new()));
}

/// 只有 agent 派生的子会话不算 Insights 里的会话:sessions_spawn 起的可见子会话只记
/// parentSessionKey,靠 spawnDepth 认出来;面板上新建的子会话(spawnDepth 0)是用户自己的
/// 对话,照样挂在父会话下,但算数
#[test]
fn openclaw_spawn_depth_marks_visible_spawns() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let main = openclaw_copy(tmp.path());
    rusqlite::Connection::open(main.join("agent").join("openclaw-agent.sqlite"))
        .unwrap()
        .execute_batch(
            r#"UPDATE session_windows SET spawned_by = NULL WHERE session_id = 'claw-0002';
               UPDATE session_nodes SET entry_json =
                   '{"sessionId":"claw-0002","updatedAt":1786266100000,"parentSessionKey":"agent:main:main","spawnDepth":1}'
                   WHERE session_key = 'agent:main:subagent:sub1';"#,
        )
        .unwrap();
    let index = main.join("sessions").join("sessions.json");
    let dashboard = fs::read_to_string(&index).unwrap().replace(
        r#""spawnedBy":"agent:main:main""#,
        r#""parentSessionKey":"agent:main:main""#,
    );
    fs::write(&index, dashboard).unwrap();

    let adapter = OpenclawAdapter::new().with_custom_root(tmp.path().join("agents"));
    assert_eq!(
        spawned_ids(adapter.as_ref()),
        vec!["claw-0002", "claw-0004", "claw-0005"]
    );
    let links = sorted_links(adapter.as_ref());
    assert!(links.contains(&edge("openclaw:claw-0002", "openclaw:claw-0001")));
    assert!(links.contains(&edge(
        "openclaw:dddddddd-aaaa-bbbb-cccc-000000000018",
        "openclaw:cccccccc-aaaa-bbbb-cccc-000000000017"
    )));
}

/// OpenClaw 的检入 fixture(旧版 jsonl + 现版库)拷进临时目录,返回 `agents/main`;要改文件的
/// 测试用它,共用的假 HOME 只读
fn openclaw_copy(tmp: &Path) -> PathBuf {
    let main = tmp.join("agents").join("main");
    common::copy_tree(
        &fixture("openclaw/agents/main/sessions"),
        &main.join("sessions"),
    );
    fs::create_dir_all(main.join("agent")).unwrap();
    common::build_openclaw_db(&main.join("agent").join("openclaw-agent.sqlite"));
    main
}

/// 旧版的子代理取父会话键眼下那一条,与时间无关:旧版条目常常只有会变的 updatedAt,拿它当
/// 开始时间的话,父会话再写一轮(updatedAt 晚于子代理)归属就跑到库里更早的窗口去了
#[test]
fn openclaw_legacy_children_ignore_update_times() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let main = openclaw_copy(tmp.path());
    let index = main.join("sessions").join("sessions.json");
    let later = fs::read_to_string(&index)
        .unwrap()
        .replace("1786179630000", "1786190000000");
    fs::write(&index, later).unwrap();
    let adapter = OpenclawAdapter::new().with_custom_root(tmp.path().join("agents"));
    adapter.list_session_files().unwrap();
    assert!(sorted_links(adapter.as_ref()).contains(&edge(
        "openclaw:dddddddd-aaaa-bbbb-cccc-000000000018",
        "openclaw:cccccccc-aaaa-bbbb-cccc-000000000017"
    )));
}

/// 库里没有事件的窗口(迁进库时没带上事件、旧版 jsonl 还在)照样占着时间线上那一段:那段里
/// 派出的子代理挂到它——列出来的是旧版那份——不能因为它不列就落到更早的那一窗。子会话自己
/// 的窗口这样空着、旧版索引里又没有它(子会话键 reset 后索引换成了新的那一条)时,关系退回
/// 库里那一行记的
#[test]
fn openclaw_empty_windows_still_bound_the_timeline() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let main = openclaw_copy(tmp.path());
    rusqlite::Connection::open(main.join("agent").join("openclaw-agent.sqlite"))
        .unwrap()
        .execute_batch(
            "DELETE FROM transcript_events WHERE session_id IN ('claw-0001', 'claw-0005');
             DELETE FROM session_transcript_active_events
                 WHERE session_id IN ('claw-0001', 'claw-0005');",
        )
        .unwrap();
    for id in ["claw-0001", "claw-0005"] {
        let header = format!(
            r#"{{"type":"session","version":3,"id":"{id}","timestamp":"2026-08-08T09:00:00.000Z","cwd":"/Users/tester/Github/wakefx"}}"#
        );
        let message = r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-08-08T09:00:05.000Z","message":{"role":"user","content":"kept in the old transcript","timestamp":1786266005000}}"#;
        fs::write(
            main.join("sessions").join(format!("{id}.jsonl")),
            format!("{header}\n{message}\n"),
        )
        .unwrap();
    }
    let adapter = OpenclawAdapter::new().with_custom_root(tmp.path().join("agents"));
    let listed: Vec<(String, String)> = adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| (r.native_id, r.file_path))
        .collect();
    assert!(listed
        .iter()
        .any(|(id, path)| id == "claw-0001" && path.ends_with("claw-0001.jsonl")));
    let links = sorted_links(adapter.as_ref());
    assert!(links.contains(&edge("openclaw:claw-0002", "openclaw:claw-0001")));
    assert!(links.contains(&edge("openclaw:claw-0005", "openclaw:claw-0001")));
}

/// 同一会话在一个 agent 目录里有裸文件名、在另一个目录里只有话题转录:裸的那份列着,关系里的
/// id 就是它,不能看哪个目录后读
#[test]
fn openclaw_bare_transcripts_win_across_agent_dirs() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let main = openclaw_copy(tmp.path());
    let work = tmp.path().join("agents").join("work").join("sessions");
    fs::create_dir_all(&work).unwrap();
    fs::copy(
        main.join("sessions")
            .join("cccccccc-aaaa-bbbb-cccc-000000000017.jsonl"),
        work.join("cccccccc-aaaa-bbbb-cccc-000000000017-topic-42.jsonl"),
    )
    .unwrap();
    let adapter = OpenclawAdapter::new().with_custom_root(tmp.path().join("agents"));
    adapter.list_session_files().unwrap();
    assert!(sorted_links(adapter.as_ref()).contains(&edge(
        "openclaw:dddddddd-aaaa-bbbb-cccc-000000000018",
        "openclaw:cccccccc-aaaa-bbbb-cccc-000000000017"
    )));
}

/// 同一会话在 stable 与 next 两个库里各有一份时,父子关系跟 scanner 选中的那份走(更新时间新
/// 的),而不是后读的那个库说了算;没有正文的副本不列,也不参与
#[test]
fn opencode_copies_in_both_databases_follow_the_winning_copy() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    // 两个库里各一份 ses_child:(更新时间, 父会话, 有没有正文)
    let links = |stable: (i64, &str, bool), next: (i64, &str, bool)| {
        let dir = tmp.path().join(format!("case-{}-{}", stable.0, next.0));
        fs::create_dir_all(&dir).unwrap();
        for (name, (updated, parent, content)) in
            [("opencode.db", stable), ("opencode-next.db", next)]
        {
            let conn = rusqlite::Connection::open(dir.join(name)).unwrap();
            conn.execute_batch(
                "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, title TEXT,
                     time_created INTEGER, time_updated INTEGER, model TEXT, tokens_input INTEGER,
                     tokens_output INTEGER, tokens_reasoning INTEGER,
                     tokens_cache_read INTEGER, tokens_cache_write INTEGER, time_archived INTEGER,
                     version TEXT, parent_id TEXT);
                 CREATE TABLE part (id TEXT PRIMARY KEY, session_id TEXT, data TEXT);
                 INSERT INTO session (id, directory, title, time_created, time_updated, version)
                     VALUES ('ses_a', '/w', 'a', 1, 1, '1'), ('ses_b', '/w', 'b', 1, 1, '1');
                 INSERT INTO part VALUES ('pa', 'ses_a', 'a'), ('pb', 'ses_b', 'b');",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session (id, directory, title, time_created, time_updated, version, parent_id)
                     VALUES ('ses_child', '/w', 'child', 1, ?1, '1', ?2)",
                rusqlite::params![updated, parent],
            )
            .unwrap();
            if content {
                conn.execute_batch("INSERT INTO part VALUES ('pc', 'ses_child', 'child')")
                    .unwrap();
            }
        }
        let adapter = OpencodeAdapter::new().with_custom_root(dir);
        adapter.list_session_files().unwrap();
        sorted_links(adapter.as_ref())
    };
    // stable 那份更新、先读;next 那份旧、后读
    assert_eq!(
        links((200, "ses_a", true), (100, "ses_b", true)),
        vec![edge("opencode:ses_child", "opencode:ses_a")]
    );
    // 更新的那份没有正文:列表不收它,scanner 用的是 next 那份
    assert_eq!(
        links((300, "ses_a", false), (100, "ses_b", true)),
        vec![edge("opencode:ses_child", "opencode:ses_b")]
    );
}

/// 旧版带话题的会话,转录叫 `<id>-topic-<话题>.jsonl`、列出来的 id 是整个主干:父会话只有
/// 话题转录时,子代理要挂到列出来的那个 id 上,不是索引里的裸 id
#[test]
fn openclaw_legacy_topic_transcripts_keep_their_links() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let sessions = openclaw_copy(tmp.path()).join("sessions");
    fs::rename(
        sessions.join("cccccccc-aaaa-bbbb-cccc-000000000017.jsonl"),
        sessions.join("cccccccc-aaaa-bbbb-cccc-000000000017-topic-42.jsonl"),
    )
    .unwrap();
    let adapter = OpenclawAdapter::new().with_custom_root(tmp.path().join("agents"));
    let ids: Vec<String> = adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    assert!(ids.contains(&"cccccccc-aaaa-bbbb-cccc-000000000017-topic-42".to_string()));
    assert!(sorted_links(adapter.as_ref()).contains(&edge(
        "openclaw:dddddddd-aaaa-bbbb-cccc-000000000018",
        "openclaw:cccccccc-aaaa-bbbb-cccc-000000000017-topic-42"
    )));
    // 空的话题文件列表不收,也不拿来改写 id:子代理记着的确切父会话这里只剩一个空的话题
    // 文件时,关系仍指向它原本的 id(那条会话可能在别的 location 里)
    let index = sessions.join("sessions.json");
    let mut entries: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&index).unwrap()).unwrap();
    entries["agent:main:subagent:ffff"] = serde_json::json!({
        "sessionId": "ffffffff-aaaa-bbbb-cccc-000000000019",
        "updatedAt": 1786183300000_i64,
        "parentSessionId": "99999999-aaaa-bbbb-cccc-000000000099"
    });
    fs::write(&index, entries.to_string()).unwrap();
    fs::copy(
        sessions.join("dddddddd-aaaa-bbbb-cccc-000000000018.jsonl"),
        sessions.join("ffffffff-aaaa-bbbb-cccc-000000000019.jsonl"),
    )
    .unwrap();
    fs::write(
        sessions.join("99999999-aaaa-bbbb-cccc-000000000099-topic-42.jsonl"),
        "",
    )
    .unwrap();
    adapter.list_session_files().unwrap();
    assert!(sorted_links(adapter.as_ref()).contains(&edge(
        "openclaw:ffffffff-aaaa-bbbb-cccc-000000000019",
        "openclaw:99999999-aaaa-bbbb-cccc-000000000099"
    )));
    // 父子关系记在 sessions.json 里、关系里的 id 按列得出来的转录换算:这两样单独变了(删除也
    // 算)都是快照事件,监听会重取关系;检查点与库文件不是
    assert!(adapter.is_snapshot_event(&sessions.join("sessions.json")));
    assert!(adapter.is_snapshot_event(&sessions.join("dddddddd-aaaa-bbbb-cccc-000000000018.jsonl")));
    assert!(!adapter.is_snapshot_event(
        &sessions.join("cccccccc-aaaa-bbbb-cccc-000000000017.checkpoint.1.jsonl")
    ));
    assert!(!adapter.is_snapshot_event(&tmp.path().join("agents/main/agent/openclaw-agent.sqlite")));
}

/// 自定义 location:构造器只认 home 与孤立的库文件两种形状,且只按路径整形不看
/// 存在性(远程 mount 契约);中间层 cli/、cli/db/ 由 normalize_custom_root 在入库
/// 前按纯路径形状上提到 home——父链不长那个样的库拷贝原样保留、tasks-index 也
/// 不去别处找
#[test]
fn zcode_custom_root_lifts_to_home_before_storing() {
    setup();
    let home = Path::new("/nowhere/.zcode");
    let expect = home.join("cli/db/db.sqlite");
    for dir in [
        home.to_path_buf(),
        home.join("cli"),
        home.join("cli/db"),
        expect.clone(),
    ] {
        let stored = wake_core::adapters::normalize_custom_root(AgentId::Zcode, dir.clone());
        assert_eq!(stored, home, "{}", dir.display());
    }
    let adapter = ZcodeAdapter::new().with_custom_root(home.to_path_buf());
    assert_eq!(adapter.data_roots(), vec![expect]);
    let lone = PathBuf::from("/backup/db.sqlite");
    assert_eq!(
        wake_core::adapters::normalize_custom_root(AgentId::Zcode, lone.clone()),
        lone
    );
    let adapter = ZcodeAdapter::new().with_custom_root(lone.clone());
    assert_eq!(adapter.data_roots(), vec![lone]);
}

/// Devin:`cli/sessions.db` 单库两表——sessions + message_nodes 森林。hidden=1
/// 与零正文会话不列;可见转录是从 main_chain_id 叶子沿 parent_node_id 走回
/// 根的链,重试侧枝不进转录、其 metrics 不进 token 累计;消息级
/// generation_model 比 sessions.model 权威;system 注入、心跳与 compaction
/// 请求归 Meta,<summary> 应答折 CompactSummary
#[test]
fn devin_parse_contract() {
    let env = setup();
    let adapter = DevinAdapter::new();
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("devin list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    // dv-0003 是 hidden 会话、dv-0004 零正文,都不列
    assert_eq!(ids, vec!["dv-0001", "dv-0002"]);
    // 虚拟路径 <db>#<id>
    assert_eq!(
        adapter.list_session_files().unwrap()[0].file_path,
        format!("{}#dv-0001", env.devin_db.display())
    );

    let r = db_ref(AgentId::Devin, &env.devin_db, "dv-0001");
    let s = adapter.parse_session(&r).expect("devin parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("devin parse_transcript");
    assert_eq!(s.meta.key, "devin:dv-0001");
    assert_eq!(s.meta.title, "Devin QR fix");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.project_name, "wakefx");
    // 逐消息 generation_model,取最后一条 assistant 的实发模型
    assert_eq!(s.meta.model.as_deref(), Some("swe-2-max"));
    // 主链 (200+20+800) + (300+40);重试侧枝 n5 的 550 不进账
    assert_eq!(s.meta.tokens_used, Some(1360));
    // 逐请求的实发模型
    assert_usage(
        &s,
        &[
            "2026-09-10T00:26:48Z swe-2-high in=200 out=20 r=800",
            "2026-09-10T00:26:52Z swe-2-max in=300 out=40",
        ],
    );
    assert_eq!(s.meta.created_at, 1789000000000);
    assert_eq!(s.meta.updated_at, 1789000060000);
    assert_eq!(s.meta.message_count, 3);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(!t.mainline.iter().any(|m| m.text.contains("重试侧枝")));
    let a = &t.mainline[1];
    assert_eq!(a.thinking.as_deref(), Some("先读一下组件源码"));
    assert_eq!(a.model.as_deref(), Some("swe-2-high"));
    assert_eq!(a.timestamp, Some(1789000008000));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "exec");
    assert!(a.tool_calls[0].input_preview.contains("rg useEffect"));
    assert_eq!(
        a.tool_calls[0].output.as_deref(),
        Some("src/QrScanner.tsx:12: useEffect(() => watch())")
    );
    // seq 契约:FTS 单元的 seq 等于详情页序号(Meta / CompactSummary 不进 FTS)
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        t.mainline
            .iter()
            .filter(|m| m.kind == MessageKind::Text)
            .map(|m| m.seq)
            .collect::<Vec<_>>()
    );

    // 空标题回退首条真人消息;system 注入、心跳、compaction 请求归 Meta,
    // <summary> 应答折 CompactSummary
    let r2 = db_ref(AgentId::Devin, &env.devin_db, "dv-0002");
    let s2 = adapter.parse_session(&r2).unwrap();
    let t2 = adapter.parse_transcript(&r2).unwrap();
    assert_eq!(s2.meta.title, "空标题会话取这句");
    assert_eq!(s2.meta.message_count, 2);
    assert_eq!(
        roles_kinds(&t2.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Meta),
            (Role::Assistant, MessageKind::CompactSummary),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
}

/// 老库没有 hidden / main_chain_id 两列:照常列(无 hidden 不过滤),链退回
/// 全部节点(无 main_chain_id 就按 created_at,row_id 全列)
#[test]
fn devin_degrades_on_old_schema() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let db_dir = home.path().join("cli");
    fs::create_dir_all(&db_dir).unwrap();
    let conn = rusqlite::Connection::open(db_dir.join("sessions.db")).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE sessions (id TEXT PRIMARY KEY, working_directory TEXT NOT NULL,
                               backend_type TEXT NOT NULL, model TEXT NOT NULL,
                               agent_mode TEXT NOT NULL, created_at INTEGER NOT NULL,
                               last_activity_at INTEGER NOT NULL, title TEXT);
        CREATE TABLE message_nodes (row_id INTEGER PRIMARY KEY, session_id TEXT NOT NULL,
                                    node_id INTEGER NOT NULL, parent_node_id INTEGER,
                                    chat_message TEXT NOT NULL, created_at INTEGER NOT NULL);
        INSERT INTO sessions VALUES ('old-1','/work/old','windsurf','swe-1','auto',1789000000,1789000001,'old schema');
        INSERT INTO message_nodes (session_id, node_id, parent_node_id, chat_message, created_at) VALUES
            ('old-1',1,NULL,'{"role":"user","content":"老库也要能读"}',1789000000),
            ('old-1',2,1,'{"role":"assistant","content":"在。","metadata":{"generation_model":"swe-1","metrics":{"input_tokens":10,"output_tokens":5}}}',1789000001);
        "#,
    )
    .unwrap();
    drop(conn);

    let adapter = DevinAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    assert_eq!(refs.len(), 1, "老 schema 不得整家消失");
    let s = adapter.parse_session(&refs[0]).unwrap();
    assert_eq!(s.meta.title, "old schema");
    assert_eq!(s.meta.project_path, "/work/old");
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.meta.tokens_used, Some(15));
}

/// 主链走不到根(叶子的父节点不在库里)就退回全部节点,不给半截链;解不开的
/// chat_message 与词汇表外的 role 计进 unknown(格式漂移的金丝雀)
#[test]
fn devin_broken_chain_falls_back_and_counts_unknown_nodes() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let db_dir = home.path().join("cli");
    fs::create_dir_all(&db_dir).unwrap();
    let conn = rusqlite::Connection::open(db_dir.join("sessions.db")).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE sessions (id TEXT PRIMARY KEY, working_directory TEXT NOT NULL,
                               model TEXT NOT NULL, created_at INTEGER NOT NULL,
                               last_activity_at INTEGER NOT NULL, title TEXT,
                               main_chain_id INTEGER, hidden INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE message_nodes (row_id INTEGER PRIMARY KEY, session_id TEXT NOT NULL,
                                    node_id INTEGER NOT NULL, parent_node_id INTEGER,
                                    chat_message TEXT NOT NULL, created_at INTEGER NOT NULL);
        INSERT INTO sessions VALUES ('gap-1','/work/gap','swe-2',1789000000,1789000005,'gap',5,0);
        INSERT INTO message_nodes (session_id, node_id, parent_node_id, chat_message, created_at) VALUES
            ('gap-1',1,NULL,'{"role":"user","content":"第一句"}',1789000001),
            ('gap-1',2,1,'{"role":"assistant","content":"第一句的回答"}',1789000002),
            ('gap-1',3,2,'{"role":"developer","content":"没见过的角色"}',1789000003),
            ('gap-1',4,3,'{ torn',1789000004),
            ('gap-1',5,99,'{"role":"assistant","content":"父节点 99 不在库里"}',1789000005);
        "#,
    )
    .unwrap();
    drop(conn);

    let adapter = DevinAdapter::new().with_custom_root(home.path().to_path_buf());
    let refs = adapter.list_session_files().unwrap();
    let t = adapter.parse_transcript(&refs[0]).unwrap();
    assert_eq!(
        t.mainline
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["第一句", "第一句的回答", "父节点 99 不在库里"],
        "只剩叶子那一句就把前面的对话丢了"
    );
    assert_eq!(t.unknown_line_count, 2, "没见过的 role + 写坏的 JSON");
    assert_eq!(
        adapter.parse_session(&refs[0]).unwrap().unknown_line_count,
        2
    );
}

/// 自定义 location:`cli/sessions.db` 与 `cli` 层在入库前上提到数据根
/// (normalize_custom_root),孤立库拷贝原样进构造器
#[test]
fn devin_custom_root_normalization() {
    setup();
    let root = Path::new("/nowhere/devin-data");
    for (picked, stored) in [
        (root.join("cli/sessions.db"), root.to_path_buf()),
        (root.join("cli"), root.to_path_buf()),
        (root.to_path_buf(), root.to_path_buf()),
    ] {
        assert_eq!(
            wake_core::adapters::normalize_custom_root(AgentId::Devin, picked),
            stored
        );
    }
    let adapter = DevinAdapter::new().with_custom_root(root.to_path_buf());
    assert_eq!(adapter.data_roots(), vec![root.join("cli/sessions.db")]);
    let lone = PathBuf::from("/backup/sessions.db");
    let adapter = DevinAdapter::new().with_custom_root(lone.clone());
    assert_eq!(adapter.data_roots(), vec![lone]);
}

// ---------------------------------------------------------------- MiMo Code

/// MiMo Code:OpenCode 形状的 v1 两表,但一个会话里有好几条道(主线 main、同会话的子代理、peer
/// 子会话以自己的 id 命名的那条);照 MiMo 自己的规则挑会话显示哪条道、挑哪些会话显示,其余的道
/// 各是一条子会话;导入别家的会话只有在 MiMo 里接着聊过才列;fork 复制来的那段折成一条
#[test]
fn mimo_code_parse_contract() {
    let env = setup();
    let adapter: Box<dyn AgentAdapter> = Box::new(MimoAdapter::new());
    let mimo_ref = |id: &str| db_ref(AgentId::MimoCode, &env.mimo_db, id);
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("mimo code list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    // 0003 是 checkpoint-writer 的宿主,0005 是没聊过的导入,0007 是分不清哪些是导入的老记录,
    // 0012 没有正文;0001 里 checkpoint-writer 的道是簿记,0008 里的 explore-1 道全是 fork 复制来的
    assert_eq!(
        ids,
        vec![
            "ses_mimo_0001",
            "ses_mimo_0001/explore-1",
            "ses_mimo_0002",
            "ses_mimo_0002/explore-1",
            "ses_mimo_0004",
            "ses_mimo_0006",
            "ses_mimo_0008",
            "ses_mimo_0009",
            "ses_mimo_0010",
            "ses_mimo_0011",
            "ses_mimo_0011/explore-1",
        ]
    );
    assert_eq!(
        sorted_links(adapter.as_ref()),
        vec![
            edge("mimo-code:ses_mimo_0002", "mimo-code:ses_mimo_0001"),
            edge("mimo-code:ses_mimo_0004", "mimo-code:ses_mimo_0001"),
        ]
    );
    // 道子会话的父会话写在 id 里,停在直接父会话上(peer 子会话自己的道挂在 peer 子会话下)
    assert_eq!(
        path_links(adapter.as_ref()),
        vec![
            edge(
                "mimo-code:ses_mimo_0001/explore-1",
                "mimo-code:ses_mimo_0001"
            ),
            edge(
                "mimo-code:ses_mimo_0002/explore-1",
                "mimo-code:ses_mimo_0002"
            ),
            edge(
                "mimo-code:ses_mimo_0011/explore-1",
                "mimo-code:ses_mimo_0011"
            ),
        ]
    );
    // agent 派出去的(peer 子会话、旁问的宿主、同会话子代理的道)与自动整理记忆的 Auto Dream 不算
    // 用户开的会话
    assert_eq!(
        spawned_ids(adapter.as_ref()),
        vec![
            "ses_mimo_0001/explore-1",
            "ses_mimo_0002",
            "ses_mimo_0002/explore-1",
            "ses_mimo_0004",
            "ses_mimo_0010",
            "ses_mimo_0011/explore-1",
        ]
    );

    // 主线:同会话子代理的道各是一条子会话,不进转录、token 也各算各的(150 + 25 + 20)
    let r = mimo_ref("ses_mimo_0001");
    let s = adapter.parse_session(&r).expect("mimo code parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("mimo code parse_transcript");
    assert_eq!(s.meta.key, "mimo-code:ses_mimo_0001");
    assert_eq!(s.meta.agent, AgentId::MimoCode);
    assert_eq!(s.meta.title, "MiMo 二维码泄漏排查");
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("mimo-v2.5-pro"));
    assert_eq!(s.meta.tokens_used, Some(695)); // 含缓存读取 500
    assert_eq!(s.meta.created_at, 1790000000000);
    assert_usage(
        &s,
        &[
            "2026-09-21T14:13:55Z mimo-v2.5-pro in=100 out=50 r=500",
            "2026-09-21T14:14:10Z mimo-v2.5-pro in=20 out=5",
            "2026-09-21T14:14:40Z mimo-v2.5-pro in=10 out=10",
        ],
    );
    assert_eq!(s.meta.updated_at, 1790000080000);
    assert_eq!(s.meta.message_count, 3);
    assert!(!s.meta.archived);
    assert_eq!(
        s.unknown_line_count, 0,
        "checkpoint / compaction 都是已知的 part"
    );
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            // 钩子带着 provenance 发来的,不是人打的字
            (Role::User, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
            // 检查点重建的上下文、压缩出的摘要;只有 compaction 标记的那条没有正文
            (Role::User, MessageKind::CompactSummary),
            (Role::Assistant, MessageKind::CompactSummary),
        ]
    );
    assert!(
        t.mainline
            .iter()
            .all(|m| !m.text.contains("useEffect(() =>")),
        "子代理那条道不进转录"
    );
    let a = &t.mainline[1];
    assert_eq!(a.text, "找到了:卸载时没有停止扫描。");
    assert_eq!(a.thinking.as_deref(), Some("先看清理函数"));
    assert_eq!(a.model.as_deref(), Some("mimo-v2.5-pro"));
    // 派同会话子代理的调用跳到那条道子会话,派 peer 的跳到子会话
    assert_eq!(
        a.tool_calls[0].child_id.as_deref(),
        Some("ses_mimo_0001/explore-1")
    );
    assert_eq!(
        t.mainline[3].tool_calls[0].child_id.as_deref(),
        Some("ses_mimo_0002")
    );
    assert!(t.mainline[4].text.contains("Recent activity"));
    assert_eq!(t.mainline[5].text, "Summary of the QR work so far.");

    // 道子会话:标题是派活时那句 description,时间、token 只算它那条道;不能单独恢复
    let lane = mimo_ref("ses_mimo_0001/explore-1");
    let sl = adapter.parse_session(&lane).unwrap();
    let tl = adapter.parse_transcript(&lane).unwrap();
    assert_eq!(sl.meta.key, "mimo-code:ses_mimo_0001/explore-1");
    assert_eq!(sl.meta.title, "find the QR hook");
    assert_eq!(sl.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(sl.meta.model.as_deref(), Some("mimo-v2.5-flash"));
    assert_eq!(sl.meta.tokens_used, Some(35));
    assert_eq!(
        (sl.meta.created_at, sl.meta.updated_at),
        (1790000020000, 1790000030000)
    );
    assert!(!sl.meta.archived);
    assert!(!resumable(&adapter, &sl.meta));
    assert_eq!(
        roles_kinds(&tl.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert_eq!(
        tl.mainline[1].text,
        "src/QrScanner.tsx:42 useEffect(() => {"
    );

    // peer 子会话:消息在以它自己的 id 命名的道上
    let s2 = adapter.parse_session(&mimo_ref("ses_mimo_0002")).unwrap();
    assert_eq!(s2.meta.title, "general: run the QR tests");
    assert_eq!(s2.meta.message_count, 2);
    assert_eq!(s2.meta.tokens_used, Some(15));
    // 它派的道没给 description(等于 agent 类型名):标题退回收到的任务
    let s2l = adapter
        .parse_session(&mimo_ref("ses_mimo_0002/explore-1"))
        .unwrap();
    assert_eq!(s2l.meta.title, "list the QR test files");
    assert_eq!(s2l.meta.tokens_used, Some(5));

    // 旁问的宿主:没有主线、也没有以自己命名的道,读最新的那条(build-1)
    let t4 = adapter
        .parse_transcript(&mimo_ref("ses_mimo_0004"))
        .unwrap();
    assert_eq!(
        roles_kinds(&t4.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert_eq!(
        t4.mainline[1].text,
        "Because the cleanup never stops the camera."
    );

    // 从 Codex 导入后在 MiMo 里接着聊过:导入的两条折成一条标记,不进 FTS、token 不算
    let r6 = mimo_ref("ses_mimo_0006");
    let s6 = adapter.parse_session(&r6).unwrap();
    let t6 = adapter.parse_transcript(&r6).unwrap();
    assert_eq!(
        roles_kinds(&t6.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(t6.mainline[0]
        .text
        .contains("2 messages imported from Codex"));
    assert_eq!(s6.meta.title, "Codex 那边问过的");
    assert_eq!(s6.meta.tokens_used, Some(8));
    assert!(s6.units.iter().all(|u| !u.text.contains("Codex 那边的")));

    // fork:开头复制来的两条(时间早于 fork 的创建时间)折成一条;token 与模型只算之后的,
    // 子代理道里复制来的那条也不算
    let r8 = mimo_ref("ses_mimo_0008");
    let s8 = adapter.parse_session(&r8).unwrap();
    let t8 = adapter.parse_transcript(&r8).unwrap();
    assert_eq!(
        roles_kinds(&t8.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(t8.mainline[0]
        .text
        .contains("2 messages inherited from the parent session"));
    assert_eq!(s8.meta.tokens_used, Some(7));
    assert_eq!(s8.meta.model.as_deref(), Some("mimo-v2.5-flash"));
    assert!(s8.units.iter().all(|u| !u.text.contains("二维码")));

    // 占位标题退回首条提问
    let s9 = adapter.parse_session(&mimo_ref("ses_mimo_0009")).unwrap();
    assert_eq!(s9.meta.title, "占位标题取这句");

    // Auto Dream:任务那句是钩子发的(synthetic),不是提问
    let s10 = adapter.parse_session(&mimo_ref("ses_mimo_0010")).unwrap();
    assert_eq!(s10.meta.title, "Auto Dream");
    assert_eq!(s10.meta.message_count, 1);

    let s11 = adapter.parse_session(&mimo_ref("ses_mimo_0011")).unwrap();
    assert!(s11.meta.archived);
    // 道子会话跟着所在会话归档:不跟的话会话被藏、它的子代理冒成顶层
    let s11l = adapter
        .parse_session(&mimo_ref("ses_mimo_0011/explore-1"))
        .unwrap();
    assert!(s11l.meta.archived);
}

/// 老库(2026-05 之前没有 message.agent_id、2026-09 之前没有 title_source,也没有导入表与
/// actor_registry)不能让整家消失:一个会话只有一条道,parent_id 照样挂
#[test]
fn mimo_code_degrades_on_old_schema() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("mimocode.db")).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT,
                              directory TEXT, title TEXT, version TEXT, time_created INTEGER,
                              time_updated INTEGER, time_archived INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER,
                              time_updated INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
                           time_created INTEGER, time_updated INTEGER, data TEXT);
        INSERT INTO session VALUES ('old-1','p',NULL,'a','/work/old','','0.0.9',1780000000000,1780000002000,NULL);
        INSERT INTO session VALUES ('old-2','p','old-1','b','/work/old','explore: grep','0.0.9',1780000001000,1780000001500,NULL);
        INSERT INTO message VALUES ('m1','old-1',1780000000000,1780000000000,'{"role":"user","time":{"created":1780000000000}}');
        INSERT INTO part VALUES ('p1','m1','old-1',1780000000000,1780000000000,'{"type":"text","text":"老库也要能读"}');
        INSERT INTO message VALUES ('m2','old-1',1780000002000,1780000002000,'{"role":"assistant","time":{"created":1780000002000},"modelID":"mimo-v1","tokens":{"input":4,"output":1,"reasoning":0}}');
        INSERT INTO part VALUES ('p2','m2','old-1',1780000002000,1780000002000,'{"type":"text","text":"能。"}');
        INSERT INTO message VALUES ('m3','old-2',1780000001000,1780000001000,'{"role":"user","time":{"created":1780000001000}}');
        INSERT INTO part VALUES ('p3','m3','old-2',1780000001000,1780000001000,'{"type":"text","text":"grep"}');
        "#,
    )
    .unwrap();
    drop(conn);

    let adapter = MimoAdapter::new().with_custom_root(dir.path().to_path_buf());
    let mut refs = adapter.list_session_files().unwrap();
    refs.sort_by(|a, b| a.native_id.cmp(&b.native_id));
    assert_eq!(refs.len(), 2, "老 schema 不得整家消失");
    assert_eq!(
        sorted_links(adapter.as_ref()),
        vec![edge("mimo-code:old-2", "mimo-code:old-1")]
    );
    let s = adapter.parse_session(&refs[0]).unwrap();
    // 老库的占位标题是空串:退回首条提问
    assert_eq!(s.meta.title, "老库也要能读");
    assert_eq!(s.meta.message_count, 2);
    assert_eq!(s.meta.tokens_used, Some(5));
    assert_eq!(s.meta.model.as_deref(), Some("mimo-v1"));
    assert_eq!(spawned_ids(adapter.as_ref()), vec!["old-2"]);
}

/// 道的引用在 part 字节数不变的改动之后也得变,增量扫描才会重解析它:消息原地改写(事后补写
/// token)、会话归档(MiMo 只改会话那一行,道子会话跟着会话归档)
#[test]
fn mimo_code_lane_refs_change_without_new_parts() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mimocode.db");
    common::build_mimo_db(&db);
    let lane = "ses_mimo_0001/explore-1";
    // 每次现建一个实例:不靠行缓存认出库变了
    let adapter = || MimoAdapter::new().with_custom_root(db.clone());
    let lane_ref = || {
        adapter()
            .list_session_files()
            .unwrap()
            .into_iter()
            .find(|r| r.native_id == lane)
            .expect("道子会话列得出")
    };
    let stamp = |r: &SessionFileRef| (r.mtime_ms, r.size);
    let write = |sql: &str| {
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(sql, [])
            .unwrap();
    };

    // 子代理那条回复事后补写 token:消息改了,part 一个字节都没动
    let before = lane_ref();
    write(
        "UPDATE message SET data = json_set(data, '$.tokens.output', 15), time_updated = 1790000040000
         WHERE id = 'msg_m1_03'",
    );
    let updated = lane_ref();
    assert_ne!(stamp(&before), stamp(&updated));
    assert_eq!(
        adapter().parse_session(&updated).unwrap().meta.tokens_used,
        Some(45)
    );

    // 会话归档
    write(
        "UPDATE session SET time_archived = 1790009000000, time_updated = 1790009000000
         WHERE id = 'ses_mimo_0001'",
    );
    let archived = lane_ref();
    assert_ne!(stamp(&updated), stamp(&archived));
    assert!(adapter().parse_session(&archived).unwrap().meta.archived);
}

/// 2026-05-21 到 05-26 之间的库:message.agent_id 已经有了、还可以为空,主线的消息是 NULL。NULL
/// 当作 main——不然主线一条都读不到,子代理那条道反倒成了会话显示的那条
#[test]
fn mimo_code_reads_null_agent_id_as_main() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("mimocode.db")).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, slug TEXT,
                              directory TEXT, title TEXT, version TEXT, time_created INTEGER,
                              time_updated INTEGER, time_archived INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, agent_id TEXT,
                              time_created INTEGER, time_updated INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT,
                           time_created INTEGER, time_updated INTEGER, data TEXT);
        INSERT INTO session VALUES ('win-1','p',NULL,'a','/work/win','','0.1.0',1780000000000,1780000003000,NULL);
        INSERT INTO message VALUES ('m1','win-1',NULL,1780000000000,1780000000000,'{"role":"user","time":{"created":1780000000000}}');
        INSERT INTO part VALUES ('p1','m1','win-1',1780000000000,1780000000000,'{"type":"text","text":"主线的消息还是 NULL"}');
        INSERT INTO message VALUES ('m2','win-1',NULL,1780000002000,1780000002000,'{"role":"assistant","time":{"created":1780000002000},"modelID":"mimo-v1","tokens":{"input":4,"output":1,"reasoning":0}}');
        INSERT INTO part VALUES ('p2','m2','win-1',1780000002000,1780000002000,'{"type":"text","text":"照样读得到。"}');
        INSERT INTO message VALUES ('m3','win-1','explore-1',1780000003000,1780000003000,'{"role":"user","time":{"created":1780000003000}}');
        INSERT INTO part VALUES ('p3','m3','win-1',1780000003000,1780000003000,'{"type":"text","text":"子代理那条道"}');
        "#,
    )
    .unwrap();
    drop(conn);

    let adapter = MimoAdapter::new().with_custom_root(dir.path().to_path_buf());
    let mut refs = adapter.list_session_files().unwrap();
    refs.sort_by(|a, b| a.native_id.cmp(&b.native_id));
    let ids: Vec<&str> = refs.iter().map(|r| r.native_id.as_str()).collect();
    assert_eq!(ids, vec!["win-1", "win-1/explore-1"]);
    let t = adapter.parse_transcript(&refs[0]).unwrap();
    let texts: Vec<&str> = t.mainline.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, vec!["主线的消息还是 NULL", "照样读得到。"]);
    assert_eq!(t.meta.title, "主线的消息还是 NULL");
    assert_eq!(t.meta.tokens_used, Some(5));
    let lane = adapter.parse_transcript(&refs[1]).unwrap();
    let texts: Vec<&str> = lane.mainline.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, vec!["子代理那条道"]);
}

/// 自定义 location:选中库文件本身、数据目录、`MIMOCODE_HOME`(data/ 在里面)或 XDG data 根
/// (mimocode/ 在里面)都落到同一个库;什么都没有就当数据目录本身
#[test]
fn mimo_code_custom_root_shapes() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("mimo-home");
    let data = home.join("data");
    fs::create_dir_all(&data).unwrap();
    let db = data.join("mimocode.db");
    common::build_mimo_db(&db);
    for picked in [db.clone(), data.clone(), home] {
        let adapter = MimoAdapter::new().with_custom_root(picked.clone());
        assert_eq!(
            adapter.data_roots(),
            vec![db.clone()],
            "{}",
            picked.display()
        );
        assert_eq!(adapter.list_session_files().unwrap().len(), 11);
    }
    let share = dir.path().join("share");
    let xdg_db = share.join("mimocode").join("mimocode.db");
    fs::create_dir_all(xdg_db.parent().unwrap()).unwrap();
    common::build_mimo_db(&xdg_db);
    assert_eq!(
        MimoAdapter::new().with_custom_root(share).data_roots(),
        vec![xdg_db]
    );
    let empty = dir.path().join("nothing-here");
    assert_eq!(
        MimoAdapter::new()
            .with_custom_root(empty.clone())
            .data_roots(),
        vec![empty.join("mimocode.db")]
    );
}

// ---------------------------------------------------------------- Kilo Code

const KILO_T1: &str = "1736400000000";
const KILO_T2: &str = "01944f77-3500-7abc-8def-0123456789ab";
const KILO_T3: &str = "01944f78-bba0-7abc-8def-0123456789ac";

/// 旧版任务的引用:native id 是新版扩展导入它时给的 `ses_migrated_…`
// ---------------------------------------------------------------- 豆包工作

/// 豆包电脑版 2.37.16 真实形状的那个会话(内容合成)
const DB_REAL: &str = "38455902111943938/m_0cweC6udWVG";
/// 派了组织者的任务:主代理 → 组织者 → 在本地跑的助手(另一个助手在云端跑,本地没有转录)
const DB_MAIN: &str = "38455902111943939/m_main01";
const DB_ORGANIZER: &str = "38455902111943939/o_org01";
const DB_HELPER: &str = "38455902111943939/s_merge01";
/// 先在云端跑、后来被组织者叫回来在本地返工的助手(assignment.md 没有头)
const DB_REDO: &str = "38455902111943939/s_redo01";

/// 列出来的各条,按原生 id(引用并着 assignment.md 与指纹,与 fs_ref 的不一样)
fn doubao_refs(adapter: &DoubaoAdapter) -> std::collections::HashMap<String, SessionFileRef> {
    adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| (r.native_id.clone(), r))
        .collect()
}

#[test]
fn doubao_work_parse_contract() {
    setup();
    let adapter = DoubaoAdapter::new();
    // 两个用过任务模式的 profile 各一个根(Crashpad 不是 profile),可以单独停用
    assert_eq!(adapter.data_roots().len(), 2);
    assert!(adapter.supports_individual_root_removal());

    // 每个 agent 一条,id 是路径上的 <会话>/<agent>;没有 agents/ 的目录不是会话
    let refs = doubao_refs(&adapter);
    let mut ids: Vec<&str> = refs.keys().map(String::as_str).collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            DB_REAL,
            DB_MAIN,
            DB_ORGANIZER,
            DB_HELPER,
            DB_REDO,
            "38455902111943940/a_solo",
            "38455902111943941/a_one",
            "38455902111943941/a_two",
            "38455902111943950/x_helper",
            "38455902111943950/x_lead",
        ]
    );
    let parse = |id: &str| adapter.parse_transcript(&refs[id]).unwrap();

    // 2.37.16 的真实形状:第一句提问只在 assignment.md 里、排在最前,追问是转录里的 user 行;
    // 两句都拿 assignment.md 那一节的时间,标题是第一句
    let real = parse(DB_REAL);
    assert_eq!(real.meta.key, format!("doubao-work:{DB_REAL}"));
    assert_eq!(real.meta.agent, AgentId::DoubaoWork);
    assert_eq!(real.meta.title, "你是谁");
    assert_eq!(real.meta.project_path, "");
    assert_eq!(real.meta.created_at, ms("2026-11-23T08:17:14.767Z"));
    assert_eq!(
        roles_kinds(&real.mainline),
        [
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(real.mainline[0].text, "你是谁");
    assert_eq!(
        real.mainline[0].timestamp,
        Some(ms("2026-11-23T08:17:14.767Z"))
    );
    assert_eq!(
        real.mainline[2].timestamp,
        Some(ms("2026-11-23T08:18:58.115Z"))
    );
    // 工具调用之间的几行助手并成一条,工具结果回填到调用上
    let reply = &real.mainline[3];
    let calls: Vec<(&str, bool)> = reply
        .tool_calls
        .iter()
        .map(|c| (c.name.as_str(), c.output.is_some()))
        .collect();
    assert_eq!(
        calls,
        [("Read", true), ("Bash", true), ("present_files", true)]
    );
    assert!(reply.tool_calls[1]
        .input
        .as_deref()
        .is_some_and(|input| input.contains("make_poem_docx.py")));
    assert_eq!(reply.text, "完成了，文件已生成并交付：**秋信.docx**");
    assert_eq!(real.unknown_line_count, 0);
    assert_eq!(real.meta.message_count, 4);

    // 派了组织者的任务:头里写着谁是主代理、谁派的谁;子会话的标题取派它时起的标题,派它的那次
    // create_agent 能点进去(云端跑的助手本地没有转录,不列出来)
    let main = parse(DB_MAIN);
    assert_eq!(
        main.meta.title,
        "帮我整理 Q3 销售数据，按区域汇总后生成一份报告"
    );
    assert_eq!(main.meta.created_at, ms("2026-11-22T09:00:00Z"));
    let dispatch = &main.mainline[1].tool_calls[0];
    assert_eq!(dispatch.name, "create_agent");
    assert_eq!(dispatch.child_id.as_deref(), Some(DB_ORGANIZER));
    let organizer = parse(DB_ORGANIZER);
    assert_eq!(organizer.meta.title, "Q3 销售汇总");
    // 组织者收到的是一段 <system-reminder>(用户原话加主代理的提示),不是人打的字
    assert_eq!(
        roles_kinds(&organizer.mainline),
        [
            (Role::User, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    let children: Vec<Option<&str>> = organizer.mainline[1]
        .tool_calls
        .iter()
        .filter(|c| c.name == "create_agent")
        .map(|c| c.child_id.as_deref())
        .collect();
    assert_eq!(
        children,
        [
            Some("38455902111943939/s_cloud01"),
            Some(DB_REDO),
            Some(DB_HELPER)
        ]
    );
    let helper = parse(DB_HELPER);
    assert_eq!(helper.meta.title, "合并汇总表");
    assert_eq!(
        helper.mainline[0].text,
        "任务：把各区域的数字合并成一张汇总表"
    );
    // arguments 写成 JSON 字符串的也解开,工具结果是 part 数组的也读
    let search = &helper.mainline[1].tool_calls[0];
    assert_eq!(search.name, "web_search");
    assert!(search
        .input
        .as_deref()
        .is_some_and(|input| input.contains("华南 三季度 促销")));
    assert_eq!(search.output.as_deref(), Some("找到 3 条结果"));
    // 没有头的返工助手:谁派的、叫什么都从组织者的 create_agent 认;它收到的执行模式说明是注入的
    let redo = parse(DB_REDO);
    assert_eq!(redo.meta.title, "华南促销调研");
    assert_eq!(
        roles_kinds(&redo.mainline),
        [
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(
        sorted_links(&adapter),
        [
            edge(
                &format!("doubao-work:{DB_ORGANIZER}"),
                &format!("doubao-work:{DB_MAIN}")
            ),
            edge(
                &format!("doubao-work:{DB_HELPER}"),
                &format!("doubao-work:{DB_ORGANIZER}")
            ),
            edge(
                &format!("doubao-work:{DB_REDO}"),
                &format!("doubao-work:{DB_ORGANIZER}")
            ),
            edge(
                "doubao-work:38455902111943950/x_helper",
                "doubao-work:38455902111943950/x_lead"
            ),
        ],
        "认不出主代理的会话 38455902111943941 不挂父子"
    );
    // 派出去的就是挂上的那几条;只有一个 agent 的、认不出主代理的都不算
    assert_eq!(
        spawned_ids(&adapter),
        [
            DB_ORGANIZER,
            DB_HELPER,
            DB_REDO,
            "38455902111943950/x_helper"
        ]
    );

    // 只有一个 agent:它就是主代理,没有 assignment.md 就用转录里的提问
    let solo = parse("38455902111943940/a_solo");
    assert_eq!(solo.meta.title, "把下载文件夹里的发票按月份归档");

    // 另一个 profile:assignment.md 写着 Role: Main 的是主代理;没见过的 system / developer 行与坏行
    // 计未知行(格式变了的信号)
    let lead = parse("38455902111943950/x_lead");
    assert_eq!(lead.meta.title, "做一页 PPT 介绍新产品");
    assert_eq!(
        roles_kinds(&lead.mainline),
        [
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(lead.mainline[2].text.starts_with("配一张产品图"));
    assert_eq!(lead.unknown_line_count, 3);

    // 删除只隐藏,没有能接着聊的命令
    assert!(adapter.session_paths(&real.meta).is_empty());
    assert_eq!(
        wake_core::services::terminal::agent_bin(AgentId::DoubaoWork),
        None
    );
}

#[test]
fn doubao_work_assignments_reach_the_ref() {
    let env = setup();
    let adapter = DoubaoAdapter::new();
    let file = |id: &str, file: &str| {
        common::doubao_agent_file(&env.doubao_user_data, "Default", id, file)
    };
    let trajectory = file(DB_REAL, "trajectory.jsonl");
    let assignment = file(DB_REAL, "assignment.md");
    let listed = &doubao_refs(&adapter)[DB_REAL];

    // 第一句提问在 assignment.md 里:它并进引用(再加上认法的指纹),它的事件换成同目录的转录
    let plain = fs::metadata(&trajectory).unwrap().len() + fs::metadata(&assignment).unwrap().len();
    assert!(listed.size > plain as i64);
    let from_assignment = adapter.file_ref(&assignment).unwrap();
    assert_eq!(from_assignment.file_path, trajectory.to_string_lossy());
    assert_eq!(
        (from_assignment.mtime_ms, from_assignment.size),
        (listed.mtime_ms, listed.size)
    );
    assert!(adapter.is_snapshot_event(&assignment));
    assert!(!adapter.is_snapshot_event(&trajectory));
    // 会话里别的文件都不是会话:看板、agent 自己写的脚本、socket、记忆
    let agent_dir = trajectory.parent().unwrap().parent().unwrap();
    let session = agent_dir.parent().unwrap().parent().unwrap();
    for other in [
        session.join("board.md"),
        session.join("memory").join("MEMORY.md"),
        agent_dir.join("make_poem_docx.py"),
        agent_dir.join("socket").join("findings.jsonl"),
    ] {
        assert!(adapter.file_ref(&other).is_none(), "{}", other.display());
    }
    // 多了 / 少了一个 agent,同会话别的 agent 要重比引用(谁是主代理、挂在谁下面可能变);
    // assignment.md 每轮追问都会写,不为它重比
    let helper = file(DB_HELPER, "trajectory.jsonl");
    assert_eq!(
        adapter.ref_dependents(&helper),
        [
            file(DB_MAIN, "trajectory.jsonl"),
            file(DB_ORGANIZER, "trajectory.jsonl"),
            file(DB_REDO, "trajectory.jsonl"),
        ]
    );
    assert!(adapter
        .ref_dependents(&file(DB_HELPER, "assignment.md"))
        .is_empty());
}

/// 读不出不等于没有:某个会话的 agents/ 列不出时整家报错(scanner 冻结这一轮)、父子关系交 None,
/// 而不是少列几条、被当成磁盘上已删(Codex review 2026-11-23)
#[cfg(unix)]
#[test]
fn doubao_work_unreadable_sessions_freeze_instead_of_vanishing() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    common::copy_tree(&fixture("doubao/Default"), &tmp.path().join("Default"));
    let adapter = DoubaoAdapter::new().with_custom_root(tmp.path().join("Default"));
    assert!(adapter.list_session_files().is_ok());
    // trajectory.jsonl → system → <agent> → agents
    let agents = common::doubao_agent_file(tmp.path(), "Default", DB_MAIN, "trajectory.jsonl")
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf();
    let Some((listed, links)) = while_unreadable(&agents, || {
        (adapter.list_session_files(), adapter.parent_links())
    }) else {
        return;
    };
    assert!(listed.is_err(), "列不出的会话让这一家冻结,不是从列表里消失");
    assert!(links.is_none());
}

#[test]
fn doubao_work_profiles_can_be_located_and_removed_one_by_one() {
    let env = setup();
    let base = DoubaoAdapter::new();
    // 选单个 profile 作 location:只列它的会话
    let one = base.with_custom_root(env.doubao_user_data.join("Profile 1"));
    let mut ids: Vec<String> = one
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        ["38455902111943950/x_helper", "38455902111943950/x_lead"]
    );
    // 停用一个 profile 剩下另一个
    let kept = base
        .excluding_data_roots(&one.data_roots())
        .expect("profiles can be removed individually");
    assert_eq!(kept.data_roots().len(), 1);
    assert!(kept
        .list_session_files()
        .unwrap()
        .iter()
        .all(|r| !r.native_id.starts_with("38455902111943950")));
}

fn kilo_task_ref(tasks: &Path, task_id: &str) -> SessionFileRef {
    fs_ref(
        AgentId::Kilo,
        &tasks.join(task_id).join("api_conversation_history.json"),
        &migrated_session_id(task_id),
    )
}

#[test]
fn kilo_parse_contract() {
    let env = setup();
    let kilo = OpencodeAdapter::kilo();
    assert_eq!(kilo.agent(), AgentId::Kilo);
    assert_eq!(kilo.data_roots(), vec![env.kilo_db.clone()]);
    let refs = kilo.list_session_files().unwrap();
    let ids: Vec<&str> = refs.iter().map(|r| r.native_id.as_str()).collect();
    let migrated = migrated_session_id("migrated-task-0004");
    for id in [
        "ses_kilo_0001",
        "ses_kilo_0002",
        "ses_kilo_0004",
        "ses_kilo_0005",
        migrated.as_str(),
    ] {
        assert!(ids.contains(&id), "{id} 应列出: {ids:?}");
    }
    // 子代理会话照常收录,挂到派它的会话下面
    assert!(ids.contains(&"ses_kilo_0003"), "子代理会话也是会话");
    assert_eq!(
        sorted_links(&kilo),
        vec![edge("kilo:ses_kilo_0003", "kilo:ses_kilo_0001")]
    );
    assert!(!ids.contains(&"ses_kilo_0006"), "没有正文的会话不列");
    assert!(refs.iter().all(|r| r.agent == AgentId::Kilo));

    // 正文在 message + part;实验开关双写的那条 shell 记录不能把它换成 v2 路径
    let r1 = db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0001");
    let p = kilo.parse_session(&r1).unwrap();
    assert_eq!(p.meta.key, "kilo:ses_kilo_0001");
    assert_eq!(p.meta.agent, AgentId::Kilo);
    assert_eq!(p.meta.title, "Kilo 二维码泄漏排查");
    assert_eq!(p.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(p.meta.model.as_deref(), Some("kilo-auto/free"));
    assert_eq!(p.meta.tokens_used, Some(150));
    assert_eq!(p.meta.source, None, "opencode2 徽章是 OpenCode 自己的");
    assert!(!p.meta.archived);
    assert!(!p.meta.spawned);
    assert_eq!(p.unknown_line_count, 0, "agent / retry 是已知的 part");
    // 子代理会话不算 Insights 里的会话与提问
    let r3 = db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0003");
    assert!(kilo.parse_session(&r3).unwrap().meta.spawned);
    let t = kilo.parse_transcript(&r1).unwrap();
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert!(t.mainline[0].text.contains("useEffect()"));
    let reply = &t.mainline[1];
    assert_eq!(reply.text, "找到了:卸载时没有停止扫描。");
    assert_eq!(reply.thinking.as_deref(), Some("先看清理函数"));
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].name, "grep");
    assert!(
        !t.mainline.iter().any(|m| m.text.contains("pnpm test")),
        "双写的 shell 记录不该顶掉正文"
    );

    // 用户敲命令派子代理:消息里只有 subtask 块,照用户敲的写回;compaction 标记那条
    // 用户消息没有内容
    let t2 = kilo
        .parse_transcript(&db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0002"))
        .unwrap();
    assert_eq!(
        roles_kinds(&t2.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert_eq!(t2.mainline[0].text, "/review");
    assert_eq!(t2.unknown_line_count, 0);

    // 归档与只有 session_message 的会话
    let archived = kilo
        .parse_session(&db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0004"))
        .unwrap();
    assert!(archived.meta.archived);
    let v2 = kilo
        .parse_transcript(&db_ref(AgentId::Kilo, &env.kilo_db, "ses_kilo_0005"))
        .unwrap();
    assert_eq!(
        roles_kinds(&v2.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text)
        ]
    );
    assert_eq!(v2.mainline[1].text, "v2 回答");
}

#[test]
fn kilo_legacy_parse_contract() {
    let env = setup();
    let legacy = KiloLegacyAdapter::new();
    assert_eq!(legacy.agent(), AgentId::Kilo);
    let roots = legacy.data_roots();
    assert_eq!(roots[0], env.kilo_tasks, "VS Code 那条恒在、在最前");
    assert!(
        roots.contains(&env.kilo_cursor_tasks),
        "装过旧版的 Cursor 也要收: {roots:?}"
    );
    let mut ids: Vec<String> = legacy
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    let mut expect: Vec<String> = [
        KILO_T1,
        KILO_T2,
        KILO_T3,
        "migrated-task-0004",
        "cursor-task-0007",
    ]
    .iter()
    .map(|t| migrated_session_id(t))
    .collect();
    expect.sort();
    assert_eq!(ids, expect, "只有界面回放的、空数组的任务不算会话");

    // T1:XML 工具协议时代,没有 history_item.json
    let r1 = kilo_task_ref(&env.kilo_tasks, KILO_T1);
    let p1 = legacy.parse_session(&r1).unwrap();
    assert_eq!(p1.meta.key, legacy_task_key(KILO_T1));
    assert_eq!(
        p1.meta.title, "修复二维码扫描的内存泄漏",
        "_index.json 压过 globalState 里停住的旧表"
    );
    assert_eq!(p1.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(p1.meta.tokens_used, Some(150));
    assert_usage(&p1, &["- - in=100 out=50"]);
    assert_eq!(p1.meta.source.as_deref(), Some("VS Code"));
    assert_eq!(
        p1.meta.created_at, 1_736_400_000_000,
        "数字 id 就是创建时刻"
    );
    assert_eq!(p1.meta.updated_at, 1_736_400_006_000);
    let t1 = legacy.parse_transcript(&r1).unwrap();
    assert_eq!(
        roles_kinds(&t1.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(t1.mainline[0].text, "修复二维码扫描的内存泄漏");
    assert_eq!(
        t1.mainline[1].thinking.as_deref(),
        Some("先看看组件里的 useEffect")
    );
    assert!(
        t1.mainline[2].text.contains("scanner.watch()")
            && t1.mainline[2].text.contains("not a user message"),
        "XML 工具结果的本体跟着抬头折叠,不是用户说的话"
    );
    assert!(
        !t1.mainline
            .iter()
            .any(|m| m.role == Role::User && m.text.contains("not a user message")),
        "读到的文件里恰好有 <task> 标签,不算用户的话"
    );
    assert_eq!(
        t1.mainline[3].text,
        "清理函数里没有停止扫描。\n\n已修复:组件卸载时停止扫描。"
    );
    assert_eq!(t1.mainline[5].text, "再加一个回归测试");
    assert!(
        !t1.mainline
            .iter()
            .any(|m| m.text.contains("environment_details")),
        "编辑器快照不进转录"
    );
    assert_eq!(t1.unknown_line_count, 0);

    // T2:原生工具调用,history_item.json 给标题 / 工作区 / token
    let r2 = kilo_task_ref(&env.kilo_tasks, KILO_T2);
    let p2 = legacy.parse_session(&r2).unwrap();
    assert_eq!(p2.meta.title, "Kilo 旧版:给二维码组件加单元测试");
    assert_eq!(
        p2.meta.project_path, "/Users/tester/Github/wakefx",
        "history_item 压过编辑器快照"
    );
    assert_eq!(
        p2.meta.tokens_used,
        Some(6600),
        "输入 + 输出 + 缓存写入 + 缓存读取"
    );
    assert_eq!(p2.meta.created_at, 1_736_500_000_000, "UUID v7 的前 48 位");
    assert_eq!(p2.unknown_line_count, 1, "表外的块要计数");
    let t2 = legacy.parse_transcript(&r2).unwrap();
    assert_eq!(
        roles_kinds(&t2.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::System, MessageKind::Meta),
        ]
    );
    let first = &t2.mainline[1];
    assert_eq!(
        first.thinking.as_deref(),
        Some("先确定测试框架"),
        "独立的推理条目并进紧随的回答"
    );
    assert_eq!(first.tool_calls[0].name, "read_file");
    assert!(first.tool_calls[0].is_error);
    assert_eq!(
        first.tool_calls[0].output.as_deref(),
        Some("File not found: src/QrScanner.test.tsx")
    );
    assert_eq!(t2.mainline[2].tool_calls[0].name, "ask_followup_question");
    assert_eq!(
        t2.mainline[3].text, "vitest",
        "追问的回答单独成一条用户消息"
    );
    let write = &t2.mainline[4];
    assert_eq!(write.thinking.as_deref(), Some("写一个最小的卸载测试"));
    assert!(write.tool_calls[0]
        .output
        .as_deref()
        .unwrap()
        .contains("wrote 1 file"));
    assert!(
        !t2.mainline
            .iter()
            .any(|m| m.role == Role::User && m.text.contains("not a user reply")),
        "别的工具结果里出现 <answer> 不算用户的话"
    );
    assert_eq!(
        t2.mainline[5].text, "测试已添加,vitest 跑通。",
        "attempt_completion 的 result 是正文"
    );
    assert!(t2.mainline[5].tool_calls.is_empty());
    // 完成后带截图的反馈:发起它的调用已转成正文,图归用户消息
    assert_eq!(t2.mainline[6].text, "截图里按钮错位了");
    assert_eq!(t2.mainline[6].images.len(), 1);
    assert!(t2.mainline[7].text.starts_with("[ERROR]"));

    // T3:T2 派出去的子任务,带一条上下文压缩的摘要
    let t3 = legacy
        .parse_transcript(&kilo_task_ref(&env.kilo_tasks, KILO_T3))
        .unwrap();
    assert_eq!(
        roles_kinds(&t3.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
            (Role::User, MessageKind::Text),
        ]
    );
    assert_eq!(t3.mainline[3].text, "再跑一遍");
    assert!(legacy.manages_parent_links() && legacy.parent_links_in_child());
    let links = legacy.parent_links().expect("任务目录读得出来");
    assert!(
        links.contains(&(legacy_task_key(KILO_T3), legacy_task_key(KILO_T2))),
        "{links:?}"
    );
    // 子任务是 agent 用 new_task 派出去的,Insights 不算它
    let spawned = |id: &str| {
        legacy
            .parse_session(&kilo_task_ref(&env.kilo_tasks, id))
            .unwrap()
            .meta
            .spawned
    };
    assert!(spawned(KILO_T3));
    assert!(!spawned(KILO_T2));

    // 装在 Cursor 里的旧版:via 写的是 Cursor
    let r7 = kilo_task_ref(&env.kilo_cursor_tasks, "cursor-task-0007");
    assert_eq!(
        legacy.parse_session(&r7).unwrap().meta.source.as_deref(),
        Some("Cursor")
    );

    // 不进文件监听(任务目录里有整份 checkpoints 影子仓库);file_ref 只认正文文件
    assert!(legacy.watch_paths().is_empty());
    assert!(legacy
        .file_ref(
            &env.kilo_tasks
                .join(KILO_T2)
                .join("api_conversation_history.json")
        )
        .is_some());
    for other in ["history_item.json", "ui_messages.json"] {
        assert!(legacy
            .file_ref(&env.kilo_tasks.join(KILO_T2).join(other))
            .is_none());
    }
    // 删除:整个任务目录进废纸篓
    assert_eq!(
        legacy.session_paths(&p1.meta),
        vec![env.kilo_tasks.join(KILO_T1).to_string_lossy().to_string()]
    );
}

/// 索引读不出来(state.vscdb 坏了、也没有 _index.json)不等于父子关系都解除了:只记在
/// 索引里的关系那一刻是"不知道",快照整份交 None,库里的关系原样留着
#[test]
fn kilo_unreadable_index_leaves_parent_links_unknown() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    let storage = dir.path().join("Code").join("User").join("globalStorage");
    let tasks = storage.join("kilocode.kilo-code").join("tasks");
    // 子任务的关系只在 globalState 的 taskHistory 里(没有 history_item.json)
    common::copy_tree(&env.kilo_tasks.join(KILO_T3), &tasks.join(KILO_T3));
    fs::remove_file(tasks.join(KILO_T3).join("history_item.json")).unwrap();
    fs::write(storage.join("state.vscdb"), b"not a sqlite database").unwrap();
    let legacy = KiloLegacyAdapter::new().with_custom_root(tasks.clone());
    assert_eq!(legacy.parent_links(), None);
    // 会话照常列出(元数据退到从正文推)
    assert_eq!(legacy.list_session_files().unwrap().len(), 1);
}

/// 缺 history_item.json 的老任务,标题等元数据来自索引:索引里那一条变了,任务的
/// mtime / size 跟着变,增量扫描才会重解析(否则一直停在旧标题上)
#[test]
fn kilo_index_changes_mark_tasks_dirty() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    let tasks = dir.path().join("tasks");
    common::copy_tree(&env.kilo_tasks.join(KILO_T1), &tasks.join(KILO_T1));
    let index = |title: &str| {
        let entry = serde_json::json!({ "entries": [{ "id": KILO_T1, "ts": 1736400006000_i64, "task": title }] });
        fs::write(tasks.join("_index.json"), entry.to_string()).unwrap();
    };
    let legacy = KiloLegacyAdapter::new().with_custom_root(tasks.clone());
    let fingerprint = || {
        let r = legacy.list_session_files().unwrap().pop().unwrap();
        (r.mtime_ms, r.size)
    };
    index("old title");
    let before = fingerprint();
    index("a renamed title");
    touch_forward(&tasks.join("_index.json"), 5);
    assert_ne!(fingerprint(), before);
    let p = legacy
        .parse_session(&legacy.list_session_files().unwrap().pop().unwrap())
        .unwrap();
    assert_eq!(p.meta.title, "a renamed title");
}

/// 自定义 location 与远程挂载点按路径形状挑实例(`claims_custom_root`):扩展的任务目录
/// 归旧版实例,其余归 kilo.db 那个
#[test]
fn kilo_custom_roots_route_by_shape() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    let ext = env.kilo_tasks.parent().unwrap().to_path_buf();
    let data = env.kilo_db.parent().unwrap().to_path_buf();
    // 自定义实例追加在 roster 末尾
    let custom = |picked: &Path| {
        wake_core::adapters::create_adapters_with(&[(AgentId::Kilo, picked.to_path_buf())], &[])
            .pop()
            .expect("自定义实例")
    };
    // 旧版:选中任务目录、扩展目录、globalStorage 都认
    for picked in [
        env.kilo_tasks.clone(),
        ext.clone(),
        ext.parent().unwrap().to_path_buf(),
    ] {
        assert_eq!(
            custom(&picked).data_roots(),
            vec![env.kilo_tasks.clone()],
            "{picked:?}"
        );
    }
    // 新版:库文件、库所在目录、XDG data 根;认不出形状的也交给它
    let nowhere = dir.path().join("nowhere");
    for (picked, db) in [
        (env.kilo_db.clone(), env.kilo_db.clone()),
        (data.clone(), env.kilo_db.clone()),
        (data.parent().unwrap().to_path_buf(), env.kilo_db.clone()),
        (nowhere.clone(), nowhere.join("kilo.db")),
    ] {
        assert_eq!(custom(&picked).data_roots(), vec![db], "{picked:?}");
    }
    // 远程挂载点:同步前目录还不存在,按扩展 id 定形,挂的是旧版实例
    let cache = dir.path().join("remotes").join("devbox");
    let remote = wake_core::adapters::remote::create_remote_adapters(
        &wake_core::adapters::create_adapters(),
        "devbox",
        &cache,
    )
    .into_iter()
    .find(|a| a.agent() == AgentId::Kilo)
    .expect("Kilo 的远程实例");
    let mount = cache.join(".vscode-server/data/User/globalStorage/kilocode.kilo-code");
    assert_eq!(remote.data_roots(), vec![mount.join("tasks")]);

    // 自定义的旧版实例照样读得出会话;编辑器按路径认,认不出就没有 via
    let legacy = custom(&env.kilo_tasks);
    assert_eq!(legacy.list_session_files().unwrap().len(), 4);
    let p = legacy
        .parse_session(&kilo_task_ref(&env.kilo_tasks, KILO_T1))
        .unwrap();
    assert_eq!(p.meta.source.as_deref(), Some("VS Code"));
    assert_eq!(p.meta.title, "修复二维码扫描的内存泄漏", "索引照样找得到");
    let backup = dir.path().join("backup").join("tasks");
    common::copy_tree(&env.kilo_tasks.join(KILO_T2), &backup.join(KILO_T2));
    let p = custom(&backup)
        .parse_session(&kilo_task_ref(&backup, KILO_T2))
        .unwrap();
    assert_eq!(p.meta.source, None);
}

#[test]
fn kilo_two_sources_remove_and_route_independently() {
    let env = setup();
    let roster = wake_core::adapters::create_adapters();
    let kilos: Vec<&Box<dyn AgentAdapter>> = roster
        .iter()
        .filter(|a| a.agent() == AgentId::Kilo)
        .collect();
    assert_eq!(kilos.len(), 2, "Kilo 应有新版库与旧版任务目录两个数据源");
    let (db, legacy) = (kilos[0], kilos[1]);
    assert_eq!(
        db.data_roots(),
        vec![env.kilo_db.clone()],
        "kilo.db 在前:认不出形状的自定义 location 交给它"
    );
    // 导入过 kilo.db 的旧任务两边同 key,kilo.db 那份胜出(端到端见 scanner_finale)
    let migrated = migrated_session_id("migrated-task-0004");
    let db_copy = format!("{}#{migrated}", env.kilo_db.display());
    let legacy_copy = env
        .kilo_tasks
        .join("migrated-task-0004")
        .join("api_conversation_history.json");
    assert!(db.dedup_rank(&db_copy) < legacy.dedup_rank(&legacy_copy.to_string_lossy()));
    for a in &kilos {
        assert!(a.supports_individual_root_removal());
    }
    // 移除 kilo.db:旧版实例的根原样;移除 VS Code 那条:Cursor 那条留着
    assert!(db
        .excluding_data_roots(std::slice::from_ref(&env.kilo_db))
        .unwrap()
        .data_roots()
        .is_empty());
    assert_eq!(
        legacy
            .excluding_data_roots(std::slice::from_ref(&env.kilo_db))
            .unwrap()
            .data_roots(),
        legacy.data_roots()
    );
    assert_eq!(
        legacy
            .excluding_data_roots(std::slice::from_ref(&env.kilo_tasks))
            .unwrap()
            .data_roots(),
        vec![env.kilo_cursor_tasks.clone()]
    );
    // 路由:任务文件归旧版实例(删除时交出的是任务目录),虚拟路径归库实例
    let owner =
        wake_core::adapters::adapter_for(&roster, AgentId::Kilo, &legacy_copy.to_string_lossy())
            .expect("任务文件必须有实例认领");
    assert_eq!(owner.data_roots(), legacy.data_roots());
    let owner = wake_core::adapters::adapter_for(&roster, AgentId::Kilo, &db_copy)
        .expect("库的虚拟路径必须有实例认领");
    assert_eq!(owner.data_roots(), vec![env.kilo_db.clone()]);
}

#[test]
fn hermes_parse_contract() {
    let env = setup();
    let adapter = HermesAdapter::new();
    // 枚举:tool 内部会话与零消息会话不列
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("hermes list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["hs-0001", "hs-0002", "hs-0005"]);
    // /branch 分支挂到父会话下(parent_session_id),不当顶层
    assert!(adapter.manages_parent_links());
    assert_eq!(
        adapter.parent_links().unwrap(),
        vec![("hermes:hs-0005".to_string(), "hermes:hs-0001".to_string())]
    );

    let r = db_ref(AgentId::Hermes, &env.hermes_db, "hs-0001");
    let s = adapter.parse_session(&r).expect("hermes parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("hermes parse_transcript");
    assert_eq!(s.meta.key, "hermes:hs-0001");
    assert_eq!(s.meta.title, "Hermes QR fix"); // 库内标题优先
    assert_eq!(s.meta.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(s.meta.tokens_used, Some(450));
    // 会话级的合计,类别分得出
    assert_usage(&s, &["- - in=300 out=50 r=100"]);
    assert_eq!(s.meta.source.as_deref(), Some("CLI")); // 库里记 cli
    assert_eq!(s.meta.project_path, ""); // 库里没有 cwd
    assert_eq!(s.meta.created_at, ms("2026-08-08T07:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-08T07:02:00Z"));
    assert_eq!(s.meta.message_count, 3);
    assert!(s.meta.file_path.ends_with("#hs-0001"));
    // assistant(tool_calls)→ tool → assistant(text) 合并成一条
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
        ]
    );
    let a = &t.mainline[1];
    assert_eq!(a.text, "是依赖数组问题,我给出了修复补丁。");
    assert_eq!(a.thinking.as_deref(), Some("先读一下组件源码"));
    assert_eq!(a.timestamp, Some(ms("2026-08-08T07:00:08Z")));
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "read_file");
    // arguments 是 JSON 字符串,解开后预览才有路径
    assert!(a.tool_calls[0].input_preview.contains("QrScanner"));
    assert_eq!(
        a.tool_calls[0].output.as_deref(),
        Some("useEffect(() => watch())")
    );
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );

    // 无标题 → 首条用户消息;telegram 启动面成徽章;精简形状 tool_calls 无 id
    // 按 tool_name 顺位回填;多模态 content 数组只取文本(图片退占位)
    let r2 = db_ref(AgentId::Hermes, &env.hermes_db, "hs-0002");
    let s2 = adapter.parse_session(&r2).expect("hermes fallback parse");
    let t2 = adapter
        .parse_transcript(&r2)
        .expect("hermes fallback transcript");
    assert_eq!(s2.meta.title, "无标题会话的兜底标题应取这句");
    assert_eq!(s2.meta.source.as_deref(), Some("telegram"));
    assert_eq!(s2.meta.tokens_used, None);
    assert_eq!(s2.meta.updated_at, ms("2026-08-08T08:00:08Z")); // 无 ended_at 取末条消息
    let a2 = &t2.mainline[1];
    assert_eq!(a2.tool_calls.len(), 1);
    assert_eq!(a2.tool_calls[0].name, "terminal");
    assert_eq!(a2.tool_calls[0].output.as_deref(), Some("README.md"));
    assert_eq!(a2.text, "好的。");

    // 自定义 location:选 Hermes home(连同 profiles/*)或库文件本身都认。在私有目录里搭
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join(".hermes");
    let main_db = home.join("state.db");
    let profile_db = home.join("profiles").join("coder").join("state.db");
    for db in [&main_db, &profile_db] {
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        common::build_hermes_db(db);
    }
    let rooted = HermesAdapter::new().with_custom_root(home.clone());
    assert_eq!(
        rooted.data_roots(),
        vec![main_db.clone(), profile_db.clone()]
    );
    let direct = HermesAdapter::new().with_custom_root(main_db.clone());
    assert_eq!(direct.data_roots(), vec![main_db.clone()]);
    // resume 必须带所属档案:主库 = default,profiles/<name> = name(虚拟路径同样认)
    use wake_core::adapters::hermes::profile_of;
    assert_eq!(
        profile_of(&format!("{}#hs-0001", main_db.display())),
        "default"
    );
    assert_eq!(
        profile_of(&format!("{}#hs-0001", profile_db.display())),
        "coder"
    );
}

/// 没被新版 Hermes 迁移过的库(schema v2:无 title、无 cache/reasoning 列、
/// messages 无 reasoning)必须照常枚举与解析,不能整家消失
#[test]
fn hermes_legacy_schema_still_parses() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE sessions (
            id TEXT PRIMARY KEY, source TEXT NOT NULL, model TEXT, parent_session_id TEXT,
            started_at REAL NOT NULL, ended_at REAL, message_count INTEGER DEFAULT 0,
            input_tokens INTEGER DEFAULT 0, output_tokens INTEGER DEFAULT 0
        );
        CREATE TABLE messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL,
            content TEXT, tool_call_id TEXT, tool_calls TEXT, tool_name TEXT,
            timestamp REAL NOT NULL, finish_reason TEXT
        );
        INSERT INTO sessions VALUES ('old-1', 'cli', 'gpt-5.4', NULL, 1786172400.0, NULL, 2, 10, 5);
        INSERT INTO messages (session_id, role, content, timestamp) VALUES
            ('old-1', 'user', '老库里的会话', 1786172401.0),
            ('old-1', 'assistant', '仍要能解析', 1786172402.0);
        "#,
    )
    .unwrap();
    drop(conn);
    let adapter = HermesAdapter::new().with_custom_root(db.clone());
    let refs = adapter.list_session_files().expect("legacy list");
    assert_eq!(refs.len(), 1);
    let s = adapter.parse_session(&refs[0]).expect("legacy parse");
    assert_eq!(s.meta.title, "老库里的会话");
    assert_eq!(s.meta.tokens_used, Some(15));
    assert_eq!(s.meta.message_count, 2);
    assert!(!s.meta.spawned, "没有 model_config 列就认不出委派");
}

/// 委派出去的子代理(model_config 带 `_delegate_from`,上游 delegate_tool 写)是 agent 派出去的,
/// Insights 不算;/branch 带的是 `_branched_from`,压缩续段只有 parent_session_id,都是用户自己
/// 的对话。model_config 写坏了也不能让整家读不出来
#[test]
fn hermes_delegated_sessions_are_spawned() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    common::build_hermes_db(&db);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"
        UPDATE sessions SET model_config = '{"_branched_from":"hs-0001"}' WHERE id = 'hs-0005';
        INSERT INTO sessions (id, source, model, model_config, started_at, ended_at,
                              message_count, parent_session_id) VALUES
            ('hs-0006', 'cli', 'gpt-5.4', '{"_delegate_from":"hs-0001"}', 1786176400.0,
             1786176401.0, 1, 'hs-0001'),
            ('hs-0007', 'cli', 'gpt-5.4', 'not json', 1786176500.0, 1786176501.0, 1, NULL);
        INSERT INTO messages (session_id, role, content, timestamp) VALUES
            ('hs-0006', 'user', 'delegated by hs-0001', 1786176400.5),
            ('hs-0007', 'user', 'model_config is broken', 1786176500.5);
        "#,
    )
    .unwrap();
    drop(conn);

    let adapter = HermesAdapter::new().with_custom_root(db);
    assert_eq!(spawned_ids(adapter.as_ref()), ["hs-0006"]);
    assert!(sorted_links(adapter.as_ref()).contains(&edge("hermes:hs-0006", "hermes:hs-0001")));
}

#[test]
fn openclaw_parse_contract() {
    let env = setup();
    let adapter = OpenclawAdapter::new();
    // 枚举:库里的活跃窗口 + reset 前旧窗口 + 旧版 jsonl,子代理(spawned_by /
    // sessions.json 的 spawnedBy)照列;checkpoint 快照不列
    let mut ids: Vec<String> = adapter
        .list_session_files()
        .expect("openclaw list")
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        vec![
            "cccccccc-aaaa-bbbb-cccc-000000000017",
            "claw-0001",
            "claw-0002",
            "claw-0003",
            "claw-0004",
            "claw-0005",
            "dddddddd-aaaa-bbbb-cccc-000000000018"
        ]
    );
    // 只记了父会话的键 agent:main:main 的:库里的 claw-0002 挑那个键在它创建时用着的窗口,
    // 落在 reset 之后的 claw-0001;旧版的子代理取那个键眼下那一条(旧版那份)。claw-0004 记了
    // 确切的父会话,哪怕按时间该是 claw-0001 也挂到它记的 claw-0003;claw-0005 是同一个键
    // 复用之前的旧窗口,条目里那个确切的父会话不归它,按它自己那一行的键挂到 claw-0001
    assert_eq!(
        sorted_links(&adapter),
        vec![
            edge("openclaw:claw-0002", "openclaw:claw-0001"),
            edge("openclaw:claw-0004", "openclaw:claw-0003"),
            edge("openclaw:claw-0005", "openclaw:claw-0001"),
            edge(
                "openclaw:dddddddd-aaaa-bbbb-cccc-000000000018",
                "openclaw:cccccccc-aaaa-bbbb-cccc-000000000017"
            ),
        ]
    );
    // 派生出来的子代理(库里窗口的 spawned_by、旧版条目的 spawnedBy)Insights 不算
    assert_eq!(
        spawned_ids(&adapter),
        vec![
            "claw-0002",
            "claw-0004",
            "claw-0005",
            "dddddddd-aaaa-bbbb-cccc-000000000018"
        ]
    );

    // —— 现版 SQLite:active_events 给出可见分支,死分支 a2-dead 不出现
    let r = db_ref(AgentId::Openclaw, &env.openclaw_db, "claw-0001");
    let s = adapter.parse_session(&r).expect("openclaw parse_session");
    let t = adapter
        .parse_transcript(&r)
        .expect("openclaw parse_transcript");
    assert_eq!(s.meta.key, "openclaw:claw-0001");
    assert_eq!(s.meta.title, "Node label"); // 无 session_info 时取 node label
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx"); // header cwd
    assert_eq!(s.meta.model.as_deref(), Some("claude-opus-5"));
    assert_eq!(s.meta.tokens_used, Some(7100 + 7300)); // 活跃分支两次调用之和
    assert_eq!(t.meta.tokens_used, s.meta.tokens_used);
    assert_usage(
        &s,
        &[
            "2026-08-08T09:00:08Z claude-opus-5 in=100 out=20 rest=6980",
            "2026-08-08T09:00:12Z claude-opus-5 in=200 out=30 rest=7070",
        ],
    );
    assert_eq!(s.meta.source.as_deref(), Some("telegram"));
    assert_eq!(s.meta.created_at, ms("2026-08-08T09:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-08T09:00:30Z"));
    assert_eq!(s.meta.message_count, 3);
    assert_eq!(s.unknown_line_count, 0);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Text),
        ]
    );
    let a = &t.mainline[1];
    assert_eq!(a.text, "找到泄漏点,已补清理回调。");
    assert_eq!(a.tool_calls.len(), 1);
    assert_eq!(a.tool_calls[0].name, "exec");
    assert!(a.tool_calls[0].is_error);
    assert!(a.tool_calls[0]
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("QrScanner"));
    assert_eq!(
        s.units.iter().map(|u| u.seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );

    // 旧窗口:无 active_events 退回树回溯;node 的 totalTokens 不归它
    let r3 = db_ref(AgentId::Openclaw, &env.openclaw_db, "claw-0003");
    let s3 = adapter.parse_session(&r3).expect("openclaw old window");
    assert_eq!(s3.meta.title, "Node label");
    assert_eq!(s3.meta.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(s3.meta.tokens_used, None);
    assert_eq!(s3.meta.source.as_deref(), Some("CLI")); // channel 记 cli
    assert_eq!(s3.meta.message_count, 2);

    // —— 旧版 jsonl:file_ref 只认 agents/<id>/sessions/ 下的活转录
    let legacy = openclaw_legacy_ref(env);
    let path = Path::new(&legacy.file_path);
    let by_ref = adapter.file_ref(path).expect("openclaw file_ref");
    assert_eq!(by_ref.native_id, "cccccccc-aaaa-bbbb-cccc-000000000017");
    let checkpoint = path.with_file_name("cccccccc-aaaa-bbbb-cccc-000000000017.checkpoint.1.jsonl");
    assert!(adapter.file_ref(&checkpoint).is_none());
    assert!(adapter
        .file_ref(&path.parent().unwrap().join("sessions.json"))
        .is_none());

    let s = adapter
        .parse_session(&legacy)
        .expect("openclaw legacy parse_session");
    let t = adapter
        .parse_transcript(&legacy)
        .expect("openclaw legacy parse_transcript");
    assert_eq!(s.meta.title, "OpenClaw QR cleanup"); // session_info 压过 sessions.json 的 label
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(s.meta.model.as_deref(), Some("claude-opus-5"));
    assert_eq!(s.meta.tokens_used, Some(5100 + 5200));
    assert_eq!(t.meta.tokens_used, s.meta.tokens_used);
    assert_eq!(s.meta.created_at, ms("2026-08-07T09:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-08-07T09:00:30Z"));
    // wibble-entry 是叶:回溯经 u3→c1→a2→r1→a1→u2→u1→i1→m1,死分支 a2-dead 不在链上;
    // 未知类型计 1
    assert_eq!(s.unknown_line_count, 1);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta), // runtimeContextCarrier
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::CompactSummary),
            (Role::User, MessageKind::Text),
        ]
    );
    assert_eq!(s.meta.message_count, 3);
    let a = &t.mainline[2];
    assert_eq!(a.text, "找到泄漏点,已补清理回调。");
    assert_eq!(a.thinking.as_deref(), Some("先搜一下 useEffect"));
    assert_eq!(a.tool_calls.len(), 1);
    assert!(!a.tool_calls[0].is_error);
    assert!(t.mainline[3].text.contains("useEffect 泄漏"));

    // OpenClaw 没有 resume 形制:详情页不该给任何 Open In 目标
    assert!(wake_core::services::terminal::resume_targets(&[], &s.meta).is_empty());

    // 自定义 location:状态目录、agents 目录都整形到 agents 层
    let state = env
        .openclaw_db
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let agents = state.join("agents");
    assert_eq!(
        OpenclawAdapter::new()
            .with_custom_root(state.to_path_buf())
            .data_roots(),
        vec![agents.clone()]
    );
    assert_eq!(
        OpenclawAdapter::new()
            .with_custom_root(agents.clone())
            .data_roots(),
        vec![agents]
    );
}

// ---------------------------------------------------------------- quickMeta 合并

fn mk_meta(agent: AgentId, key: &str, id: &str, title: &str, source: Option<&str>) -> SessionMeta {
    SessionMeta {
        id: id.to_string(),
        agent,
        project_path: "/Users/tester/Github/wakefx".to_string(),
        project_name: "wakefx".to_string(),
        file_path: "/dev/null".to_string(),
        created_at: 1,
        updated_at: 2,
        message_count: 0,
        size_bytes: 0,
        source: source.map(String::from),
        ..common::meta(key, title)
    }
}

#[test]
fn merge_quick_meta_default_vs_codex_override() {
    setup();

    // 默认实现(以 Claude 为代表):parsed 为准,quick 只补 source/model/tokens 缺口
    let claude = ClaudeAdapter::new();
    let parsed = mk_meta(
        AgentId::ClaudeCode,
        "claude-code:p",
        "p",
        "解析出来的标题",
        None,
    );
    let mut quick = mk_meta(
        AgentId::ClaudeCode,
        "claude-code:q",
        "q",
        "手动改名",
        Some("state"),
    );
    quick.model = Some("model-q".to_string());
    quick.tokens_used = Some(7);
    let merged = claude.merge_quick_meta(parsed, &quick);
    assert_eq!(merged.title, "解析出来的标题"); // 标题不被 quick 覆盖
    assert_eq!(merged.key, "claude-code:p"); // key/id 也不动
    assert_eq!(merged.id, "p");
    assert_eq!(merged.source.as_deref(), Some("state")); // None 才补
    assert_eq!(merged.model.as_deref(), Some("model-q"));
    assert_eq!(merged.tokens_used, Some(7));
    // parsed 已有 source 时 quick 不覆盖
    let parsed = mk_meta(AgentId::ClaudeCode, "claude-code:p", "p", "t", Some("CLI"));
    let merged = claude.merge_quick_meta(parsed, &quick);
    assert_eq!(merged.source.as_deref(), Some("CLI"));

    // Codex 覆写:state DB 的 title 是用户手动命名,压过解析标题;key/id 以
    // state 的线程 id 为准;source 相反(rollout originator 更精确,quick 只兜底)
    let codex = CodexAdapter::new();
    let parsed = mk_meta(
        AgentId::Codex,
        "codex:file-uuid",
        "file-uuid",
        "首条消息推导标题",
        Some("IDE extension"),
    );
    let mut quick = mk_meta(
        AgentId::Codex,
        "codex:thread-1",
        "thread-1",
        "用户手动命名",
        Some("vscode"),
    );
    quick.model = Some("gpt-5.2".to_string());
    quick.tokens_used = Some(999);
    let merged = codex.merge_quick_meta(parsed, &quick);
    assert_eq!(merged.title, "用户手动命名");
    assert_eq!(merged.key, "codex:thread-1");
    assert_eq!(merged.id, "thread-1");
    assert_eq!(merged.source.as_deref(), Some("IDE extension")); // parsed 优先
    assert_eq!(merged.model.as_deref(), Some("gpt-5.2")); // None 才补
    assert_eq!(merged.tokens_used, Some(999));

    // UNTITLED 守卫:quick 的占位标题不得覆盖解析标题,但 key/id 仍取 state
    let parsed = mk_meta(
        AgentId::Codex,
        "codex:file-uuid",
        "file-uuid",
        "首条消息推导标题",
        None,
    );
    let quick = mk_meta(
        AgentId::Codex,
        "codex:thread-1",
        "thread-1",
        UNTITLED,
        Some("vscode"),
    );
    let merged = codex.merge_quick_meta(parsed, &quick);
    assert_eq!(merged.title, "首条消息推导标题");
    assert_eq!(merged.id, "thread-1");
    assert_eq!(merged.source.as_deref(), Some("vscode")); // parsed 无 source 时兜底

    // 空标题同样不覆盖
    let parsed = mk_meta(
        AgentId::Codex,
        "codex:file-uuid",
        "file-uuid",
        "首条消息推导标题",
        None,
    );
    let quick = mk_meta(AgentId::Codex, "codex:thread-1", "thread-1", "", None);
    let merged = codex.merge_quick_meta(parsed, &quick);
    assert_eq!(merged.title, "首条消息推导标题");
}

// ---------------------------------------------------------------- 自定义 location

/// with_custom_root 契约(不变量 8 配套):agent 不变、数据根全部落在自定义
/// 目录之下(侧档也必须相对它派生,但侧档不在 data_roots,无法在此直接断言)、
/// 缺根照旧降级为 Ok(空)
#[test]
fn with_custom_root_contract() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let custom = dir.path().join("somewhere-else");
    for base in wake_core::adapters::create_adapters() {
        let inst = base.with_custom_root(custom.clone());
        assert_eq!(
            inst.agent(),
            base.agent(),
            "{:?}: 自定义实例换了 agent",
            base.agent()
        );
        let roots = inst.data_roots();
        assert!(!roots.is_empty(), "{:?}: 自定义实例无数据根", base.agent());
        for r in &roots {
            assert!(
                r.starts_with(&custom),
                "{:?}: 数据根 {} 溢出自定义目录 {}",
                base.agent(),
                r.display(),
                custom.display()
            );
        }
        let refs = inst
            .list_session_files()
            .unwrap_or_else(|e| panic!("{:?}: 缺根必须 Ok(空) 降级,却 Err: {e}", base.agent()));
        assert!(refs.is_empty(), "{:?}: 空目录读出了会话", base.agent());
    }

    // codex 的"直接选中 rollout 日期树"分支:顶层有 YYYY 目录时,dir 本身
    // 即 sessions 根(用户常会选中 sessions 目录本体)
    let tree = dir.path().join("codex-sessions-copy");
    fs::create_dir_all(tree.join("2026")).unwrap();
    let inst = CodexAdapter::new().with_custom_root(tree.clone());
    assert!(
        inst.data_roots().contains(&tree),
        "codex 未把 rollout 树本体当 sessions 根: {:?}",
        inst.data_roots()
    );
}

/// AgentId::ALL 是侧栏/面板/表单下拉共用的顺序事实源:必须与枚举声明序
/// (= Ord,用户 2026-08-20 钉的展示序)严格一致,且与 roster 的 agent 集合
/// 等同——第十五家漏进任何一份名单,在这里爆而不是静默从下拉里消失
#[test]
fn agent_id_all_matches_ord_and_roster() {
    setup();
    assert!(
        AgentId::ALL.windows(2).all(|w| w[0] < w[1]),
        "ALL 未按声明序(Ord)排列"
    );
    let mut roster: Vec<AgentId> = wake_core::adapters::create_adapters()
        .iter()
        .map(|a| a.agent())
        .collect();
    roster.sort();
    // 一家可以有多个数据源(Cursor 的 CLI + IDE),集合比较前先去重——
    // 这里要卡的是"某家整个漏出 roster 或漏出 ALL",不是实例个数
    roster.dedup();
    let mut all = AgentId::ALL.to_vec();
    all.sort();
    assert_eq!(all, roster, "ALL 与 roster 的 agent 集合不一致");
}

/// 预设 location 的移除 = 压制该家默认实例;该家的自定义实例仍从默认模板
/// 构造、照常在场(编辑预设 = 压默认 + 记自定义,正是这个组合)
#[test]
fn removed_defaults_suppress_instances() {
    setup();
    let roster = wake_core::adapters::create_adapters_with(&[], &[AgentId::ClaudeCode]);
    assert_eq!(roster.len(), DEFAULT_INSTANCES - 1);
    assert!(roster.iter().all(|a| a.agent() != AgentId::ClaudeCode));

    let dir = tempfile::tempdir().unwrap();
    let roster = wake_core::adapters::create_adapters_with(
        &[(AgentId::ClaudeCode, dir.path().to_path_buf())],
        &[AgentId::ClaudeCode],
    );
    let claude: Vec<_> = roster
        .iter()
        .filter(|a| a.agent() == AgentId::ClaudeCode)
        .collect();
    assert_eq!(claude.len(), 1, "默认被压制后应只剩自定义实例");
    assert!(claude[0]
        .data_roots()
        .iter()
        .all(|r| r.starts_with(dir.path())));
}

/// 注入模板出现在 role=user 消息里时归 Meta。fixture 3 是从父会话分出来的
/// **用户**线程(forked_from_id、字符串 source),走得到文件边界——guardian
/// 形态已在 codex_internal_threads_are_excluded_at_the_file_boundary 里覆盖,
/// 这里不能再用一个枚举不到的文件当被测对象
#[test]
fn codex_branch_transcript_injection_is_meta() {
    setup();
    let adapter = CodexAdapter::new();
    let r = codex_branch_ref();
    assert!(
        adapter.file_ref(Path::new(&r.file_path)).is_some(),
        "用户分支线程在文件边界可见"
    );
    let t = adapter
        .parse_transcript(&r)
        .expect("codex branch parse_transcript");

    // 父会话的整段 transcript 被打包成一条 role=user 的消息喂进来,里面含
    // 父会话的 assistant 输出。不识别的话,父会话里 AI 说的话会显示成这个
    // 会话里用户发的
    let injected = t
        .mainline
        .iter()
        .find(|m| {
            m.text
                .starts_with("The following is the Codex agent history")
        })
        .expect("注入的 transcript 应当仍在 mainline 里(只是归 Meta)");
    assert_eq!(injected.kind, MessageKind::Meta);
    assert!(
        injected.text.contains("[2] assistant:"),
        "父会话的 assistant 输出确实躺在这条 role=user 消息里"
    );

    // AGENTS.md 注入同理
    let agents_md = t
        .mainline
        .iter()
        .find(|m| m.text.starts_with("# AGENTS.md instructions"))
        .expect("AGENTS.md 注入");
    assert_eq!(agents_md.kind, MessageKind::Meta);

    // 真实用户输入不受影响
    let real = t
        .mainline
        .iter()
        .find(|m| m.text == "继续")
        .expect("真实用户消息");
    assert_eq!(real.role, Role::User);
    assert_eq!(real.kind, MessageKind::Text);

    // Meta 不进 FTS:注入进来的父会话内容不该被搜索命中
    let s = adapter
        .parse_session(&r)
        .expect("codex branch parse_session");
    assert!(
        !s.units.iter().any(|u| u.text.contains("[2] assistant:")),
        "注入的父会话 transcript 不得进入检索单元"
    );
    // 标题也不能取注入内容
    assert_eq!(s.meta.title, "继续");
}

/// normalize_custom_root(静态分派,不依赖 roster——该家默认被移除时也要
/// 生效):codex 直选 sessions 树或**平铺 archived** 且父目录呈 home 形态时
/// 上提一层(侧档/归档找回,2026-08-24 Codex review);裸拷贝与其他家恒等
#[test]
fn codex_normalize_lifts_sessions_dir_to_home() {
    use wake_core::adapters::normalize_custom_root;
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("codex-home");
    fs::create_dir_all(home.join("sessions").join("2026")).unwrap();
    fs::create_dir_all(home.join("archived_sessions")).unwrap();
    fs::write(
        home.join("archived_sessions").join("rollout-x.jsonl"),
        b"{}",
    )
    .unwrap();
    fs::write(home.join("state_5.sqlite"), b"x").unwrap();
    assert_eq!(
        normalize_custom_root(AgentId::Codex, home.join("sessions")),
        home
    );
    assert_eq!(
        normalize_custom_root(AgentId::Codex, home.join("archived_sessions")),
        home,
        "平铺 archived 目录也应上提到 home"
    );

    let bare = tmp.path().join("codex-copy");
    fs::create_dir_all(bare.join("2026")).unwrap();
    assert_eq!(
        normalize_custom_root(AgentId::Codex, bare.clone()),
        bare,
        "裸树不上提"
    );

    // 空的真实 sessions 目录(表单允许空路径):凭目录名 + 父级独立证据上提
    let home2 = tmp.path().join("codex-home-2");
    fs::create_dir_all(home2.join("sessions")).unwrap();
    fs::write(home2.join("state_5.sqlite"), b"x").unwrap();
    assert_eq!(
        normalize_custom_root(AgentId::Codex, home2.join("sessions")),
        home2,
        "空 sessions 目录也应上提"
    );
    // 孤立的空 sessions 目录(父级无任何 home 证据)保持原样
    let lone = tmp.path().join("lone");
    fs::create_dir_all(lone.join("sessions")).unwrap();
    assert_eq!(
        normalize_custom_root(AgentId::Codex, lone.join("sessions")),
        lone.join("sessions")
    );

    let d = tmp.path().join("whatever");
    assert_eq!(
        normalize_custom_root(AgentId::ClaudeCode, d.clone()),
        d,
        "无覆写的家恒等"
    );
}

/// create_adapters_for:roster 必须吃索引库里的 location 配置——scan CLI 曾用
/// 默认 roster 对配置过的库跑扫描,把自定义根会话当"已删"整批清掉
/// (2026-08-24 Codex review)
#[test]
fn create_adapters_for_honors_store_config() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let store = wake_core::db::Store::open(&dir.path().join("t.db")).unwrap();
    store
        .add_custom_root("claude-code", "/tmp/claude-backup")
        .unwrap();
    store.add_removed_default("codex").unwrap();
    let roster = wake_core::adapters::create_adapters_for(&store);
    assert!(
        roster.iter().all(|a| a.agent() != AgentId::Codex),
        "被移除的预设仍在 roster"
    );
    assert_eq!(
        roster
            .iter()
            .filter(|a| a.agent() == AgentId::ClaudeCode)
            .count(),
        2,
        "自定义 location 未生效"
    );
}

/// location 开关按真实数据根过滤 active roster，但管理快照必须保留停用行。
/// Codex 的 sessions/archived 来自同一 adapter，验证两行可以独立控制。
#[test]
fn disabled_location_stays_configured_but_leaves_active_roster() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let store = wake_core::db::Store::open(&dir.path().join("t.db")).unwrap();
    let codex_home = dir.path().join("codex-copy");
    let sessions = codex_home.join("sessions");
    let archived = codex_home.join("archived_sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&archived).unwrap();
    store
        .add_custom_root("codex", codex_home.to_str().unwrap())
        .unwrap();
    store
        .set_location_enabled("codex", sessions.to_str().unwrap(), false)
        .unwrap();

    let roster = wake_core::adapters::create_adapter_roster_for(&store);
    assert!(roster.locations.iter().any(|location| {
        location.agent == AgentId::Codex && location.path == sessions && !location.enabled
    }));
    assert!(roster.locations.iter().any(|location| {
        location.agent == AgentId::Codex && location.path == archived && location.enabled
    }));
    let active_roots: Vec<_> = roster
        .active
        .iter()
        .filter(|adapter| adapter.agent() == AgentId::Codex)
        .flat_map(|adapter| adapter.data_roots())
        .collect();
    assert!(!active_roots.contains(&sessions), "停用根仍进入扫描 roster");
    assert!(
        active_roots.contains(&archived),
        "同一 location 的另一根被误关"
    );
}

/// path_owns 的边界字典:分隔符边界(sessions-old 不属 sessions)、SQLite
/// 虚拟路径的 '#'、文件系统根 "/"(strip_prefix 剥掉的正是分隔符,通用分支
/// 会全判界外——2026-08-24 Codex review)
#[test]
fn path_owns_boundaries() {
    use wake_core::adapters::path_owns;
    assert!(path_owns("/a/sessions", "/a/sessions"));
    assert!(path_owns("/a/sessions", "/a/sessions/x.jsonl"));
    assert!(!path_owns("/a/sessions", "/a/sessions-old/x.jsonl"));
    assert!(path_owns("/a/store.db", "/a/store.db#42"));
    assert!(path_owns("/", "/anything/below"));
    assert!(!path_owns("/b", "/a/x"));
    // 空根不拥有任何东西:通用分支的 strip_prefix("") 会原样返回整条路径
    assert!(!path_owns("", "/a/x"));
}

/// path_owns 的 Windows 形态。**只能在 Windows 上跑**:`is_separator('\\')`
/// 在 Unix 上是 false(反斜杠在那里是合法文件名字符),同一组断言在 Linux
/// 上恒不成立——这也正是下面这个 bug 只在 Windows 上现形的原因。
/// 卡住的是"根判据必须是自身以分隔符收尾":一度用过 `parent().is_none()`,
/// 而 UNC 共享根在 Windows 上恰好 parent 为 None 且**不**以分隔符收尾,
/// 于是退化成裸前缀匹配、把 agents-old 吞进 agents(2026-08-25 review)
#[test]
#[cfg(target_os = "windows")]
fn path_owns_windows_shapes() {
    use wake_core::adapters::path_owns;
    // UNC 共享根:兄弟共享必须判在界外
    assert!(path_owns(r"\\nas\agents", r"\\nas\agents\x.jsonl"));
    assert!(!path_owns(r"\\nas\agents", r"\\nas\agents-old\x.jsonl"));
    // 盘符根以分隔符收尾,一切后代在界内
    assert!(path_owns(r"C:\", r"C:\Users\me\x.jsonl"));
    // 反斜杠边界与 POSIX 同规
    assert!(path_owns(
        r"C:\Users\me\.claude",
        r"C:\Users\me\.claude\p\x.jsonl"
    ));
    assert!(!path_owns(
        r"C:\Users\me\.claude",
        r"C:\Users\me\.claude-old\x.jsonl"
    ));
    // SQLite 虚拟路径
    assert!(path_owns(
        r"C:\Users\me\store.db",
        r"C:\Users\me\store.db#42"
    ));
}

/// 裸 Codex 数据目录按目录名保角色(2026-08-24 Codex review):独立 archived
/// 拷贝的会话保住 archived 标记;空的独立 sessions 目录以自身为数据根,
/// 日后落盘的 rollout 能被发现
#[test]
fn codex_bare_data_dir_keeps_role() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let arch = tmp.path().join("archived_sessions");
    fs::create_dir_all(&arch).unwrap();
    fs::copy(
        fixture("codex/sessions/2026/08/02/rollout-2026-08-02T09-15-00-22222222-aaaa-bbbb-cccc-000000000002.jsonl"),
        arch.join("rollout-2026-08-02T09-15-00-22222222-aaaa-bbbb-cccc-000000000002.jsonl"),
    )
    .unwrap();
    let inst = CodexAdapter::new().with_custom_root(arch.clone());
    let refs = inst.list_session_files().unwrap();
    assert_eq!(refs.len(), 1, "独立 archived 目录应以自身为数据根");
    let parsed = inst.parse_session(&refs[0]).unwrap();
    assert!(parsed.meta.archived, "archived 角色丢失,归档会话被标成活跃");

    let empty_sessions = tmp.path().join("sessions");
    fs::create_dir_all(&empty_sessions).unwrap();
    let inst = CodexAdapter::new().with_custom_root(empty_sessions.clone());
    assert!(
        inst.data_roots().contains(&empty_sessions),
        "空的独立 sessions 目录应以自身为数据根"
    );
}

/// SQLite 型构造器直接给到库文件路径也认(预设行编辑值即库文件,当目录拼
/// 会得到 <db>/<db> 死路径——2026-08-24 Codex review)
#[test]
fn sqlite_custom_root_accepts_db_file() {
    let env = setup();
    let inst = CopilotAdapter::new().with_custom_root(env.copilot_db.clone());
    assert_eq!(inst.data_roots(), vec![env.copilot_db.clone()]);
    let inst = OpencodeAdapter::new().with_custom_root(env.opencode_db.clone());
    assert_eq!(inst.data_roots(), vec![env.opencode_db.clone()]);
    let inst = AntigravityAdapter::new().with_custom_root(env.antigravity_db.clone());
    assert_eq!(inst.data_roots(), vec![env.antigravity_db.clone()]);
}

/// 实例路由(不变量 8 配套):同 agent 多实例时,文件按"拥有其根的实例"
/// 分派(最长前缀 + 分隔符边界),匹配不到根回退默认实例
#[test]
fn adapter_ix_for_routes_to_owning_instance() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let custom = dir.path().to_path_buf();
    let roster =
        wake_core::adapters::create_adapters_with(&[(AgentId::ClaudeCode, custom.clone())], &[]);
    let defaults = DEFAULT_INSTANCES;
    assert_eq!(roster.len(), defaults + 1, "全量默认 + 1 自定义");
    assert_eq!(roster[defaults].agent(), AgentId::ClaudeCode);

    let under = format!("{}/projects/p/x.jsonl", custom.display());
    assert_eq!(
        wake_core::adapters::adapter_ix_for(&roster, AgentId::ClaudeCode, &under),
        Some(defaults),
        "自定义根下的文件应路由到自定义实例"
    );
    // 兄弟目录(裸前缀)不得吸入
    let sibling = format!("{}-old/x.jsonl", custom.display());
    assert_eq!(
        wake_core::adapters::adapter_ix_for(&roster, AgentId::ClaudeCode, &sibling),
        Some(0),
        "边界外路径应回退默认实例"
    );
    assert_eq!(
        wake_core::adapters::adapter_ix_for(&roster, AgentId::Codex, "/nowhere/x.jsonl"),
        Some(1),
        "无根命中回退该 agent 首个实例"
    );
}

/// #83:恢复命令要带的 CODEX_HOME 跟着会话所在的 location 走——另一个 Codex 目录带上它,
/// 只选了 sessions 目录的(没有哪个 CODEX_HOME 装着它)不带。默认实例在测试的假 HOME 下,
/// 不是 Codex 真正的默认目录,路由错到它也会带出一个不对的值
#[test]
fn codex_resume_env_follows_the_owning_location() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let api = dir.path().join(".codex-api");
    let copy = dir.path().join("backup").join("sessions");
    fs::create_dir_all(api.join("sessions")).unwrap();
    fs::create_dir_all(&copy).unwrap();
    let roster = wake_core::adapters::create_adapters_with(
        &[
            (AgentId::Codex, api.clone()),
            (AgentId::Codex, copy.clone()),
        ],
        &[],
    );
    let session = |file: PathBuf| SessionMeta {
        agent: AgentId::Codex,
        file_path: file.to_string_lossy().into_owned(),
        ..common::meta("codex:abc", "")
    };
    let rollout = "rollout-2026-11-24T00-00-00-abc.jsonl";
    assert_eq!(
        wake_core::adapters::resume_env(&roster, &session(api.join("sessions").join(rollout))),
        vec![("CODEX_HOME", api.to_string_lossy().into_owned())]
    );
    assert!(wake_core::adapters::resume_env(&roster, &session(copy.join(rollout))).is_empty());
}

// ---------------------------------------------------------------- 远程装饰器

/// 远程实例 = 各家 with_custom_root(缓存内挂载点) 包 RemoteAdapter。
/// 断言两件事:①挂载点整形在**目录不存在时**也不越界——十四家的数据根
/// 必须全部落在缓存树内,落回真实 home 就会把本地会话错标成远程;
/// ②key/host 在解析出口统一改写,native id 保持纯净(resume 用)。
#[test]
fn remote_adapters_stay_inside_cache_and_rewrite_keys() {
    let env = setup();

    // ① 空缓存目录(尚未同步)——整形判据全走"不存在"分支。
    // 模板由调用方传入(roster 唯一构造点的契约,生产侧同式)
    let templates = wake_core::adapters::create_adapters();
    let empty = tempfile::tempdir().unwrap();
    let adapters =
        wake_core::adapters::remote::create_remote_adapters(&templates, "devbox", empty.path());
    assert_eq!(
        adapters.len(),
        wake_core::remote::REMOTE_LAYOUTS.len(),
        "同步的每一家一个远程实例"
    );
    let cache_prefix = empty.path().to_string_lossy().to_string();
    for adapter in &adapters {
        assert_eq!(adapter.host(), "devbox");
        for root in adapter.data_roots() {
            let root = root.to_string_lossy();
            assert!(
                root.starts_with(&cache_prefix),
                "{:?} 的远程数据根越界: {root}",
                adapter.agent()
            );
        }
        // 缺根必须降级为空枚举,不能 Err 截断整轮扫描(契约同默认实例)
        assert!(adapter
            .list_session_files()
            .expect("degrade to empty")
            .is_empty());
    }

    // ② 假 HOME 本身就是"远程 home 镜像"的形状——直接当缓存用,
    // SQLite 型/侧档型(copilot/opencode/antigravity/kimi/dsh)都有数据
    let home = env._home.path();
    let adapters = wake_core::adapters::remote::create_remote_adapters(&templates, "devbox", home);
    let by_agent = |a: AgentId| {
        adapters
            .iter()
            .find(|x| x.agent() == a)
            .expect("remote instance")
    };

    let copilot = by_agent(AgentId::Copilot);
    let refs = copilot.list_session_files().expect("copilot remote list");
    assert_eq!(refs.len(), 2);
    let r = refs.iter().find(|r| r.native_id == "cop-0001").unwrap();
    let parsed = copilot.parse_session(r).expect("copilot remote parse");
    assert_eq!(parsed.meta.key, "copilot:devbox:cop-0001");
    assert_eq!(parsed.meta.host, "devbox");
    assert_eq!(parsed.meta.id, "cop-0001", "native id 不得带 host 段");

    // dsh 的 file_ref 要读首行(zstd 首帧)——装饰器转发后行为不变,
    // 解析出口再打 host 标
    let dsh = by_agent(AgentId::Dsh);
    let r = dsh
        .file_ref(&env.dsh_log)
        .expect("dsh remote file_ref reads header");
    let parsed = dsh.parse_session(&r).expect("dsh remote parse");
    assert_eq!(parsed.meta.key, "dsh:devbox:dsh-e2e4-0001");
    assert_eq!(parsed.meta.host, "devbox");

    // transcript 出口同样改写(详情页/导出消费)
    let t = dsh.parse_transcript(&r).expect("dsh remote transcript");
    assert_eq!(t.meta.key, "dsh:devbox:dsh-e2e4-0001");

    // opencode 双库经装饰器仍然齐全
    let oc = by_agent(AgentId::Opencode);
    let refs = oc.list_session_files().expect("opencode remote list");
    assert!(refs.iter().any(|r| r.native_id == "oc-0001"));
    assert!(refs.iter().any(|r| r.native_id == "ocnext-0001"));

    // quick_meta 出口(整 map)也要改写——write_meta_only 是第三条写库路径,
    // 漏改写会让远程行先以本地 key 落库、随后被全量解析改名成双行
    if let Some(map) = oc.quick_meta(&refs) {
        for meta in map.values() {
            assert_eq!(meta.host, "devbox");
            assert!(
                meta.key.starts_with("opencode:devbox:"),
                "quick 出口未改写: {}",
                meta.key
            );
        }
    }
}

/// merge_quick_meta 在两个已改写的 meta 间搬运字段:codex 的 key 覆写
/// (state thread-id)经装饰器转发后仍保持远程格式。
#[test]
fn remote_codex_merge_keeps_host_key() {
    setup();
    let cache = tempfile::tempdir().unwrap();
    let templates = wake_core::adapters::create_adapters();
    let adapters =
        wake_core::adapters::remote::create_remote_adapters(&templates, "devbox", cache.path());
    let codex = adapters
        .iter()
        .find(|a| a.agent() == AgentId::Codex)
        .unwrap();

    // 复用 quickMeta 节的 mk_meta,只补远程差异字段
    let mk = |key: &str, id: &str, title: &str| {
        let mut meta = mk_meta(AgentId::Codex, key, id, title, None);
        meta.host = "devbox".to_string();
        meta
    };
    // parse 侧 key 是文件 native id,quick 侧是 state thread-id(可以不同);
    // 两者都已在各自出口带上 host 段
    let parsed = mk("codex:devbox:file-uuid", "file-uuid", "derived title");
    let quick = mk("codex:devbox:thread-1", "thread-1", "user renamed");
    let merged = codex.merge_quick_meta(parsed, &quick);
    assert_eq!(
        merged.key, "codex:devbox:thread-1",
        "state key 优先且保持远程格式"
    );
    assert_eq!(merged.id, "thread-1");
    assert_eq!(merged.title, "user renamed");
    assert_eq!(merged.host, "devbox");
}

/// state DB 的 rollout_path 是**写库那台机器**上的绝对路径(rsync 原样
/// 镜像过来)——远程缓存下必须按 rollout 文件名(时间戳 + uuid,全局唯一)匹配,
/// 否则远程 Codex 的手工标题与 thread-key 全部静默丢失(2026-09-02 review)
#[test]
fn remote_codex_state_matches_despite_foreign_rollout_path() {
    setup();
    let cache = tempfile::tempdir().unwrap();
    let codex_home = cache.path().join(".codex");
    let day = codex_home.join("sessions/2026/09/01");
    fs::create_dir_all(&day).unwrap();
    let uuid = "0199535a-40b3-7ac2-921b-d5de1a3a8e15";
    let file = format!("rollout-2026-09-01T10-00-00-{uuid}.jsonl");
    fs::write(
        day.join(&file),
        b"{\"timestamp\":\"t\",\"type\":\"x\",\"payload\":{}}\n",
    )
    .unwrap();

    let conn = rusqlite::Connection::open(codex_home.join("state_5.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE threads (id TEXT, rollout_path TEXT, cwd TEXT, title TEXT, name TEXT,
         tokens_used INTEGER, archived INTEGER, git_branch TEXT, model TEXT, source TEXT,
         created_at_ms INTEGER, updated_at_ms INTEGER);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads VALUES (?1, ?2, '/work/proj', 'raw', 'Renamed by user',
         5, 0, NULL, NULL, NULL, 1, 2)",
        rusqlite::params![
            uuid,
            format!("/home/alice/.codex/sessions/2026/09/01/{file}")
        ],
    )
    .unwrap();
    drop(conn);

    let templates = wake_core::adapters::create_adapters();
    let adapters =
        wake_core::adapters::remote::create_remote_adapters(&templates, "devbox", cache.path());
    let codex = adapters
        .iter()
        .find(|a| a.agent() == AgentId::Codex)
        .unwrap();
    let refs = codex.list_session_files().unwrap();
    assert_eq!(refs.len(), 1);
    let quick = codex.quick_meta(&refs).expect("state db readable");
    let meta = quick
        .get(&refs[0].file_path)
        .expect("state row must match via remapped rollout_path");
    assert_eq!(meta.title, "Renamed by user", "手工标题不得因路径失配丢失");
    assert_eq!(meta.key, format!("codex:devbox:{uuid}"));
    assert_eq!(meta.host, "devbox");
}

/// roster 组装的真实路径(GUI 与 scan CLI 都走 create_adapter_roster_for):
/// 启用的 host 每家追加一个远程实例到 active 尾部,禁用即整组回落;
/// 远程实例不进 locations 面板快照。
#[test]
fn roster_appends_remote_instances_for_enabled_hosts() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let store = wake_core::db::Store::open(&dir.path().join("roster.db")).unwrap();

    let baseline = wake_core::adapters::create_adapter_roster_for(&store);
    let local_n = baseline.active.len();
    let locations_n = baseline.locations.len();

    store.add_remote_host("devbox").unwrap();
    let roster = wake_core::adapters::create_adapter_roster_for(&store);
    let synced = wake_core::remote::REMOTE_LAYOUTS.len();
    assert_eq!(
        roster.active.len(),
        local_n + synced,
        "同步的每一家一个远程实例"
    );
    assert_eq!(
        roster.locations.len(),
        locations_n,
        "远程实例不进 Session locations 面板"
    );
    let remote_count = roster
        .active
        .iter()
        .filter(|a| a.host() == "devbox")
        .count();
    assert_eq!(remote_count, synced);
    // 顺序契约:默认实例在前,"按 agent 找第一个"的兜底不受远程影响
    assert!(roster.active[..local_n].iter().all(|a| a.host().is_empty()));

    store.set_remote_host_enabled("devbox", false).unwrap();
    let roster = wake_core::adapters::create_adapter_roster_for(&store);
    assert_eq!(roster.active.len(), local_n, "禁用的 host 整组移出 roster");
}

/// REMOTE_LAYOUTS 的 mount 契约:整形在"缓存尚未同步"(目录不存在)与
/// "缓存已落盘"两种状态下必须给出**同一组数据根**——远程实例是构造时刻
/// 快照,roster 不随同步重建;若某家 mount 选在会随目录出现而改判的层级,
/// 首次同步前后就会各指一棵树,先构造的实例读不到后落盘的数据。
#[test]
fn remote_mount_shaping_is_stable_across_sync_states() {
    setup();
    let templates = wake_core::adapters::create_adapters();

    let empty = tempfile::tempdir().unwrap();
    let synced = tempfile::tempdir().unwrap();
    // 按白名单把"已同步"缓存的目录结构造出来(目录源建树,文件源 touch)
    for layout in wake_core::remote::REMOTE_LAYOUTS {
        for path in layout.sync_paths {
            let dest = synced.path().join(path);
            if std::path::Path::new(path).extension().is_some() {
                fs::create_dir_all(dest.parent().unwrap()).unwrap();
                fs::write(dest, b"").unwrap();
            } else {
                fs::create_dir_all(dest).unwrap();
            }
        }
    }

    let before = wake_core::adapters::remote::create_remote_adapters(&templates, "h", empty.path());
    let after = wake_core::adapters::remote::create_remote_adapters(&templates, "h", synced.path());
    for (a, b) in before.iter().zip(&after) {
        assert_eq!(a.agent(), b.agent());
        let rel = |adapter: &Box<dyn AgentAdapter>, root: &std::path::Path| -> Vec<PathBuf> {
            adapter
                .data_roots()
                .iter()
                .map(|p| {
                    p.strip_prefix(root)
                        .expect("root inside cache")
                        .to_path_buf()
                })
                .collect()
        };
        assert_eq!(
            rel(a, empty.path()),
            rel(b, synced.path()),
            "{:?} 的 mount 整形随缓存落盘而漂移",
            a.agent()
        );
    }
}

// ---------------------------------------------------------------- CodeBuddy

/// CodeBuddy 的 Responses 形 JSONL 归桶:custom-title 压过前后的 ai-title、
/// 占位 ai-title 不采信、模型取 requestModelName 且 last-wins、token 按调用的
/// rawUsage 累加、reasoning 落 thinking、工具结果按 callId 回填并按 status 判错、
/// 工具结果之后的 assistant 行另起一条(与 Claude 按 API 响应分条同粒度)、
/// `<system-reminder>` 用户行归 Meta;summary / turn-metrics /
/// file-history-snapshot 是已知元数据,只有 wibble-row 计 unknown
#[test]
fn codebuddy_parse_contract() {
    let _env = setup();
    let adapter = CodebuddyAdapter::new();
    let r = codebuddy_ref(AgentId::Codebuddy);
    let s = adapter.parse_session(&r).unwrap();
    let t = adapter.parse_transcript(&r).unwrap();

    assert_eq!(
        s.meta.title, "QR effect cleanup",
        "custom-title 压过 ai-title"
    );
    assert_eq!(
        s.meta.model.as_deref(),
        Some("Hy3-Pro"),
        "requestModelName last-wins"
    );
    assert_eq!(s.meta.tokens_used, Some(1280 + 1440 + 1560));
    // prompt_tokens 里含着的缓存前缀减出来
    assert_usage(
        &s,
        &[
            "2026-06-09T10:13:21.100Z Hy3 in=600 out=80 r=600",
            "2026-06-09T10:13:21.400Z Hy3 in=1400 out=40",
            "2026-06-09T10:13:22.300Z Hy3-Pro in=1500 out=60",
        ],
    );
    assert_eq!(s.meta.project_path, "/Users/fixture/src/wakefx");
    assert_eq!(s.meta.project_name, "wakefx");
    assert_eq!(s.meta.created_at, 1781000000000);
    assert_eq!(s.meta.updated_at, 1781000002400);
    assert_eq!(s.meta.key, "codebuddy:cb000001-aaaa-bbbb-cccc-000000000001");
    assert_eq!(s.meta.source, None, "没有 session-meta 快照,分不出是哪一端");
    assert_eq!(s.unknown_line_count, 1); // wibble-row;summary/turn-metrics/file-history-snapshot 不计

    let roles: Vec<Role> = t.mainline.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![
            Role::User,
            Role::Assistant,
            Role::Assistant,
            Role::Assistant,
            Role::User,
            Role::Assistant,
            Role::User,
        ],
        "工具结果之后的 assistant 行另起一条"
    );
    assert_eq!(s.meta.message_count, 6, "Meta 的 system-reminder 不计");
    assert_eq!(t.mainline[6].kind, MessageKind::Meta);

    let first = &t.mainline[1];
    assert!(first
        .thinking
        .as_deref()
        .is_some_and(|x| x.contains("without a cleanup return")));
    assert_eq!(first.text, "先看一下组件源码。");
    assert_eq!(first.model.as_deref(), Some("Hy3"));
    assert_eq!(first.tool_calls.len(), 1);
    assert_eq!(first.tool_calls[0].name, "Read");
    assert!(
        first.tool_calls[0]
            .input
            .as_deref()
            .is_some_and(|i| i.contains("QrCode.tsx")),
        "arguments JSON 字符串已解开"
    );
    assert!(first.tool_calls[0]
        .output
        .as_deref()
        .is_some_and(|o| o.contains("setInterval")));
    assert!(!first.tool_calls[0].is_error);

    let second = &t.mainline[2];
    assert_eq!(second.tool_calls.len(), 1);
    assert_eq!(second.tool_calls[0].name, "Bash");
    assert!(second.tool_calls[0].is_error, "status=failed 判错");
    assert!(second.text.is_empty());

    assert_eq!(
        t.mainline[3].text,
        "定时器没有在 cleanup 里 clearInterval,我来补上。"
    );
    assert_eq!(t.mainline[5].model.as_deref(), Some("Hy3-Pro"));

    let text: String = s
        .units
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("二维码组件"), "搜索应索引到用户提问");
    assert!(text.contains("clearInterval"), "搜索应索引到助手回复");
}

/// 没有 custom/ai 标题时退到 topic;reasoning 的 content.text 形也收进 thinking;
/// 只有 model id 时就显示 id;rawUsage 缺 total_tokens 时按 prompt+completion 计。fixture 末尾的
/// 新版非消息行(#66)都认得、不出消息,`model-usage` 的用量不计
#[test]
fn codebuddy_topic_title_and_model_id_fallback() {
    let _env = setup();
    let adapter = CodebuddyAdapter::new();
    let r = codebuddy_topic_ref();
    let s = adapter.parse_session(&r).unwrap();
    let t = adapter.parse_transcript(&r).unwrap();
    assert_eq!(s.meta.title, "Weekly report draft");
    assert_eq!(s.meta.model.as_deref(), Some("hy3"));
    assert_eq!(s.meta.tokens_used, Some(900 + 120));
    // session-meta 快照记着宿主 `codebuddy.ai/hostKind: cli`
    assert_eq!(s.meta.source.as_deref(), Some("CLI"));
    assert_eq!(s.unknown_line_count, 0);
    assert_eq!(t.mainline.len(), 2);
    assert!(t.mainline[1]
        .thinking
        .as_deref()
        .is_some_and(|x| x.contains("merged PRs")));
}

/// 枚举收 slug 目录直属的转录,与会话同名目录里派出去的子代理(`<session>/subagents/
/// agent-*.jsonl`,作为子会话按路径挂到父会话下);别的边车不收。自定义 location 选
/// `~/.codebuddy` 或 projects 目录都认;删除把 `<id>.meta.json` 与 `<id>/` 边车一并带走
#[test]
fn codebuddy_lists_transcripts_and_their_subagents() {
    let _env = setup();
    // 契约测试的假 home 不摆目录型 fixture(那是 cli / mcp / remote_sync 的活),
    // 直接把检入的 fixture 树当自定义 location
    let adapter = CodebuddyAdapter::new().with_custom_root(fixture("codebuddy"));
    let root = adapter.data_roots()[0].clone();
    let refs = adapter.list_session_files().unwrap();
    assert_eq!(refs.len(), 3, "两条会话与一个子代理");

    let main = root.join("Users-fixture-src-wakefx/cb000001-aaaa-bbbb-cccc-000000000001.jsonl");
    let sub = root
        .join("Users-fixture-src-wakefx/cb000001-aaaa-bbbb-cccc-000000000001/subagents/agent-deadbeef.jsonl");
    assert!(sub.is_file(), "fixture 应带子代理转录");
    let main_ref = adapter.file_ref(&main).unwrap();
    let sub_ref = adapter.file_ref(&sub).expect("子代理转录作为子会话");
    let child = adapter.parse_session(&sub_ref).unwrap().meta;
    assert_eq!(child.key, "codebuddy:agent-deadbeef");
    assert!(child.spawned, "子代理是 agent 派出去的");
    assert_eq!(
        child.title,
        "Sub-agent task: list the files under src/components"
    );
    assert_eq!(
        path_links(adapter.as_ref()),
        vec![edge(
            "codebuddy:agent-deadbeef",
            "codebuddy:cb000001-aaaa-bbbb-cccc-000000000001"
        )]
    );
    assert_seq_contract(adapter.as_ref(), &sub_ref);
    assert_eq!(adapter.session_paths(&child), [sub_ref.file_path.clone()]);
    let t = adapter.parse_transcript(&main_ref).unwrap();
    let ids: Vec<(&str, Option<&str>)> = t
        .sidechains
        .iter()
        .map(|s| (s.id.as_str(), s.session_id.as_deref()))
        .collect();
    assert_eq!(ids, [("agent-deadbeef", Some("agent-deadbeef"))]);
    assert_eq!(
        adapter
            .load_sidechain(&main_ref, "agent-deadbeef")
            .unwrap()
            .len(),
        2,
        "MCP 的 subagent 参数照旧读得到"
    );

    let meta = adapter.parse_session(&refs[0]).unwrap().meta;
    let paths = adapter.session_paths(&meta);
    assert!(
        paths.iter().any(|p| p.ends_with(".meta.json")),
        "meta.json 边车随会话删"
    );
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("cb000001-aaaa-bbbb-cccc-000000000001")),
        "边车目录随会话删"
    );

    for dir in ["codebuddy", "codebuddy/projects"] {
        let rooted = CodebuddyAdapter::new().with_custom_root(fixture(dir));
        assert_eq!(rooted.list_session_files().unwrap().len(), 3, "{dir}");
    }
}

const CODEBUDDY_IDE_SESSION: &str = "cb000003-aaaa-bbbb-cccc-000000000003";

fn codebuddy_ide_path(root: &Path, id: &str) -> PathBuf {
    root.join("projects/Users-fixture-src-wakefx")
        .join(format!("{id}.jsonl"))
}

/// 从 IDE 发起的会话(PR #88 的发现,我们重写):编辑器上下文垫在提问前面,切下来单独一条
/// Meta(内容照留、不进搜索),提问照样是正文、进搜索、当标题;队友汇报、hook 回灌、Stop hook
/// 反馈、本地命令输出都不算人说的话,压缩摘要归摘要;context-usage / request-recovery 是已知行
#[test]
fn codebuddy_ide_context_and_internal_rows() {
    let _env = setup();
    let root = fixture("codebuddy-ide");
    let adapter = CodebuddyAdapter::new().with_custom_root(root.clone());
    let r = adapter
        .file_ref(&codebuddy_ide_path(&root, CODEBUDDY_IDE_SESSION))
        .expect("an IDE session with messages is listed");
    let s = adapter.parse_session(&r).unwrap();
    let t = adapter.parse_transcript(&r).unwrap();
    assert_seq_contract(adapter.as_ref(), &r);

    use MessageKind::{CompactSummary, Meta, Text};
    assert_eq!(
        roles_kinds(&t.mainline),
        [
            (Role::User, Meta), // 垫在提问前面的 IDE 上下文
            (Role::User, Text),
            (Role::Assistant, Text),
            (Role::User, Meta),           // 队友汇报
            (Role::User, Meta),           // hook 回灌(providerData.isMeta)
            (Role::User, Meta),           // Stop hook feedback
            (Role::User, CompactSummary), // <cb_summary>,isCompactInternal 也压不过它
            (Role::User, Meta),           // 本地命令输出
            (Role::User, Meta),           // 上下文
            (Role::User, Text),           // slash 命令
            (Role::User, Meta),           // 上下文
            (Role::User, Text),           // 图片 + 话
            (Role::User, Text),           // 只有图片
            (Role::Assistant, Text),
            (Role::User, Meta), // 带标记的队友汇报:开头垫着上下文也不切,整条一条
        ]
    );
    assert!(t.mainline[0].text.contains("QrCode.tsx open"), "上下文照留");
    assert_eq!(
        t.mainline[1].text,
        "把二维码组件的轮询改成可取消的\n  顺便补一个测试"
    );
    assert!(t.mainline[9].text.starts_with("<command-message>goal"));
    assert_eq!(s.meta.message_count, 6);
    // session-meta 快照记着宿主 `codebuddy.ai/hostKind: ide`(作者的真实会话)
    assert_eq!(s.meta.source.as_deref(), Some("IDE"));
    assert!(
        s.meta.title.starts_with("把二维码组件的轮询改成可取消的"),
        "{}",
        s.meta.title
    );
    assert_eq!(s.meta.project_path, "/Users/fixture/src/wakefx");
    assert_eq!(s.meta.tokens_used, Some(800 + 100 + 900 + 50));
    assert_eq!(
        s.unknown_line_count, 0,
        "context-usage / request-recovery 是已知行"
    );

    let indexed: String = s
        .units
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(indexed.contains("把二维码组件的轮询改成可取消的"));
    assert!(indexed.contains("ship the poll fix"));
    for hidden in [
        "QrCode.tsx open",
        "another context",
        "worker finished",
        "hook follow-up",
        "Stop hook feedback",
        "stops on unmount",
        "Goal set",
        "image_local_path",
        "second report",
    ] {
        assert!(!indexed.contains(hidden), "{hidden} 不该进搜索");
    }
}

/// 贴进来的图片按 blob id 在 `<home>/blobs` 里找:找得到就解码、旁边的路径标签去掉;只选了
/// projects 目录的根没有 home,不解;文件没了或者链到 blob 目录外面,退回占位、消息条数不变
#[test]
fn codebuddy_blob_images_stay_inside_the_blob_store() {
    let _env = setup();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    common::copy_tree(&fixture("codebuddy-ide"), root);
    let session = codebuddy_ide_path(root, CODEBUDDY_IDE_SESSION);
    let adapter = CodebuddyAdapter::new().with_custom_root(root.to_path_buf());
    let r = adapter.file_ref(&session).unwrap();
    let t = adapter.parse_transcript(&r).unwrap();
    assert_eq!(t.mainline[11].images.len(), 1);
    assert_eq!(t.mainline[11].images[0].media_type, "image/png");
    assert_eq!(t.mainline[11].text, "这个截图里的按钮还是旧的");
    assert_eq!(t.mainline[12].images.len(), 1);
    assert!(t.mainline[12].text.is_empty());
    let s = adapter.parse_session(&r).unwrap();
    assert!(s
        .units
        .iter()
        .any(|u| u.seq == 12 && u.text.contains("[image]")));

    let bare = CodebuddyAdapter::new().with_custom_root(root.join("projects"));
    let bare_ref = bare.file_ref(&session).unwrap();
    assert!(bare.parse_transcript(&bare_ref).unwrap().mainline[12]
        .images
        .is_empty());

    let blob =
        root.join("blobs/aa/aa0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd.png");
    let outside = root.join("outside.png");
    fs::rename(&blob, &outside).unwrap();
    let t = adapter.parse_transcript(&r).unwrap();
    assert_eq!(t.mainline.len(), 15);
    assert!(t.mainline[12].images.is_empty());
    assert_eq!(t.mainline[12].text, "[image]");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, &blob).unwrap();
        let t = adapter.parse_transcript(&r).unwrap();
        assert!(t.mainline[12].images.is_empty(), "链到 blob 目录外面的不读");
    }
}

/// 只有元数据、一句话都没说的会话文件不列,列表与 file_ref 同一个判据;末尾半行没写完的照样列
/// ——那可能是正在写的第一句
#[test]
fn codebuddy_metadata_only_files_are_not_sessions() {
    let _env = setup();
    let root = fixture("codebuddy-ide");
    let adapter = CodebuddyAdapter::new().with_custom_root(root.clone());
    let listed: Vec<String> = adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| r.native_id)
        .collect();
    assert_eq!(listed.len(), 2, "{listed:?}");
    for (id, is_session) in [
        (CODEBUDDY_IDE_SESSION, true),
        ("cb000004-aaaa-bbbb-cccc-000000000004", false),
        ("cb000005-aaaa-bbbb-cccc-000000000005", true),
    ] {
        assert_eq!(listed.iter().any(|l| l == id), is_session, "list {id}");
        let file_ref = adapter.file_ref(&codebuddy_ide_path(&root, id));
        assert_eq!(file_ref.is_some(), is_session, "file_ref {id}");
    }
}

/// WorkBuddy 是 CodeBuddy 的孪生实例(pi / omp 同款):同一解析核心,只有 agent
/// 身份、key 前缀与数据根不同;没有 CLI,所以不给任何 resume 目标
#[test]
fn workbuddy_is_a_codebuddy_twin() {
    let _env = setup();
    let twin = CodebuddyAdapter::workbuddy();
    assert_eq!(twin.agent(), AgentId::Workbuddy);
    assert!(twin.data_roots()[0].ends_with(".workbuddy/projects"));

    let rooted = twin.with_custom_root(fixture("codebuddy"));
    let refs = rooted.list_session_files().unwrap();
    assert_eq!(refs.len(), 3);
    assert!(refs.iter().all(|r| r.agent == AgentId::Workbuddy));
    let meta = rooted.parse_session(&refs[0]).unwrap().meta;
    assert_eq!(meta.agent, AgentId::Workbuddy);
    assert_eq!(meta.key, "workbuddy:cb000001-aaaa-bbbb-cccc-000000000001");
    assert_eq!(meta.title, "QR effect cleanup");
    // 只有桌面 app:转录里记着宿主也不挂来源徽章
    let hosted = refs
        .iter()
        .find(|r| r.native_id == "cb000002-aaaa-bbbb-cccc-000000000002")
        .unwrap();
    assert_eq!(rooted.parse_session(hosted).unwrap().meta.source, None);
    assert!(
        wake_core::services::terminal::resume_targets(&[], &meta).is_empty(),
        "没有 CLI 的 agent 不画 Open In"
    );
}

/// 一行 jsonl(测试里手写转录用)
fn jsonl(rows: &[serde_json::Value]) -> String {
    rows.iter()
        .map(|row| serde_json::to_string(row).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 千问办公是 Qoder 的孪生实例:同一解析核心,两个默认根(现用的与前身 QoderWork 的,
/// 前者去重胜出);content 里人打的字前面垫着 `<system-reminder>`,切成一条隐藏的系统内容
/// (Claude 同一个 push_leading_context);引擎后台的记忆整理与命令判定轮次不是会话;
/// 没有 CLI,不给 resume 目标
#[test]
fn qwenwork_is_a_qoder_twin() {
    let _env = setup();
    let twin = QoderAdapter::qwenwork();
    assert_eq!(twin.agent(), AgentId::QwenWork);
    assert!(twin.data_roots()[0].ends_with(".qwenworkcn/projects"));
    let legacy = QoderAdapter::qwenwork_legacy();
    assert_eq!(legacy.agent(), AgentId::QwenWork);
    assert!(legacy.data_roots()[0].ends_with(".qoderworkcn/projects"));
    assert!(
        legacy.dedup_rank("") > twin.dedup_rank(""),
        "新目录那份胜出"
    );

    let dir = tempfile::tempdir().unwrap();
    let slug = dir.path().join("-Users-tester--qwenworkcn-workspace-abc");
    fs::create_dir_all(&slug).unwrap();
    let reminder =
        "<system-reminder>\nUser environment — Timezone: Asia/Shanghai.\n</system-reminder>";
    let user = |uuid: &str, parent: Option<&str>, text: &str| {
        serde_json::json!({
            "type": "user", "uuid": uuid, "parentUuid": parent,
            "timestamp": "2026-09-30T07:23:59.387Z", "cwd": "/Users/tester/.qwenworkcn/workspace/abc",
            "origin": {"kind": "human"},
            "message": {"role": "user", "content": [
                {"type": "text", "text": reminder},
                {"type": "text", "text": text}
            ]}
        })
    };
    let assistant = |uuid: &str, parent: &str| {
        serde_json::json!({
            "type": "assistant", "uuid": uuid, "parentUuid": parent,
            "timestamp": "2026-09-30T07:24:09.000Z",
            "message": {"id": uuid, "role": "assistant", "model": "qwork-advanced",
                "content": [{"type": "text", "text": "好的。"}]}
        })
    };
    fs::write(
        slug.join("aaaaaaaa-0000-0000-0000-000000000001.jsonl"),
        jsonl(&[
            serde_json::json!({"type": "runtime-config", "model": "qwork-advanced"}),
            user("u1", None, "整理一下这周的会议纪要"),
            assistant("a1", "u1"),
            user("u2", Some("a1"), "继续"),
            assistant("a2", "u2"),
            serde_json::json!({"type": "last-prompt", "lastPrompt": "继续"}),
            serde_json::json!({"type": "active-leaf", "leafUuid": "a2"}),
        ]),
    )
    .unwrap();
    // 没有 last-prompt 与 active-leaf 的:标题照样取首条提问,消息树照样回溯
    fs::write(
        slug.join("aaaaaaaa-0000-0000-0000-000000000002.jsonl"),
        jsonl(&[user("u1", None, "总结一下这篇文章"), assistant("a1", "u1")]),
    )
    .unwrap();
    let internal = dir.path().join("-Users-tester");
    fs::create_dir_all(&internal).unwrap();
    let memory_run = internal.join("aaaaaaaa-0000-0000-0000-000000000003.jsonl");
    fs::write(
        &memory_run,
        jsonl(&[
            serde_json::json!({"type": "workspace-directories", "directories": []}),
            serde_json::json!({
                "type": "user", "uuid": "m1", "parentUuid": null, "origin": {"kind": "human"},
                "message": {"role": "user", "content": [{"type": "text",
                    "text": "Target file this round: MEMORY.md\nCurrent usage: 1000 / 10240 bytes (10%)."}]}
            }),
        ]),
    )
    .unwrap();
    let command_check = internal.join("aaaaaaaa-0000-0000-0000-000000000004.jsonl");
    fs::write(
        &command_check,
        jsonl(&[serde_json::json!({
            "type": "user", "uuid": "c1", "parentUuid": null, "origin": {"kind": "human"},
            "message": {"role": "user", "content": [{"type": "text",
                "text": "# Input\nCommand: \"rm -f /tmp/x\""}]}
        })]),
    )
    .unwrap();
    // 前面垫着 `<system-reminder>` 的也认得出(与解析同一个切法)
    let reminded_run = internal.join("aaaaaaaa-0000-0000-0000-000000000005.jsonl");
    fs::write(
        &reminded_run,
        jsonl(&[serde_json::json!({
            "type": "user", "uuid": "r1", "parentUuid": null, "origin": {"kind": "human"},
            "message": {"role": "user", "content": [
                {"type": "text", "text": reminder},
                {"type": "text", "text": "Target file this round: USER.md"}]}
        })]),
    )
    .unwrap();

    let rooted = twin.with_custom_root(dir.path().to_path_buf());
    assert_eq!(rooted.agent(), AgentId::QwenWork);
    let refs = rooted.list_session_files().unwrap();
    assert_eq!(
        refs.iter()
            .map(|r| r.native_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "aaaaaaaa-0000-0000-0000-000000000001",
            "aaaaaaaa-0000-0000-0000-000000000002"
        ],
        "引擎的内部轮次不列"
    );
    assert!(rooted.file_ref(&memory_run).is_none());
    assert!(rooted.file_ref(&command_check).is_none());
    assert!(rooted.file_ref(&reminded_run).is_none());

    let s = rooted.parse_session(&refs[0]).unwrap();
    assert_eq!(s.meta.key, "qwenwork:aaaaaaaa-0000-0000-0000-000000000001");
    assert_eq!(
        s.meta.title, "整理一下这周的会议纪要",
        "首条提问而不是 last-prompt 的\"继续\""
    );
    assert_eq!(s.meta.message_count, 4);
    assert_eq!(s.meta.source, None, "只有桌面 app,不挂来源徽章");
    let t = rooted.parse_transcript(&refs[0]).unwrap();
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(t.mainline[0].text.starts_with("<system-reminder>"));
    assert_eq!(t.mainline[1].text, "整理一下这周的会议纪要");
    assert!(
        wake_core::services::terminal::resume_targets(&[], &s.meta).is_empty(),
        "没有 CLI 的 agent 不画 Open In"
    );

    let old = rooted.parse_transcript(&refs[1]).unwrap();
    assert_eq!(old.meta.title, "总结一下这篇文章");
    assert_eq!(old.mainline[1].kind, MessageKind::Text);
    assert_eq!(old.mainline[1].text, "总结一下这篇文章");
}

/// Qoder IDE / Qoder CN 的任务转录:`<project-key>/transcript/<id>.jsonl`,没有 parentUuid
/// 与 active-leaf,文件顺序就是对话;工具结果等边车在 `<project-key>/<id>/`
#[test]
fn qoder_task_transcripts_are_sessions() {
    let _env = setup();
    let dir = tempfile::tempdir().unwrap();
    let slug = dir.path().join("-Users-tester-blog");
    let id = "task-0123456789abcdef0123.session.execution";
    fs::create_dir_all(slug.join("transcript")).unwrap();
    fs::create_dir_all(slug.join(id).join("tool-results")).unwrap();
    let base = |typ: &str, uuid: &str, ts: &str| {
        serde_json::json!({"type": typ, "sessionId": id, "uuid": uuid,
            "timestamp": ts, "cwd": "/Users/tester/blog"})
    };
    let mut progress = base("progress", "p1", "2026-07-27T15:31:51.836057Z");
    progress["data"] = serde_json::json!({"hookEvent": "SessionStart", "type": "hook_progress"});
    let mut session_meta = base("session_meta", "m1", "2026-07-27T15:31:59.358202Z");
    session_meta["data"] =
        serde_json::json!({"meta_type": "session_info", "content": {"mode": "plan"}});
    let mut ask = base("user", "u1", "2026-07-27T15:31:59.359255Z");
    ask["message"] = serde_json::json!({"role": "user", "content": "看看这个项目的代码质量"});
    let mut think = base("assistant", "a1", "2026-07-27T15:32:10.180161Z");
    think["message"] = serde_json::json!({"role": "assistant", "content": [
        {"type": "thinking", "thinking": "先看项目结构。"},
        {"type": "tool_use", "id": "call_1", "name": "Glob", "input": {"pattern": "src/**"}}
    ]});
    let mut result = base("user", "u2", "2026-07-27T15:32:11.000000Z");
    result["message"] = serde_json::json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "call_1", "content": "Found 17 files"}
    ]});
    result["toolUseResult"] = serde_json::json!({"numFiles": 17});
    let mut answer = base("assistant", "a2", "2026-07-27T15:33:00.000000Z");
    answer["message"] = serde_json::json!({"role": "assistant", "content": [
        {"type": "text", "text": "整体结构清晰。"}
    ]});
    let path = slug.join("transcript").join(format!("{id}.jsonl"));
    fs::write(
        &path,
        jsonl(&[progress, session_meta, ask, think, result, answer]),
    )
    .unwrap();

    let rooted = QoderAdapter::new().with_custom_root(dir.path().to_path_buf());
    let refs = rooted.list_session_files().unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].native_id, id);
    let back = rooted.file_ref(&path).expect("watcher 认任务转录");
    assert_eq!(back.native_id, id);

    let s = rooted.parse_session(&refs[0]).unwrap();
    assert_eq!(s.unknown_line_count, 0);
    assert_eq!(s.meta.title, "看看这个项目的代码质量");
    assert_eq!(s.meta.project_path, "/Users/tester/blog");
    assert_eq!(
        s.meta.source.as_deref(),
        Some("IDE"),
        "IDE / Qoder CN 的任务"
    );
    let t = rooted.parse_transcript(&refs[0]).unwrap();
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    let tool = &t.mainline[1].tool_calls[0];
    assert_eq!(tool.name, "Glob");
    assert_eq!(tool.output.as_deref(), Some("Found 17 files"));
    assert!(t.mainline[1].thinking.is_some());
    assert_eq!(t.mainline[2].text, "整体结构清晰。");
    assert_eq!(
        rooted.session_paths(&s.meta),
        vec![
            path.to_string_lossy().to_string(),
            slug.join(id).to_string_lossy().to_string()
        ],
        "删除时连同工具结果边车"
    );

    // 子代理在派它的会话的同名目录里(任务的也在 `<project-key>/<id>/`,不在 transcript/ 里),
    // 来源随那份会话;那份会话的文件两处都找不到就不挂
    let subagent = |owner: &str| {
        let dir = slug.join(owner).join("subagents");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("agent-helper.jsonl");
        let mut ask = base("user", "s1", "2026-07-27T15:32:30.000000Z");
        ask["isSidechain"] = true.into();
        ask["message"] = serde_json::json!({"role": "user", "content": "列一下 src 目录"});
        fs::write(&file, jsonl(&[ask])).unwrap();
        let r = fs_ref(AgentId::Qoder, &file, "agent-helper");
        rooted.parse_session(&r).unwrap().meta.source
    };
    assert_eq!(subagent(id).as_deref(), Some("IDE"));
    assert_eq!(subagent("gone-session"), None);
}

// ---------------------------------------------------------------- 记忆(只读镜像)

/// Claude auto-memory:projects/<dir>/memory/*.md,挂到同目录里的一条会话上(项目
/// 路径读库时按它解析,adapter 不填),标题取 frontmatter 的 description、没有就用
/// 文件名,正文原样;指纹没变第二次列出的是缓存的同一份
#[test]
fn claude_lists_project_memories() {
    setup();
    let adapter = ClaudeAdapter::new().with_custom_root(fixture("claude/projects"));
    let docs = all_memories(&adapter).unwrap();
    let titles: Vec<&str> = docs.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(
        titles,
        ["MEMORY.md", "Wake testing conventions for this repo"]
    );
    let session_keys: Vec<String> = adapter
        .list_session_files()
        .unwrap()
        .iter()
        .map(|r| format!("claude-code:{}", r.native_id))
        .collect();
    for d in &docs {
        assert_eq!(d.agent, AgentId::ClaudeCode);
        assert_eq!(d.scope, MemoryScope::Project);
        assert!(
            d.project_path.is_empty() && d.project_name.is_empty(),
            "项目在读库时按锚点解析,adapter 不填"
        );
        assert!(
            session_keys.contains(&d.session_key),
            "锚点是同目录里的一条会话: {} ∉ {session_keys:?}",
            d.session_key
        );
        assert!(
            d.key.starts_with("claude-code:") && d.key.ends_with(".md"),
            "{}",
            d.key
        );
        assert!(d.host.is_empty());
        assert!(d.size_bytes > 0 && d.updated_at > 0);
    }
    assert_eq!(
        docs[1].body.lines().next(),
        Some("---"),
        "正文原样含 frontmatter"
    );
    assert!(docs[1].body.contains("name: wake-testing"));
    assert_eq!(all_memories(&adapter).unwrap(), docs, "指纹没变走缓存");
}

/// ZCode:`cli/memories/projects/<slug>-<hash>/memory/*.md`(Claude auto-memory 同款
/// 格式);目录名的 hash 是 sha256(工作区路径) 前 16 位,按库里会话的 directory 精确
/// 对上项目、不用锚点;对不上的落 Unknown project;没有 memory/ 子目录的工作区目录
/// 不算;裸库拷贝(没有 home)一份都不列
#[test]
fn zcode_lists_project_memories() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".zcode");
    let db = root.join("cli/db/db.sqlite");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    common::build_zcode_db(&db);
    // 3b44ec0d2ccabf78 = sha256("/Users/tester/Github/wakefx")[..16],fixture 会话的
    // directory。写死而不是调 memory_dir_hash 算——算法漂了这里才会红
    let wakefx = root.join("cli/memories/projects/wakefx-3b44ec0d2ccabf78/memory");
    fs::create_dir_all(&wakefx).unwrap();
    fs::write(
        wakefx.join("MEMORY.md"),
        "- [Prefers pnpm](prefers-pnpm.md) — tooling\n",
    )
    .unwrap();
    fs::write(
        wakefx.join("prefers-pnpm.md"),
        "---\nname: prefers-pnpm\ndescription: Prefers pnpm over npm\nmetadata:\n  type: feedback\n---\n\nUse pnpm.\n",
    )
    .unwrap();
    // 库里没有会话的工作区:hash 对不上,落 Unknown project
    let orphan = root.join("cli/memories/projects/other-0000000000000000/memory");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("note.md"), "# orphan\n").unwrap();
    fs::create_dir_all(root.join("cli/memories/projects/empty-1111111111111111")).unwrap();

    let adapter = ZcodeAdapter::new().with_custom_root(root.clone());
    let docs = all_memories(&adapter).unwrap();
    let summary: Vec<(&str, &str, &str)> = docs
        .iter()
        .map(|d| {
            (
                d.title.as_str(),
                d.project_path.as_str(),
                d.project_name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("note.md", "", ""),
            ("MEMORY.md", "/Users/tester/Github/wakefx", "wakefx"),
            (
                "Prefers pnpm over npm",
                "/Users/tester/Github/wakefx",
                "wakefx"
            ),
        ]
    );
    for d in &docs {
        assert_eq!(d.agent, AgentId::Zcode);
        assert_eq!(d.scope, MemoryScope::Project);
        assert!(d.session_key.is_empty(), "项目由目录名直接对上,不用锚点");
        assert!(
            d.key.starts_with("zcode:") && d.key.ends_with(".md"),
            "{}",
            d.key
        );
        assert!(d.host.is_empty());
        assert!(d.size_bytes > 0 && d.updated_at > 0);
    }
    assert!(
        docs[2].body.contains("name: prefers-pnpm"),
        "正文原样含 frontmatter"
    );
    assert_eq!(all_memories(&adapter).unwrap(), docs, "指纹没变走缓存");
    assert_eq!(
        wake_core::adapters::zcode::memory_dir_hash("/Users/tester/Github/wakefx/"),
        "3b44ec0d2ccabf78",
        "收尾分隔符不影响(源码先 resolve 再 hash)"
    );

    // 直接选中 db.sqlite 的裸库拷贝没有 home:不摸父目录,一份都不列
    let bare = ZcodeAdapter::new().with_custom_root(db.clone());
    assert!(all_memories(&bare).unwrap().is_empty());
    // 没有记忆目录的 home 也是空,不是错
    let other = tempfile::tempdir().unwrap();
    let fresh = ZcodeAdapter::new().with_custom_root(other.path().join(".zcode"));
    assert!(all_memories(&fresh).unwrap().is_empty());
}

/// 用户在 Memory locations 里加的 `<project>/…`(#67):与内置的项目指令文件一样按每个项目根
/// 展开,形状读时才看(文件读它自己、目录读直属 *.md)。库里记的是 `project_pattern` 的规范形,
/// 也就是 `id()`——只认规范形,Settings 按 id 删改才对得上
#[test]
fn custom_project_patterns_expand_under_every_project() {
    setup();
    assert_eq!(
        project_pattern("<project>//.codebuddy/rules/").as_deref(),
        Some("<project>/.codebuddy/rules")
    );
    for bad in ["<project>/", "<project>/../x", "<project>CODEBUDDY.md"] {
        assert_eq!(project_pattern(bad), None, "{bad}");
    }
    let messy = MemorySource::custom(AgentId::Codebuddy, PathBuf::from("<project>//CODEBUDDY.md"));
    assert_eq!(
        messy.kind,
        MemorySourceKind::Custom,
        "不是规范形的照旧是具体路径"
    );

    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("CODEBUDDY.md"), "# project rules\n").unwrap();
    let rules = project.path().join(".codebuddy").join("rules");
    fs::create_dir_all(&rules).unwrap();
    fs::write(rules.join("style.md"), "# style\n").unwrap();
    let ids = ["<project>/CODEBUDDY.md", "<project>/.codebuddy/rules"];
    let sources: Vec<MemorySource> = ids
        .iter()
        .map(|id| MemorySource::custom(AgentId::Codebuddy, PathBuf::from(id)))
        .collect();
    assert_eq!(
        sources.iter().map(MemorySource::id).collect::<Vec<_>>(),
        ids
    );
    let adapter = CodebuddyAdapter::new().with_custom_root(project.path().join("nowhere"));
    let docs = adapter
        .list_memories(&sources, &[project.path().to_path_buf()])
        .unwrap();
    let got: Vec<(&str, &str)> = docs
        .iter()
        .map(|d| (d.title.as_str(), d.source.as_str()))
        .collect();
    assert_eq!(got, [("CODEBUDDY.md", ids[0]), ("style.md", ids[1])]);
    let project_str = project.path().to_string_lossy();
    assert!(docs
        .iter()
        .all(|d| d.scope == MemoryScope::Project && d.project_path == project_str));
}

/// 记忆可见层二期:用户写给 agent 的指令文件也进记忆层——各家 home 里的全局文件
/// (`~/.claude/CLAUDE.md`、`~/.codex/AGENTS.md` + `rules/*.rules`、`~/.gemini/GEMINI.md`)
/// 由各家 `memory_sources` 报,项目根下的(CLAUDE.md / AGENTS.md / GEMINI.md /
/// `.cursor/rules/*.mdc` / `.cursorrules` / `.kiro/steering/*.md` /
/// `.github/copilot-instructions.md`)由 `project_instruction_sources` 按 agent 给、
/// 按已索引的项目根展开。标题是文件名(mdc 有 frontmatter 的取 description),
/// 项目级的 project_path 直接填项目根,来源 id 带 `<project>/` 前缀
#[test]
fn instruction_files_join_the_memory_layer() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let write_under = |root: &std::path::Path, rel: &str, body: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    };
    let w = |rel: &str, body: &str| write_under(home.path(), rel, body);
    let pw = |rel: &str, body: &str| write_under(project.path(), rel, body);
    w(".claude/CLAUDE.md", "# global claude\n");
    fs::create_dir_all(home.path().join(".claude/projects")).unwrap();
    w(".codex/AGENTS.md", "# global agents\n");
    w(
        ".codex/rules/safety.rules",
        "prefix_rule(prefix=[\"rm\"], decision=\"forbidden\")\n",
    );
    fs::create_dir_all(home.path().join(".codex/sessions")).unwrap();
    w(
        ".gemini/GEMINI.md",
        "## Gemini Added Memories\n- uses supastarter\n",
    );
    fs::create_dir_all(home.path().join(".gemini/tmp")).unwrap();
    pw("CLAUDE.md", "# project claude\n");
    pw("AGENTS.md", "# project agents\n");
    pw("GEMINI.md", "# project gemini\n");
    pw(
        ".cursor/rules/style.mdc",
        "---\ndescription: Use tabs, never spaces\nglobs: *.ts\nalwaysApply: false\n---\n\nTabs.\n",
    );
    pw(".cursorrules", "legacy rules\n");
    pw(".kiro/steering/product.md", "# product\n");
    pw(".github/copilot-instructions.md", "# copilot\n");
    let projects = vec![project.path().to_path_buf()];
    let project_str = project.path().to_string_lossy().to_string();

    // (adapter, 期望的 (标题, scope, 来源 id) 列表——项目级的来源 id 带 <project>/ 前缀)
    let claude = ClaudeAdapter::new().with_custom_root(home.path().join(".claude"));
    let codex = CodexAdapter::new().with_custom_root(home.path().join(".codex"));
    let gemini = GeminiAdapter::new().with_custom_root(home.path().join(".gemini"));
    let cursor = CursorAdapter::new().with_custom_root(project.path().join("nowhere"));
    let kiro = KiroAdapter::new().with_custom_root(project.path().join("nowhere"));
    let copilot = CopilotAdapter::new().with_custom_root(project.path().join("nowhere"));
    let cases: Vec<(&Box<dyn AgentAdapter>, Vec<(&str, MemoryScope, String)>)> = vec![
        (
            &claude,
            vec![
                (
                    "CLAUDE.md",
                    MemoryScope::User,
                    home.path()
                        .join(".claude")
                        .join("CLAUDE.md")
                        .to_string_lossy()
                        .to_string(),
                ),
                (
                    "CLAUDE.md",
                    MemoryScope::Project,
                    "<project>/CLAUDE.md".into(),
                ),
            ],
        ),
        (
            &codex,
            vec![
                (
                    "AGENTS.md",
                    MemoryScope::User,
                    home.path()
                        .join(".codex")
                        .join("AGENTS.md")
                        .to_string_lossy()
                        .to_string(),
                ),
                (
                    "safety.rules",
                    MemoryScope::User,
                    home.path()
                        .join(".codex")
                        .join("rules")
                        .to_string_lossy()
                        .to_string(),
                ),
                (
                    "AGENTS.md",
                    MemoryScope::Project,
                    "<project>/AGENTS.md".into(),
                ),
            ],
        ),
        (
            &gemini,
            vec![
                (
                    "GEMINI.md",
                    MemoryScope::User,
                    home.path()
                        .join(".gemini")
                        .join("GEMINI.md")
                        .to_string_lossy()
                        .to_string(),
                ),
                (
                    "GEMINI.md",
                    MemoryScope::Project,
                    "<project>/GEMINI.md".into(),
                ),
            ],
        ),
        (
            &cursor,
            vec![
                (
                    "Use tabs, never spaces",
                    MemoryScope::Project,
                    "<project>/.cursor/rules".into(),
                ),
                (
                    ".cursorrules",
                    MemoryScope::Project,
                    "<project>/.cursorrules".into(),
                ),
            ],
        ),
        (
            &kiro,
            vec![(
                "product.md",
                MemoryScope::Project,
                "<project>/.kiro/steering".into(),
            )],
        ),
        (
            &copilot,
            vec![(
                "copilot-instructions.md",
                MemoryScope::Project,
                "<project>/.github/copilot-instructions.md".into(),
            )],
        ),
    ];
    for (adapter, expected) in cases {
        let agent = adapter.agent();
        let mut sources = adapter.memory_sources();
        sources.extend(wake_core::adapters::project_instruction_sources(agent));
        // 这些临时 home 里没有 agent 自己记的记忆,列出来的全是指令文件
        let docs: Vec<MemoryDoc> = adapter.list_memories(&sources, &projects).unwrap();
        let got: Vec<(&str, MemoryScope, String)> = docs
            .iter()
            .map(|d| (d.title.as_str(), d.scope, d.source.clone()))
            .collect();
        assert_eq!(got, expected, "{}", agent.as_str());
        for d in &docs {
            assert_eq!(d.agent, agent);
            assert!(
                d.key.starts_with(&format!("{}:", agent.as_str())),
                "{}",
                d.key
            );
            assert!(d.session_key.is_empty(), "指令文件不用锚点");
            if d.scope == MemoryScope::Project {
                assert_eq!(d.project_path, project_str, "项目根直接填进归属");
                assert!(!d.project_name.is_empty());
            } else {
                assert!(d.project_path.is_empty());
            }
        }
    }
    // 项目根就是某家的 home(用户在 ~/.codex 里跑过 codex):`<project>/AGENTS.md` 展开成
    // 全局那份同一个文件,不能把用户级顶成 ".codex" 项目的——具体来源优先,模式跳过
    let mut sources = codex.memory_sources();
    sources.extend(wake_core::adapters::project_instruction_sources(
        AgentId::Codex,
    ));
    let agents_md = home.path().join(".codex").join("AGENTS.md");
    let docs = codex
        .list_memories(
            &sources,
            &[home.path().join(".codex"), project.path().to_path_buf()],
        )
        .unwrap();
    let same_file: Vec<&MemoryDoc> = docs
        .iter()
        .filter(|d| d.path == agents_md.to_string_lossy())
        .collect();
    assert_eq!(same_file.len(), 1, "{same_file:?}");
    assert_eq!(same_file[0].scope, MemoryScope::User);
    assert_eq!(same_file[0].source, agents_md.to_string_lossy());

    // 项目根传空(远程实例、自定义根)时项目模式什么都不展开,全局的照列
    let mut sources = claude.memory_sources();
    sources.extend(wake_core::adapters::project_instruction_sources(
        AgentId::ClaudeCode,
    ));
    let global_only = claude.list_memories(&sources, &[]).unwrap();
    assert_eq!(global_only.len(), 1);
    // 裸 projects 目录当根:没有 home,全局 CLAUDE.md 不摸父目录
    let bare = ClaudeAdapter::new().with_custom_root(home.path().join(".claude/projects"));
    assert!(bare
        .memory_sources()
        .iter()
        .all(|s| s.kind == MemorySourceKind::ProjectTree));
}

/// 标题来自 frontmatter 的 description:块标量(`description: >` 换行缩进写)折成一行,
/// 不是一个字面的 ">";超长的按字符封顶(本机有 565 字符的,列表与 MCP 一行放不下)
#[test]
fn memory_titles_fold_block_scalars_and_clip() {
    setup();
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-Users-tester-Github-wakefx");
    fs::create_dir_all(project.join("memory")).unwrap();
    fs::write(
        project.join("11111111-aaaa-bbbb-cccc-000000000001.jsonl"),
        "{\"type\":\"user\",\"cwd\":\"/Users/tester/Github/wakefx\"}\n",
    )
    .unwrap();
    fs::write(
        project.join("memory").join("folded.md"),
        "---\nname: folded\ndescription: >\n  Prefers pnpm over npm,\n  and never runs db:push\nmetadata:\n  type: feedback\n---\n\nbody\n",
    )
    .unwrap();
    let long = "x".repeat(300);
    fs::write(
        project.join("memory").join("long.md"),
        format!("---\nname: long\ndescription: {long}\n---\n\nbody\n"),
    )
    .unwrap();
    let adapter = ClaudeAdapter::new().with_custom_root(root.path().to_path_buf());
    let docs = all_memories(&adapter).unwrap();
    let titles: Vec<&str> = docs.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles[0], "Prefers pnpm over npm, and never runs db:push");
    assert!(
        titles[1].chars().count() <= 121 && titles[1].ends_with('…'),
        "{}",
        titles[1]
    );
}

/// Claude 记忆的锚点是项目目录里最新的**非空**会话:零字节的 jsonl(刚起的会话)
/// 进不了库,拿它当锚点整组记忆就落 Unknown project
#[test]
fn claude_memory_anchor_skips_empty_sessions() {
    setup();
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("-Users-tester-Github-wakefx");
    fs::create_dir_all(project.join("memory")).unwrap();
    fs::write(project.join("memory").join("MEMORY.md"), "# notes\n").unwrap();
    fs::write(
        project.join("11111111-aaaa-bbbb-cccc-000000000001.jsonl"),
        "{\"type\":\"user\",\"cwd\":\"/Users/tester/Github/wakefx\"}\n",
    )
    .unwrap();
    fs::write(
        project.join("ffffffff-aaaa-bbbb-cccc-00000000000f.jsonl"),
        "",
    )
    .unwrap();
    let adapter = ClaudeAdapter::new().with_custom_root(root.path().to_path_buf());
    let docs = all_memories(&adapter).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(
        docs[0].session_key,
        "claude-code:11111111-aaaa-bbbb-cccc-000000000001"
    );
}

/// Codex:memories/*.md 是用户级;memories_1.sqlite 的 stage1_outputs 逐线程一行,
/// 挂到 codex:<thread_id>;空摘要的线程不列;没有 home 的裸目录为空
#[test]
fn codex_lists_user_and_thread_memories() {
    setup();
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("sessions")).unwrap();
    fs::create_dir_all(home.path().join("memories")).unwrap();
    fs::write(
        home.path().join("memories").join("user-preferences.md"),
        "# User preferences\n\nConcise replies.\n",
    )
    .unwrap();
    let db = rusqlite::Connection::open(home.path().join("memories_1.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE stage1_outputs (
            thread_id TEXT PRIMARY KEY, source_updated_at INTEGER NOT NULL,
            raw_memory TEXT, rollout_summary TEXT, rollout_slug TEXT,
            generated_at INTEGER NOT NULL, usage_count INTEGER, last_usage INTEGER,
            selected_for_phase2 INTEGER NOT NULL DEFAULT 0,
            selected_for_phase2_source_updated_at INTEGER);
         INSERT INTO stage1_outputs VALUES ('t-0001', 1, 'Prefers rustfmt before commits',
            'Fixed the scanner finale contract', 'scanner-finale', 1786100000, NULL, NULL, 0, NULL);
         INSERT INTO stage1_outputs VALUES ('t-0002', 1, '', '', NULL, 1786100001, NULL, NULL, 0, NULL);
         INSERT INTO stage1_outputs VALUES ('t-0003', 1, NULL, 'Only a summary, memory column NULL',
            'nullable-row', '2026-09-21T10:00:00Z', NULL, NULL, 0, NULL);",
    )
    .unwrap();
    drop(db);

    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let docs = all_memories(&adapter).unwrap();
    assert_eq!(docs.len(), 3, "空摘要空记忆的线程不列: {docs:?}");
    // 列的可空性与时间格式是推断的:NULL 正文列与 ISO 文本时间的行照样列,别的行不受影响
    let nullable = &docs[2];
    assert_eq!(
        (nullable.session_key.as_str(), nullable.title.as_str()),
        ("codex:t-0003", "nullable-row")
    );
    assert!(nullable.body.contains("Only a summary") && nullable.updated_at > 1_786_100_000_000);
    let user = &docs[0];
    assert_eq!(
        (user.scope, user.title.as_str()),
        (MemoryScope::User, "user-preferences.md")
    );
    assert!(user.project_path.is_empty() && user.session_key.is_empty());
    let thread = &docs[1];
    assert_eq!(thread.scope, MemoryScope::Thread);
    assert_eq!(thread.session_key, "codex:t-0001");
    assert_eq!(thread.title, "scanner-finale");
    assert!(
        thread.body.contains("Fixed the scanner finale contract")
            && thread.body.contains("rustfmt")
    );
    assert_eq!(thread.updated_at, 1_786_100_000_000, "秒换算成毫秒");
    // 非 UTF-8 的文件不是记忆:跳过它,别的照列(指纹变了才重读,新文件即新指纹)
    fs::write(
        home.path().join("memories").join("blob.md"),
        [0xff, 0xfe, 0x00],
    )
    .unwrap();
    let docs_again = all_memories(&adapter).unwrap();
    assert_eq!(docs_again.len(), 3, "{docs_again:?}");
    // 自定义根只选了 sessions 目录:没有 home,不摸父目录里的 memories
    let sessions_only = CodexAdapter::new().with_custom_root(home.path().join("sessions"));
    assert!(
        all_memories(&sessions_only).unwrap().is_empty(),
        "sessions 目录当根时不得越界读父目录的记忆"
    );
    // 库在但读不出(不是 SQLite 文件)= 不知道:整家报 Err、不缓存,scanner 跳过该组;
    // 缓存成"没有"会把库里的线程记忆整组删掉。库换回好的(戳变了)立刻恢复
    let db_path = home.path().join("memories_1.sqlite");
    let good = fs::read(&db_path).unwrap();
    fs::write(&db_path, b"not a sqlite database").unwrap();
    // 缓存戳是毫秒级 mtime:上一次读到覆写之间不到一毫秒时戳没变、拿到的是缓存的好结果,
    // CI 与本机都红过。把 mtime 明确往前拨,不赌时钟
    touch_forward(&db_path, 2);
    assert!(
        all_memories(&adapter).is_err(),
        "memories_1.sqlite 读不出必须报 Err 而不是当成空"
    );
    fs::write(&db_path, good).unwrap();
    touch_forward(&db_path, 4);
    assert_eq!(all_memories(&adapter).unwrap().len(), 3);
    assert!(
        thread.path.ends_with("memories_1.sqlite#t-0001"),
        "{}",
        thread.path
    );
    assert_eq!(thread.key, format!("codex:{}", thread.path));

    // 没有 home 证据的目录:memories 自然为空,不报错
    let bare = CodexAdapter::new().with_custom_root(home.path().join("elsewhere"));
    assert!(all_memories(&bare).unwrap().is_empty());
}

/// 没装 Hermes / Cursor(库不在、表不在)= **确定没有**父子关系(Some 空);只有库在但读不出
/// 才是"不知道"(None)。原先一律 None,没装这两家的机器每轮都把它们(本地真实的 /branch、
/// 子代理)的关系冻住、永不自愈(2026-09-22 review)
#[test]
fn missing_parent_link_stores_mean_no_links_not_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let hermes = HermesAdapter::new().with_custom_root(dir.path().join("nope"));
    assert_eq!(hermes.parent_links(), Some(Vec::new()));
    let cursor = CursorIdeAdapter::new().with_custom_root(dir.path().join("cursor-nope"));
    assert_eq!(cursor.parent_links(), Some(Vec::new()));
}

// ---------------------------------------------------------------- Grok Bot

const GB_ADA: &str = "b0000001-aaaa-bbbb-cccc-000000000001";
const GB_CREW: &str = "b0000002-aaaa-bbbb-cccc-000000000002";
const GB_SCOUT: &str = "b0000003-aaaa-bbbb-cccc-000000000003";
const GB_OLD: &str = "b0000004-aaaa-bbbb-cccc-000000000004";
const GB_ORPHAN: &str = "b0000009-aaaa-bbbb-cccc-000000000009";

/// 列表里的副本(`card = false`)或卡片(`card = true`)引用
fn grok_bot_ref(id: &str, card: bool) -> SessionFileRef {
    GrokBotAdapter::new()
        .list_session_files()
        .expect("grok bot list")
        .into_iter()
        .find(|r| r.native_id == id && r.file_path.contains('#') == card)
        .unwrap_or_else(|| panic!("grok bot {id} (card: {card}) not listed"))
}

fn texts(mainline: &[TranscriptMessage]) -> Vec<(Role, MessageKind, &str)> {
    mainline
        .iter()
        .map(|m| (m.role, m.kind, m.text.as_str()))
        .collect()
}

#[test]
fn grok_bot_parse_contract() {
    let env = setup();
    let adapter = GrokBotAdapter::new();
    assert_eq!(adapter.data_roots(), vec![env.grok_bot_store.clone()]);

    // 有副本的四个对话(一个已不在侧栏)+ 侧栏四行各一张卡片;不相干的切片、写到一半的 .tmp
    // 都不算。同一对话副本恒胜
    let refs = adapter.list_session_files().expect("grok bot list");
    let mut listed: Vec<(&str, bool)> = refs
        .iter()
        .map(|r| (r.native_id.as_str(), r.file_path.contains('#')))
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        vec![
            (GB_ADA, false),
            (GB_ADA, true),
            (GB_CREW, false),
            (GB_CREW, true),
            (GB_SCOUT, true),
            (GB_OLD, false),
            (GB_OLD, true),
            (GB_ORPHAN, false),
        ]
    );
    for r in &refs {
        assert_eq!(
            adapter.dedup_rank(&r.file_path),
            u8::from(r.file_path.contains('#'))
        );
    }

    // 截过头的副本:前面补一句说明,时间与标题取侧栏那一行
    let ada = adapter
        .parse_transcript(&grok_bot_ref(GB_ADA, false))
        .expect("ada");
    assert_eq!(ada.meta.key, format!("grok-bot:{GB_ADA}"));
    assert_eq!(ada.meta.title, "Ada");
    assert_eq!(
        ada.meta.created_at, 1786000000000,
        "bot 建出来的时刻,不是副本里第一条"
    );
    assert_eq!(ada.meta.updated_at, 1786000190000);
    assert_eq!(ada.meta.project_name, "Unknown project");
    assert!(!ada.meta.archived);
    assert_eq!(ada.unknown_line_count, 0);
    use MessageKind::{Meta, Text};
    assert_eq!(
        texts(&ada.mainline),
        vec![
            (
                Role::System,
                Text,
                "── Earlier messages of this conversation are only in Grok Bot ──"
            ),
            (
                Role::User,
                Text,
                "[image: launch-plan.png]\n\nTurn this launch plan into a checklist"
            ),
            (
                Role::Assistant,
                Text,
                "Here is the checklist:\n\n1. Freeze the release branch\n2. Write the changelog\n\n[image: timeline chart]"
            ),
            (
                Role::Assistant,
                Text,
                "Which day should it ship?\n\n- Tuesday\n- Thursday — after the freeze\n\nAnswer: Tuesday"
            ),
            (Role::System, Meta, "Automation created: Daily launch digest"),
            (Role::Assistant, Text, "Asked to connect Gmail"),
            (
                Role::Assistant,
                Text,
                "Requested a secret: Release token\n\nNeeded to publish the release\n\nProvided"
            ),
            (
                Role::Assistant,
                Text,
                "Email draft: Launch checklist\nTo: team@example.invalid\n\nThe checklist is attached.\n\nStatus: sent"
            ),
            (
                Role::Assistant,
                Text,
                "**Message to Scout**\n\nWatch for competitor launches on Tuesday"
            ),
            (Role::Assistant, Text, "**Message from Scout**\n\nWill do"),
            (Role::System, Text, "Ada was updated"),
        ]
    );
    // 工具调用挂到它前面那条 bot 消息上;流式中的空占位不成消息
    let tools = &ada.mainline[2].tool_calls;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "web_search");
    assert_eq!(tools[0].input_preview, "wake launch checklist");
    assert_eq!(ada.meta.message_count, 8, "系统消息与事件不算");
    // 对话本体在云端,删除只隐藏、不动任何文件
    assert!(adapter.session_paths(&ada.meta).is_empty());

    // 群聊:每条 bot 消息带上是哪个 bot 发的
    let crew = adapter
        .parse_transcript(&grok_bot_ref(GB_CREW, false))
        .expect("crew");
    assert_eq!(crew.meta.title, "Launch crew");
    assert_eq!(
        texts(&crew.mainline),
        vec![
            (Role::User, Text, "What should we post today?"),
            (
                Role::Assistant,
                Text,
                "**Ada**\n\nA thread about the launch"
            ),
            (
                Role::Assistant,
                Text,
                "**Scout**\n\nCompetitors are quiet today"
            ),
        ]
    );

    // 从侧栏藏起来的 bot 归档;侧栏里已没有的旧副本照列,标题退回第一句话
    let old = adapter
        .parse_session(&grok_bot_ref(GB_OLD, false))
        .expect("old");
    assert!(old.meta.archived);
    assert_eq!(old.meta.title, "Old helper");
    let orphan = adapter
        .parse_session(&grok_bot_ref(GB_ORPHAN, false))
        .expect("orphan");
    assert_eq!(orphan.meta.title, "Summarize yesterday's notes");
    assert_eq!(orphan.meta.created_at, 1785800000000);

    // 副本被清掉的对话:卡片承载描述与最后一条预览
    let scout = adapter
        .parse_transcript(&grok_bot_ref(GB_SCOUT, true))
        .expect("scout card");
    assert_eq!(scout.meta.title, "Scout");
    assert_eq!(scout.meta.created_at, 1785500000000);
    assert_eq!(scout.meta.updated_at, 1785600000000);
    assert_eq!(scout.meta.message_count, 0);
    assert_eq!(
        texts(&scout.mainline),
        vec![(
            Role::System,
            Text,
            "Watches competitor launches\n\nLast message: Nothing new from the usual suspects\n\nGrok Bot no longer caches this conversation on this computer — only its last message is available in Wake."
        )]
    );

    // 列表文件不是会话;它变了,同账号的副本要重比(watcher 经 ref_dependents 拿到),卡片按它
    // 此刻列着的对账(sessions_in)
    let roster = common::grok_bot_roster_path(&env.grok_bot_store);
    assert!(adapter.file_ref(&roster).is_none());
    let card = grok_bot_ref(GB_SCOUT, true);
    let back = adapter
        .file_ref(Path::new(&card.file_path))
        .expect("卡片的虚拟路径");
    assert_eq!(
        (back.native_id.as_str(), back.mtime_ms, back.size),
        (GB_SCOUT, card.mtime_ms, card.size)
    );
    let (cards, replicas): (Vec<&SessionFileRef>, Vec<&SessionFileRef>) =
        refs.iter().partition(|r| r.file_path.contains('#'));
    let mut deps = adapter.ref_dependents(&roster);
    deps.sort();
    let mut expect: Vec<PathBuf> = replicas
        .iter()
        .map(|r| PathBuf::from(&r.file_path))
        .collect();
    expect.sort();
    assert_eq!(deps, expect);
    let stamps = |refs: Vec<&SessionFileRef>| {
        let mut out: Vec<(String, i64, i64)> = refs
            .into_iter()
            .map(|r| (r.file_path.clone(), r.mtime_ms, r.size))
            .collect();
        out.sort();
        out
    };
    let listed = adapter.sessions_in(&roster).expect("列表文件装着卡片");
    assert_eq!(stamps(listed.iter().collect()), stamps(cards));
    let replica = grok_bot_ref(GB_ADA, false);
    assert!(adapter
        .ref_dependents(Path::new(&replica.file_path))
        .is_empty());
    assert!(adapter.sessions_in(Path::new(&replica.file_path)).is_none());
}

/// 编码后超过 240 字符的键,app 把文件名换成摘要、键写在首行(`.kblob`);自定义 location 选
/// userData 目录、缓存目录本身或者它的一份拷贝都认
#[test]
fn grok_bot_reads_framed_keys_and_custom_roots() {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let user_data = tmp.path().join("Grok Bot");
    let store = user_data.join("sand-client-persistence");
    fs::create_dir_all(&store).unwrap();
    let account = format!("auth0%7C{}", "x".repeat(150));
    let framed = |name: &str, key: &str, value: &str| {
        let key = serde_json::to_string(key).unwrap();
        fs::write(store.join(name), format!("{key}\n{value}")).unwrap();
    };
    framed(
        "rosterdigest.kblob",
        &common::grok_bot_roster_key(&account),
        r#"{"schemaVersion":4,"value":{"rows":[{"id":"c1","name":"Framed","description":"","createdAt":1786000000000,"lastActivityAt":1786000060000,"isHiddenFromSidebar":false,"lastEntry":{"kind":"text","text":"ok"}}]}}"#,
    );
    framed(
        "replicadigest.kblob",
        &common::grok_bot_replica_key(&account, "c1"),
        r#"{"schemaVersion":1,"value":{"entries":[{"kind":"message","id":"m1","seq":1,"timestampMs":1786000000000,"role":"user","content":"hello"},{"kind":"send-message","id":"m2","seq":2,"timestampMs":1786000060000,"message":{"type":"text","content":"hi"}}],"persistedAt":1786000060000}}"#,
    );
    for chosen in [user_data.clone(), store.clone()] {
        let adapter = GrokBotAdapter::new().with_custom_root(chosen);
        assert_eq!(adapter.data_roots(), vec![store.clone()]);
        let refs = adapter.list_session_files().expect("list");
        let replica = refs
            .iter()
            .find(|r| !r.file_path.contains('#'))
            .expect("framed replica");
        assert_eq!(replica.native_id, "c1");
        assert_eq!(adapter.parse_session(replica).unwrap().meta.title, "Framed");
        let back = adapter.file_ref(Path::new(&replica.file_path)).unwrap();
        assert_eq!((back.mtime_ms, back.size), (replica.mtime_ms, replica.size));
        let card = refs
            .iter()
            .find(|r| r.file_path.contains('#'))
            .expect("card");
        assert_eq!(adapter.parse_session(card).unwrap().meta.title, "Framed");
    }
    // 直接放着存储文件的拷贝(目录名不是 sand-client-persistence)用它本身
    let copy = tmp.path().join("grok-bot-backup");
    common::copy_tree(&store, &copy);
    assert_eq!(
        GrokBotAdapter::new()
            .with_custom_root(copy.clone())
            .data_roots(),
        vec![copy]
    );
}

/// Alma:`chat_threads.db` 一个库。按 `activePath` 读当前显示的那一支(编辑、重新生成换下来的不读、
/// 不算 token);无痕与空线程不列;分支开头复制来的消息折成一条;后台运行、定时任务标 spawned;
/// Alma 自建的对话目录与内置 Default 工作区不算项目;Task 子代理的消息不在主线上
#[test]
fn alma_parse_contract() {
    let env = setup();
    let adapter = AlmaAdapter::new();
    let listed = adapter.list_session_files().expect("alma list");
    let mut ids: Vec<&str> = listed.iter().map(|r| r.native_id.as_str()).collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            "alma-branch",
            "alma-cron",
            "alma-main",
            "alma-run",
            "alma-session"
        ]
    );
    assert!(listed
        .iter()
        .all(|r| r.file_path == format!("{}#{}", env.alma_db.display(), r.native_id)));

    let r = db_ref(AgentId::Alma, &env.alma_db, "alma-main");
    let s = adapter.parse_session(&r).expect("alma parse_session");
    let t = adapter.parse_transcript(&r).expect("alma parse_transcript");
    assert_eq!(s.meta.key, "alma:alma-main");
    assert_eq!(s.meta.title, "Alma 扫码修复");
    assert_eq!(s.meta.model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(s.meta.project_path, "/Users/tester/Github/wakefx");
    // 当前显示那一支:a1 的 100 + a2b 的 300;编辑前的回答与重新生成的那一版不算
    assert_eq!(s.meta.tokens_used, Some(400));
    // usage_records 一行一次调用:input 里含着缓存读写,模型取冒号后面那段
    assert_usage(
        &s,
        &[
            "2026-12-14T09:00:10Z gpt-6.3-astra in=90 out=10",
            "2026-12-14T09:08:10Z gpt-6.3-astra in=50 out=20 w=30 r=200",
        ],
    );
    assert_eq!(s.meta.created_at, ms("2026-12-14T09:00:00Z"));
    assert_eq!(s.meta.updated_at, ms("2026-12-14T09:10:00Z"));
    assert!(!s.meta.spawned);
    assert_eq!(s.meta.source, None);
    assert_eq!(s.unknown_line_count, 0);
    assert_eq!(
        t.mainline
            .iter()
            .map(|m| (m.role, m.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (Role::User, "Alma 看看二维码为什么闪退"),
            (Role::Assistant, "我先查一下。\n\n是依赖数组的问题。"),
            (Role::User, "编辑后的追问"),
            (Role::Assistant, "编辑后的回答"),
        ]
    );
    // 图片从缓存目录读出来;扫描不解码,留 [image] 占位
    assert_eq!(t.mainline[0].images.len(), 1);
    assert!(s.units[0].text.contains("[image]"));
    let a = &t.mainline[1];
    assert_eq!(a.thinking.as_deref(), Some("先看组件源码"));
    assert_eq!(a.model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(
        a.tool_calls
            .iter()
            .map(|c| (c.name.as_str(), c.output.as_deref(), c.is_error))
            .collect::<Vec<_>>(),
        vec![
            ("Bash", Some("src/Qr.tsx:12"), false),
            ("mcp_search", Some("timeout"), true),
        ]
    );
    assert!(a.tool_calls[0].input_preview.contains("rg useEffect"));
    assert!(!s
        .units
        .iter()
        .any(|u| u.text.contains("编辑前") || u.text.contains("重新生成")));

    // 分支:开头复制来的两条折成一条,token 只算分支自己的那次调用
    let branch_ref = db_ref(AgentId::Alma, &env.alma_db, "alma-branch");
    let branch = adapter.parse_transcript(&branch_ref).unwrap();
    assert_eq!(
        roles_kinds(&branch.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(branch.mainline[0]
        .text
        .contains("2 messages inherited from the parent thread"));
    assert_eq!(branch.mainline[1].text, "分支里的新问题");
    assert_eq!(branch.meta.tokens_used, Some(50));
    assert_eq!(branch.meta.title, "Branch of Alma 扫码修复 - 编辑后的追问");
    assert!(!branch.meta.spawned);

    // agent 自己开的:后台运行与定时任务;内置 Default 工作区不算项目
    let run = adapter
        .parse_session(&db_ref(AgentId::Alma, &env.alma_db, "alma-run"))
        .unwrap();
    assert!(run.meta.spawned);
    assert_eq!(run.meta.source.as_deref(), Some("dispatch"));
    assert_eq!(run.meta.project_path, "");
    let cron = adapter
        .parse_session(&db_ref(AgentId::Alma, &env.alma_db, "alma-cron"))
        .unwrap();
    assert!(cron.meta.spawned);
    assert_eq!(cron.meta.source.as_deref(), Some("cron"));
    assert_eq!(cron.meta.project_path, "");

    // 单建的对话目录不算项目;还叫 New Chat 的取首条提问;没有 activePath 按时间全列,子代理的消息不在里面
    let session_ref = db_ref(AgentId::Alma, &env.alma_db, "alma-session");
    let session = adapter.parse_transcript(&session_ref).unwrap();
    assert_eq!(session.meta.title, "会话目录里的第一句");
    assert_eq!(session.meta.project_path, "");
    assert_eq!(
        session
            .mainline
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        vec!["会话目录里的第一句", "会话目录里的回答"]
    );

    // 关系记在子线程那一行;分支比原线程活得久,后台运行随父线程走
    assert_eq!(
        sorted_links(&adapter),
        vec![
            ("alma:alma-branch".to_string(), "alma:alma-main".to_string()),
            ("alma:alma-run".to_string(), "alma:alma-main".to_string()),
        ]
    );
    assert!(adapter.parent_links_in_child());
    assert!(adapter.child_outlives_parent(&branch_ref.file_path));
    assert!(
        !adapter.child_outlives_parent(&db_ref(AgentId::Alma, &env.alma_db, "alma-run").file_path)
    );
}

/// 只改线程行的那几样(切换显示的版本、改名;Alma 写 metadata 时还跳过 updated_at)也要让列表的
/// 变更戳变:并进 size 的指纹
#[test]
fn alma_switching_the_shown_version_changes_the_stamp() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("chat_threads.db");
    common::build_alma_db(&db, &dir.path().join("workspaces").join("default"));
    let adapter = AlmaAdapter::new().with_custom_root(dir.path().to_path_buf());
    let stamp = |adapter: &dyn AgentAdapter| {
        let r = adapter
            .list_session_files()
            .unwrap()
            .into_iter()
            .find(|r| r.native_id == "alma-main")
            .unwrap();
        (r.mtime_ms, r.size)
    };
    let before = stamp(adapter.as_ref());
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE chat_threads SET metadata = ?1 WHERE id = 'alma-main'",
        [r#"{"activePath":["alma-main--u1","alma-main--a1","alma-main--u2","alma-main--a2r"]}"#],
    )
    .unwrap();
    drop(conn);
    touch_forward(&db, 5);
    let fresh = AlmaAdapter::new().with_custom_root(dir.path().to_path_buf());
    let after = stamp(fresh.as_ref());
    assert_eq!(before.0, after.0, "updated_at 没动");
    assert_ne!(before.1, after.1, "显示的版本换了,戳要变");
    let t = fresh
        .parse_transcript(&db_ref(AgentId::Alma, &db, "alma-main"))
        .unwrap();
    assert_eq!(t.mainline.last().unwrap().text, "重新生成的回答");
    assert_eq!(t.meta.tokens_used, Some(2100));
}

/// 解析要读、却动不了 updated_at 的几样也进变更戳:用量晚写一行、后台运行的种类改了、原线程在
/// Alma 里删了(分支开头复制来的那段随之照原样列出)。库整个挪走后,同一个实例不再交出旧清单
#[test]
fn alma_stamp_follows_what_parsing_reads() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("chat_threads.db");
    common::build_alma_db(&db, &dir.path().join("workspaces").join("default"));
    let adapter = AlmaAdapter::new().with_custom_root(dir.path().to_path_buf());
    let stamp = |id: &str| {
        let r = adapter
            .list_session_files()
            .unwrap()
            .into_iter()
            .find(|r| r.native_id == id)
            .unwrap();
        (r.mtime_ms, r.size)
    };
    let mut secs = 0;
    let mut change = |id: &str, sql: &str| {
        let before = stamp(id);
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        secs += 5;
        touch_forward(&db, secs);
        let after = stamp(id);
        assert_eq!(before.0, after.0, "{id}: updated_at 没动");
        assert_ne!(before.1, after.1, "{id}: 戳要变");
    };
    change(
        "alma-cron",
        "INSERT INTO usage_records (id, message_id, thread_id, model, provider_id, date, input_tokens, output_tokens, total_tokens, timestamp, created_at) VALUES
            ('ur-6', 'alma-cron--k2', 'alma-cron', 'codex-acp:gpt-6.3-astra', 'codex-acp', '2026-12-14', 9, 1, 10, '2026-12-14T09:40:30.000Z', '2026-12-14T09:40:30.000Z')",
    );
    change(
        "alma-run",
        r#"UPDATE chat_threads SET metadata = '{"personalRun":{"runId":"run-1","kind":"inbound","parentThreadId":"alma-main"}}' WHERE id = 'alma-run'"#,
    );
    change(
        "alma-branch",
        "DELETE FROM chat_messages WHERE thread_id = 'alma-main';
         DELETE FROM chat_threads WHERE id = 'alma-main';",
    );
    let read = |id: &str| {
        adapter
            .parse_transcript(&db_ref(AgentId::Alma, &db, id))
            .unwrap()
    };
    assert_eq!(read("alma-cron").meta.tokens_used, Some(10));
    assert_eq!(read("alma-run").meta.source.as_deref(), Some("inbound"));
    let branch = read("alma-branch");
    assert_eq!(
        branch
            .mainline
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "Alma 看看二维码为什么闪退",
            "是依赖数组的问题。",
            "分支里的新问题",
            "分支里的回答"
        ]
    );
    assert_eq!(branch.meta.tokens_used, Some(50));

    fs::rename(&db, dir.path().join("moved.db")).unwrap();
    assert!(adapter.list_session_files().unwrap().is_empty());
    assert_eq!(adapter.parent_links(), Some(Vec::new()));
}

/// 老库没有后加的那几列与 usage_records:照样列出、读得出,token 退成没有
#[test]
fn alma_degrades_on_old_schema() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("chat_threads.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE chat_threads (id TEXT PRIMARY KEY, title TEXT NOT NULL, model TEXT,
            metadata TEXT DEFAULT '{}', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        CREATE TABLE chat_messages (id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, parent_id TEXT,
            depth INTEGER NOT NULL DEFAULT 0, message TEXT NOT NULL, timestamp TEXT NOT NULL,
            metadata TEXT DEFAULT '{}', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        INSERT INTO chat_threads VALUES ('old-1', '老库的线程', 'openai:gpt-5', '{}',
            '2026-01-01T00:00:00.000Z', '2026-01-01T00:01:00.000Z');
        INSERT INTO chat_messages VALUES
            ('old-1--u', 'old-1', NULL, 0, '{"id":"u","role":"user","parts":[{"type":"text","text":"老库里的提问"}]}',
             '2026-01-01T00:00:01.000Z', '{}', '2026-01-01T00:00:01.000Z', '2026-01-01T00:00:01.000Z'),
            ('old-1--a', 'old-1', 'old-1--u', 1, '{"id":"a","role":"assistant","parts":[{"type":"text","text":"老库里的回答"},{"type":"brand-new-part"}]}',
             '2026-01-01T00:00:30.000Z', '{}', '2026-01-01T00:00:30.000Z', '2026-01-01T00:00:30.000Z');
        "#,
    )
    .unwrap();
    drop(conn);
    let adapter = AlmaAdapter::new().with_custom_root(db.clone());
    let listed = adapter.list_session_files().unwrap();
    assert_eq!(listed.len(), 1);
    let s = adapter.parse_session(&listed[0]).unwrap();
    assert_eq!(s.meta.title, "老库的线程");
    assert_eq!(s.meta.model.as_deref(), Some("gpt-5"));
    assert_eq!(s.meta.tokens_used, None);
    assert_eq!(s.meta.message_count, 2);
    // 不认识的 part 记一笔未知行
    assert_eq!(s.unknown_line_count, 1);
}

/// 用量记录的明细列是陆续加的:老一点的库有模型、时间、输入输出,没有两列缓存。在的列照用,
/// 不因为缺一列就连那次调用的模型和时间一起不要(2026-12-25 Codex review)
#[test]
fn alma_reads_the_usage_columns_that_are_there() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("chat_threads.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE chat_threads (id TEXT PRIMARY KEY, title TEXT NOT NULL, model TEXT,
            metadata TEXT DEFAULT '{}', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        CREATE TABLE chat_messages (id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, parent_id TEXT,
            depth INTEGER NOT NULL DEFAULT 0, message TEXT NOT NULL, timestamp TEXT NOT NULL,
            metadata TEXT DEFAULT '{}', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
        CREATE TABLE usage_records (id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
            thread_id TEXT NOT NULL, model TEXT, input_tokens INTEGER DEFAULT 0,
            output_tokens INTEGER DEFAULT 0, total_tokens INTEGER DEFAULT 0, timestamp TEXT NOT NULL);
        INSERT INTO chat_threads VALUES ('mid-1', '半新的库', 'openai:gpt-6', '{}',
            '2026-01-01T00:00:00.000Z', '2026-01-02T00:01:00.000Z');
        INSERT INTO chat_messages VALUES
            ('mid-1--u', 'mid-1', NULL, 0, '{"id":"u","role":"user","parts":[{"type":"text","text":"先问一句"}]}',
             '2026-01-01T00:00:01.000Z', '{}', '2026-01-01T00:00:01.000Z', '2026-01-01T00:00:01.000Z'),
            ('mid-1--a', 'mid-1', 'mid-1--u', 1, '{"id":"a","role":"assistant","parts":[{"type":"text","text":"答一句"}]}',
             '2026-01-01T00:00:30.000Z', '{}', '2026-01-01T00:00:30.000Z', '2026-01-01T00:00:30.000Z');
        INSERT INTO usage_records VALUES
            ('ur-1', 'mid-1--a', 'mid-1', 'openai:gpt-5-mini', 90, 10, 100, '2026-01-01T00:00:29.000Z');
        "#,
    )
    .unwrap();
    drop(conn);
    let adapter = AlmaAdapter::new().with_custom_root(db);
    let listed = adapter.list_session_files().unwrap();
    let s = adapter.parse_session(&listed[0]).unwrap();
    assert_eq!(s.meta.tokens_used, Some(100));
    // 那次调用自己的模型与时间,不是会话最后用的模型、也不是消息的时间
    assert_usage(&s, &["2026-01-01T00:00:29Z gpt-5-mini in=90 out=10"]);
}

/// 自定义 location:选数据目录或库文件本身都行;库不在是确定没有(读不出的库在共用的
/// `unreadable_session_databases_freeze_instead_of_emptying` 里)
#[test]
fn alma_custom_root_shapes() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("chat_threads.db");
    let base = AlmaAdapter::new();
    assert_eq!(
        base.with_custom_root(dir.path().to_path_buf()).data_roots(),
        vec![db.clone()]
    );
    assert_eq!(
        base.with_custom_root(db.clone()).data_roots(),
        vec![db.clone()]
    );
    // 库不在:确定没有
    let missing = base.with_custom_root(db);
    assert!(missing.list_session_files().unwrap().is_empty());
    assert_eq!(missing.parent_links(), Some(Vec::new()));
}

/// Codex:Alma 经 ACP 开的会话,用户消息前面塞着 Alma 的系统提示(首轮)与每轮的上下文——
/// 拆成 Meta、不当提问,来由写 Alma,会话记成上下文里写着的那个 Alma 线程的副本(分支的副本里先有
/// 原线程、后有分支自己的,取最后一处)
#[test]
fn codex_recognizes_alma_driven_sessions() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let rollout = dir
        .path()
        .join("rollout-2026-12-14T17-02-47-01a273ca-4b9a-7ee1-b495-282f0b2d85c3.jsonl");
    let lines = [
        r#"{"timestamp":"2026-12-14T09:02:47.213Z","type":"session_meta","payload":{"id":"01a273ca-4b9a-7ee1-b495-282f0b2d85c3","timestamp":"2026-12-14T09:02:47.213Z","cwd":"/Users/tester/Documents/Alma/2026-12-14/chat-x","originator":"@agentclientprotocol/codex-acp","cli_version":"0.177.4","source":"vscode"}}"#,
        r##"{"timestamp":"2026-12-14T09:02:50.054Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n\n<INSTRUCTIONS>\nalways response in Chinese\n</INSTRUCTIONS>"}]}}"##,
        r#"{"timestamp":"2026-12-14T09:02:50.063Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"System: You are running inside Alma, a desktop app: the user talks to you through Alma's chat window."},{"type":"input_text","text":"[Context: <reminder>Authoritative Local DateTime: 2026-12-14 17:02:41</reminder>\n\nTHREAD ID - Your current thread ID is: alma-main. Use this when creating thread-specific files.]\n\n[Message sent-at: 2026-12-14 17:02:40]"},{"type":"input_text","text":"你好"}]}}"#,
        r#"{"timestamp":"2026-12-14T09:02:52.968Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"你好呀!"}]}}"#,
        r#"{"timestamp":"2026-12-14T09:44:08.324Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"[Context: <reminder>Authoritative Local DateTime: 2026-12-14 17:42:41</reminder>\n\nTHREAD ID - Your current thread ID is: alma-branch. Use this when creating thread-specific files.\n\nPARENT THREAD — This conversation was forked from thread \"你好\" (alma-main).]\n\n[Message sent-at: 2026-12-14 17:42:41]"},{"type":"input_text","text":"你好啊"}]}}"#,
        r#"{"timestamp":"2026-12-14T09:44:42.567Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"又见面啦"}]}}"#,
    ];
    fs::write(&rollout, lines.join("\n") + "\n").unwrap();
    let r = SessionFileRef {
        agent: AgentId::Codex,
        native_id: "01a273ca-4b9a-7ee1-b495-282f0b2d85c3".into(),
        file_path: rollout.to_string_lossy().into_owned(),
        mtime_ms: 1,
        size: 1,
    };
    let adapter = CodexAdapter::new();
    let s = adapter.parse_session(&r).unwrap();
    let t = adapter.parse_transcript(&r).unwrap();
    assert_eq!(s.copy_of, Some((AgentId::Alma, "alma-branch".to_string())));
    assert_eq!(s.meta.title, "你好");
    assert_eq!(s.meta.source.as_deref(), Some("Alma"));
    let users: Vec<&str> = t
        .mainline
        .iter()
        .filter(|m| m.role == Role::User && m.kind == MessageKind::Text)
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(users, vec!["你好", "你好啊"]);
    // Alma 塞的上下文各成一条 Meta(首轮的系统提示与上下文并成一条),排在各自那句提问前面
    let metas: Vec<&TranscriptMessage> = t
        .mainline
        .iter()
        .filter(|m| {
            m.text.starts_with("System: You are running inside Alma")
                || m.text.starts_with("[Context: ")
        })
        .collect();
    assert_eq!(metas.len(), 2);
    assert!(metas.iter().all(|m| m.kind == MessageKind::Meta));
    assert!(!s
        .units
        .iter()
        .any(|u| u.text.contains("running inside Alma")));

    // 不是 Alma 开的会话,以 "[Context: " 开头、没有线程 id 的话照常是提问,也不是副本
    let plain = dir
        .path()
        .join("rollout-2026-12-14T18-00-00-01a273ca-0000-7ee1-b495-282f0b2d85c3.jsonl");
    fs::write(
        &plain,
        [
            lines[0].replace("@agentclientprotocol/codex-acp", "codex_cli_rs"),
            r#"{"timestamp":"2026-12-14T10:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"[Context: 这是我自己写的话]"}]}}"#.to_string(),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let plain_ref = SessionFileRef {
        file_path: plain.to_string_lossy().into_owned(),
        ..r
    };
    let p = adapter.parse_session(&plain_ref).unwrap();
    assert_eq!(p.copy_of, None);
    assert_eq!(p.meta.title, "[Context: 这是我自己写的话]");

    // 命令行里的会话贴了一段真的 Alma 上下文来排查:不是 ACP 起的,照常是提问、不算副本
    let pasted = dir
        .path()
        .join("rollout-2026-12-14T18-10-00-01a273ca-1111-7ee1-b495-282f0b2d85c3.jsonl");
    fs::write(
        &pasted,
        [
            lines[0].replace("@agentclientprotocol/codex-acp", "codex_cli_rs"),
            lines[4].to_string(),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let pasted_ref = SessionFileRef {
        file_path: pasted.to_string_lossy().into_owned(),
        ..plain_ref.clone()
    };
    let p = adapter.parse_session(&pasted_ref).unwrap();
    assert_eq!(p.copy_of, None);
    assert_eq!(p.meta.source.as_deref(), Some("CLI"));
    assert!(p.units.iter().any(|u| u.text.contains("THREAD ID")));

    // Codex 派出的子线程:Alma 的上下文只在复制来的父线程历史里,它自己干的活只有这一份,不算副本
    let child = dir
        .path()
        .join("rollout-2026-12-14T17-55-50-01a273fa-e02b-79f2-9411-0e751493503d.jsonl");
    let inherited = lines[2].replacen('{', r#"{"ordinal":1,"#, 1);
    fs::write(
        &child,
        [
            r#"{"timestamp":"2026-12-14T09:55:50.965Z","ordinal":0,"type":"session_meta","payload":{"id":"01a273fa-e02b-79f2-9411-0e751493503d","timestamp":"2026-12-14T09:55:50.965Z","cwd":"/Users/tester/Documents/Alma/2026-12-14/chat-x","originator":"@agentclientprotocol/codex-acp","cli_version":"0.177.4","source":{"subagent":{"thread_spawn":{"parent_thread_id":"01a273ca-4b9a-7ee1-b495-282f0b2d85c3","depth":1,"agent_path":"/root/list_directory"}}},"thread_source":"subagent","agent_path":"/root/list_directory","subagent_history_start_ordinal":2}}"#,
            inherited.as_str(),
            r#"{"timestamp":"2026-12-14T09:55:52.000Z","ordinal":2,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"当前目录里只有一个文件"}]}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let child_ref = SessionFileRef {
        native_id: "01a273fa-e02b-79f2-9411-0e751493503d".into(),
        file_path: child.to_string_lossy().into_owned(),
        ..plain_ref
    };
    let c = adapter.parse_session(&child_ref).unwrap();
    assert_eq!(c.copy_of, None);
    assert!(c.meta.spawned);
    assert!(c.units.iter().any(|u| u.text.contains("只有一个文件")));
    assert!(!c.units.iter().any(|u| u.text.contains("你好")));
}

// ---------------------------------------------------------------- Droid

const DROID_MAIN: &str = "d0000001-aaaa-bbbb-cccc-000000000001";
const DROID_WORKER: &str = "d0000002-aaaa-bbbb-cccc-000000000002";
const DROID_BTW: &str = "d0000003-aaaa-bbbb-cccc-000000000003";
const DROID_OLD: &str = "d0000006-aaaa-bbbb-cccc-000000000006";

/// fixture 是 `.factory` 本身(sessions 在它下面)
fn droid() -> Box<dyn AgentAdapter> {
    DroidAdapter::new().with_custom_root(fixture("droid"))
}

/// 列出来的会话,按 native id
fn droid_refs(adapter: &dyn AgentAdapter) -> std::collections::BTreeMap<String, SessionFileRef> {
    adapter
        .list_session_files()
        .unwrap()
        .into_iter()
        .map(|r| (r.native_id.clone(), r))
        .collect()
}

/// Droid:只有首行、只有 hook 与上下文的会话不列;只给模型看的上下文、垫在提问前面的提醒、hook
/// 记录、系统提示都收成隐藏内容;同一次模型调用拆成两行写的并成一条,工具结果回填,派活的那次调用
/// 指向子代理;模型与 token 取 settings(`.bak` 不算);旁问开头复制来的那段折成一条,创建时间与
/// 来源从分叉点之后算;老格式的会话头、`cli_exec` 来源与归档
#[test]
fn droid_parse_contract() {
    setup();
    let adapter = droid();
    let refs = droid_refs(adapter.as_ref());
    assert_eq!(
        refs.keys().map(String::as_str).collect::<Vec<_>>(),
        [DROID_MAIN, DROID_WORKER, DROID_BTW, DROID_OLD]
    );

    let t = adapter.parse_transcript(&refs[DROID_MAIN]).unwrap();
    assert_eq!(t.meta.key, format!("droid:{DROID_MAIN}"));
    assert_eq!(t.meta.title, "Fix the QR crash");
    assert_eq!(t.meta.project_path, "/Users/tester/Github/wakefx");
    assert_eq!(t.meta.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(t.meta.tokens_used, Some(5500));
    // 命令行里交互着用的(cli_tui)也标出来,与桌面端分得清
    assert_eq!(t.meta.source.as_deref(), Some("CLI"));
    assert!(!t.meta.spawned && !t.meta.archived);
    assert_eq!(t.meta.created_at, ms("2026-12-15T09:00:00.000Z"));
    assert_eq!(t.meta.updated_at, ms("2026-12-15T09:03:21.000Z"));
    assert_eq!(t.meta.message_count, 5);
    assert_eq!(t.unknown_line_count, 0);
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
            (Role::System, MessageKind::CompactSummary),
            // 换模型服务商时的转写不是摘要
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
            (Role::System, MessageKind::Meta),
        ]
    );
    assert!(t.mainline[0].text.contains("Unified tool catalog"));
    assert_eq!(
        t.mainline[1].text,
        "<system-reminder>The user opened src/Qr.tsx</system-reminder>"
    );
    assert_eq!(t.mainline[2].text, "Why does the QR scanner crash on iOS?");
    let first = &t.mainline[3];
    assert_eq!(first.text, "Let me look at the scanner.");
    assert_eq!(
        first.thinking.as_deref(),
        Some("Check the scanner component first.")
    );
    assert_eq!(first.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        first
            .tool_calls
            .iter()
            .map(|c| (
                c.name.as_str(),
                c.output.as_deref(),
                c.is_error,
                c.child_id.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "Read",
                Some("export function Qr() { useEffect(() => {}, []) }"),
                false,
                None
            ),
            ("Task", Some("src has 12 files"), false, Some(DROID_WORKER)),
        ]
    );
    assert_eq!(
        t.mainline[4].text,
        "The effect's dependency array is stale."
    );
    assert_eq!(t.mainline[5].text, "Switched model to claude-opus-5-5.");
    assert_eq!(
        t.mainline[6].text,
        "Found the stale dependency array in Qr.tsx."
    );
    assert!(t.mainline[7].text.starts_with("USER: Why does"));
    let run = &t.mainline[9].tool_calls[0];
    assert_eq!(
        (run.name.as_str(), run.output.as_deref(), run.is_error),
        ("Execute", Some("1 failing"), true)
    );
    assert_eq!(t.mainline[10].text, "Stop hook ran");
    // 只给模型看的上下文不进搜索
    let s = adapter.parse_session(&refs[DROID_MAIN]).unwrap();
    assert!(!s
        .units
        .iter()
        .any(|u| u.text.contains("Unified tool catalog")));
    assert!(s.units.iter().any(|u| u.text.contains("QR scanner crash")));

    // Task 派出去的子代理:标题是派活时起的名字,算 agent 自己开的;settings 里自带 key 的模型去掉前缀
    let worker = adapter.parse_session(&refs[DROID_WORKER]).unwrap();
    assert_eq!(worker.meta.title, "worker: Count the files");
    assert!(worker.meta.spawned);
    assert_eq!(worker.meta.model.as_deref(), Some("Gemini-2.5-Pro-0"));
    assert_eq!(worker.meta.tokens_used, Some(50));
    assert_usage(&worker, &["- - in=40 out=10"]);
    // 派活那句没记入口
    assert_eq!(worker.meta.source, None);

    // /btw 旁问:开头原样复制的到 forkedAtMessageId 为止折成一条,后面是自己的问答;创建时间从自己
    // 那句算
    let btw = adapter.parse_transcript(&refs[DROID_BTW]).unwrap();
    assert_eq!(btw.meta.title, "What about Android?");
    assert!(!btw.meta.spawned);
    assert_eq!(btw.meta.created_at, ms("2026-12-15T09:05:00.000Z"));
    assert_eq!(
        roles_kinds(&btw.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert!(btw.mainline[0]
        .text
        .contains("inherited from the parent session"));
    assert_eq!(btw.mainline[1].text, "What about Android?");

    // 老版本:会话直接放在 sessions 根下、首行把字段包在 session 里;settings 记着归档
    let old = adapter.parse_session(&refs[DROID_OLD]).unwrap();
    assert_eq!(old.meta.title, "Old exec run");
    assert_eq!(old.meta.project_path, "/Users/tester/Github/old");
    assert_eq!(old.meta.source.as_deref(), Some("exec"));
    assert!(old.meta.archived);
    assert_eq!(old.meta.model.as_deref(), Some("factory-pro"));
}

/// 父子关系写在子会话的首行:子代理与旁问都挂在主会话下;子代理随父会话删,旁问是用户自己的对话
#[test]
fn droid_children_hang_under_their_session() {
    setup();
    let adapter = droid();
    assert!(adapter.manages_parent_links() && adapter.parent_links_in_child());
    assert_eq!(
        sorted_links(adapter.as_ref()),
        vec![
            (
                format!("droid:{DROID_WORKER}"),
                format!("droid:{DROID_MAIN}")
            ),
            (format!("droid:{DROID_BTW}"), format!("droid:{DROID_MAIN}")),
        ]
    );
    let refs = droid_refs(adapter.as_ref());
    assert!(!adapter.child_outlives_parent(&refs[DROID_WORKER].file_path));
    assert!(adapter.child_outlives_parent(&refs[DROID_BTW].file_path));
}

/// settings 单独变了(换模型、token、归档)换成同一会话的引用、戳并进去;`.bak` 不算。删除带上
/// settings、它的备份与会话的附件目录(只认会话 id 形状的文件夹)。选家目录(FACTORY_HOME_OVERRIDE
/// 那种)也认得出,恢复时用 FACTORY_SESSIONS_HOME 指到它
#[test]
fn droid_settings_and_attachments_belong_to_their_session() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    let factory = dir.path().join(".factory");
    common::copy_tree(&fixture("droid"), &factory);
    let adapter = DroidAdapter::new().with_custom_root(dir.path().to_path_buf());
    let sessions = factory.join("sessions");
    assert_eq!(adapter.data_roots(), vec![sessions.clone()]);
    assert_eq!(adapter.homes(), vec![factory.clone()]);
    let project = sessions.join("-Users-tester-Github-wakefx");
    let transcript = project.join(format!("{DROID_MAIN}.jsonl"));
    let settings = project.join(format!("{DROID_MAIN}.settings.json"));
    let backup = project.join(format!("{DROID_MAIN}.settings.json.bak"));

    let listed = droid_refs(adapter.as_ref()).remove(DROID_MAIN).unwrap();
    let stamp = |r: &SessionFileRef| (r.file_path.clone(), r.mtime_ms, r.size);
    assert_eq!(
        adapter.file_ref(&settings).map(|r| stamp(&r)),
        Some(stamp(&listed))
    );
    assert!(adapter.file_ref(&backup).is_none());

    fs::write(&settings, r#"{"model":"claude-sonnet-5-5"}"#).unwrap();
    let changed = adapter.file_ref(&transcript).unwrap();
    assert_ne!(stamp(&changed), stamp(&listed));
    let meta = adapter.parse_session(&changed).unwrap().meta;
    assert_eq!(meta.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(meta.tokens_used, None);

    let attachments = sessions.join(DROID_MAIN);
    fs::create_dir_all(attachments.join("attachments")).unwrap();
    let mut paths = adapter.session_paths(&meta);
    paths.sort();
    let mut expected: Vec<String> = [transcript, settings, backup, attachments]
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    expected.sort();
    assert_eq!(paths, expected);

    // 转录恰好与 sessions 根下的文件夹同名(这里是放旁问的 btw/):那个文件夹不是它的附件
    let odd = sessions.join("btw.jsonl");
    fs::copy(sessions.join(format!("{DROID_OLD}.jsonl")), &odd).unwrap();
    let odd_meta = adapter
        .parse_session(&droid_refs(adapter.as_ref()).remove("btw").unwrap())
        .unwrap()
        .meta;
    assert_eq!(
        adapter.session_paths(&odd_meta),
        vec![odd.to_string_lossy().into_owned()]
    );

    // droid 在 `<它>/.factory/sessions` 找会话;选的文件夹不叫 .factory 的表达不了,照默认位置恢复
    assert_eq!(
        adapter.resume_env(),
        vec![(
            "FACTORY_SESSIONS_HOME",
            dir.path().to_string_lossy().into_owned()
        )]
    );
    assert!(droid().resume_env().is_empty());
}

/// fork 复制来的那段只在源会话还在时折:源会话没了,这份就是那段对话仅存的一份,照原样列出。源会话
/// 在不在并进 fork 的引用;监听里源会话的转录出现或消失、settings 消失,都让对应的会话重比。还没
/// 说话的 fork,更新时间与创建时间一起退回文件时间
#[test]
fn droid_fork_unfolds_when_its_source_is_gone() {
    setup();
    let dir = tempfile::tempdir().unwrap();
    common::copy_tree(&fixture("droid"), dir.path());
    let adapter = DroidAdapter::new().with_custom_root(dir.path().to_path_buf());
    let sessions = dir.path().join("sessions");
    let source = sessions
        .join("-Users-tester-Github-wakefx")
        .join(format!("{DROID_MAIN}.jsonl"));
    let settings = source.with_extension("settings.json");
    let fork = sessions.join("btw").join(format!("{DROID_BTW}.jsonl"));
    let stamp = |r: &SessionFileRef| (r.mtime_ms, r.size);

    assert_eq!(adapter.ref_dependents(&source), vec![fork.clone()]);
    assert_eq!(adapter.ref_dependents(&settings), vec![source.clone()]);
    assert!(adapter.ref_dependents(&fork).is_empty());
    let folded = droid_refs(adapter.as_ref()).remove(DROID_BTW).unwrap();
    assert_eq!(
        adapter.file_ref(&fork).map(|r| stamp(&r)),
        Some(stamp(&folded))
    );
    assert_eq!(adapter.parse_transcript(&folded).unwrap().mainline.len(), 3);

    // 还没说话的 fork:复制来的那段折掉,自己没有消息
    const QUIET: &str = "d0000007-aaaa-bbbb-cccc-000000000007";
    let quiet = sessions.join("btw").join(format!("{QUIET}.jsonl"));
    let head = serde_json::json!({"type": "session_start", "id": QUIET, "title": "Quiet fork",
        "cwd": "/Users/tester/Github/wakefx", "parent": DROID_MAIN, "forkedAtMessageId": "u1"});
    let copied = serde_json::json!({"type": "message", "id": "u1", "timestamp": "2026-12-15T09:00:01.000Z",
        "message": {"role": "user", "content": [{"type": "text", "text": "Why does the QR scanner crash on iOS?"}]}});
    fs::write(&quiet, format!("{head}\n{copied}\n")).unwrap();
    let quiet_ref = droid_refs(adapter.as_ref()).remove(QUIET).unwrap();
    let meta = adapter.parse_session(&quiet_ref).unwrap().meta;
    assert_eq!(
        (meta.created_at, meta.updated_at),
        (quiet_ref.mtime_ms, quiet_ref.mtime_ms)
    );
    fs::remove_file(&quiet).unwrap();

    // 源会话没了:fork 的引用跟着变,复制来的那段照原样列出,创建时间从头算
    fs::remove_file(&source).unwrap();
    assert!(adapter.ref_dependents(&settings).is_empty(), "转录也不在了");
    let unfolded = adapter.file_ref(&fork).unwrap();
    assert_ne!(stamp(&unfolded), stamp(&folded));
    let t = adapter.parse_transcript(&unfolded).unwrap();
    assert_eq!(
        roles_kinds(&t.mainline),
        vec![
            (Role::System, MessageKind::Meta),
            (Role::User, MessageKind::Meta),
            (Role::User, MessageKind::Text),
            (Role::User, MessageKind::Text),
            (Role::Assistant, MessageKind::Text),
        ]
    );
    assert_eq!(t.mainline[2].text, "Why does the QR scanner crash on iOS?");
    assert_eq!(t.meta.created_at, ms("2026-12-15T09:00:00.000Z"));
    assert_eq!(t.meta.message_count, 3);
    assert_eq!(
        droid_refs(adapter.as_ref())
            .remove(DROID_BTW)
            .map(|r| stamp(&r)),
        Some(stamp(&unfolded))
    );
}

/// 列不出的目录让这一家冻结,不是从列表里消失、父子关系也不解开;首行读不出的子会话,删父会话时按
/// 留下算(拿不准是不是子代理就别跟着删)
#[cfg(unix)]
#[test]
fn droid_unreadable_folders_freeze_instead_of_emptying() {
    use std::os::unix::fs::PermissionsExt;
    setup();
    let dir = tempfile::tempdir().unwrap();
    common::copy_tree(&fixture("droid"), dir.path());
    let project = dir
        .path()
        .join("sessions")
        .join("-Users-tester-Github-wakefx");
    let adapter = DroidAdapter::new().with_custom_root(dir.path().to_path_buf());
    assert!(adapter.list_session_files().is_ok());

    fs::set_permissions(&project, fs::Permissions::from_mode(0o000)).unwrap();
    let listed = adapter.list_session_files();
    let links = adapter.parent_links();
    fs::set_permissions(&project, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(listed.is_err(), "列不出的会话让这一家冻结,不是从列表里消失");
    assert!(links.is_none());

    // 新进程还没读过首行
    let fresh = DroidAdapter::new().with_custom_root(dir.path().to_path_buf());
    let worker = project.join(format!("{DROID_WORKER}.jsonl"));
    let worker_path = worker.to_string_lossy().into_owned();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o000)).unwrap();
    let unread = fresh.child_outlives_parent(&worker_path);
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(unread, "首行读不出来按留下算");
    assert!(!fresh.child_outlives_parent(&worker_path));
}

// ---------------------------------------------------------------- 用量明细

/// Claude Code:缓存写入按保留时长分开,快速模式与提示长度档记在每次调用上,同一会话里换过的
/// 模型各记各的;一次调用拆成的几行只算一次
#[test]
fn claude_usage_keeps_kinds_models_and_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("projects/-Users-tester-Github-usagefx");
    fs::create_dir_all(&dir).unwrap();
    let id = "0a5a6e00-0000-4000-8000-00000000u5a9";
    let assistant = |uuid: &str, at: &str, msg: &str, model: &str, usage: serde_json::Value| {
        serde_json::json!({
            "isSidechain": false, "cwd": "/Users/tester/Github/usagefx", "sessionId": id,
            "type": "assistant", "uuid": uuid, "timestamp": at,
            "message": { "id": msg, "role": "assistant", "model": model, "usage": usage,
                "content": [{ "type": "text", "text": format!("reply {uuid}") }] },
        })
    };
    let lines = [
        serde_json::json!({
            "isSidechain": false, "cwd": "/Users/tester/Github/usagefx", "sessionId": id,
            "type": "user", "uuid": "u1", "timestamp": "2026-11-02T23:59:00.000Z",
            "message": { "role": "user", "content": "Count what this costs" },
        }),
        // 同一次调用的两行:先写的那行 output 还没数完
        assistant(
            "a1",
            "2026-11-02T23:59:10.000Z",
            "msg_1",
            "claude-opus-5-5",
            serde_json::json!({
            "input_tokens": 12, "output_tokens": 1, "cache_creation_input_tokens": 900,
            "cache_read_input_tokens": 150000,
            "cache_creation": { "ephemeral_5m_input_tokens": 300, "ephemeral_1h_input_tokens": 600 },
            "speed": "standard" }),
        ),
        assistant(
            "a2",
            "2026-11-02T23:59:30.000Z",
            "msg_1",
            "claude-opus-5-5",
            serde_json::json!({
            "input_tokens": 12, "output_tokens": 70, "cache_creation_input_tokens": 900,
            "cache_read_input_tokens": 150000,
            "cache_creation": { "ephemeral_5m_input_tokens": 300, "ephemeral_1h_input_tokens": 600 },
            "speed": "standard" }),
        ),
        // 换了模型、开了快速模式
        assistant(
            "a3",
            "2026-11-03T00:00:05.000Z",
            "msg_2",
            "claude-haiku-5-5",
            serde_json::json!({
            "input_tokens": 5, "output_tokens": 9, "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 40, "speed": "fast" }),
        ),
        // 拆分与总数对不上(中途换过模型的调用):总数是准的,多的按总数封顶
        assistant(
            "a4",
            "2026-11-03T00:00:20.000Z",
            "msg_3",
            "claude-opus-5-5",
            serde_json::json!({
            "input_tokens": 1, "output_tokens": 1, "cache_creation_input_tokens": 100,
            "cache_read_input_tokens": 0,
            "cache_creation": { "ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 250 } }),
        ),
        // 系统合成的占位回复不花 token
        assistant(
            "a5",
            "2026-11-03T00:00:30.000Z",
            "msg_4",
            "<synthetic>",
            serde_json::json!({
            "input_tokens": 0, "output_tokens": 0 }),
        ),
    ];
    let path = dir.join(format!("{id}.jsonl"));
    fs::write(&path, jsonl(&lines)).unwrap();
    let adapter = ClaudeAdapter::new().with_custom_root(tmp.path().join("projects"));
    let s = adapter
        .parse_session(&adapter.file_ref(&path).expect("claude file_ref"))
        .unwrap();
    assert_eq!(
        usage_lines(&s),
        [
            "2026-11-02T23:59:10Z claude-opus-5-5 in=12 out=70 w5m=300 w1h=600 r=150000 tier=1",
            "2026-11-03T00:00:05Z claude-haiku-5-5 in=5 out=9 r=40 fast",
            "2026-11-03T00:00:20Z claude-opus-5-5 in=1 out=1 w1h=100",
        ]
    );
    assert_eq!(s.meta.tokens_used, usage_total(&s.usage));
    assert_eq!(s.meta.tokens_used, Some(150_982 + 54 + 102));
    assert_eq!(
        s.meta.model.as_deref(),
        Some("claude-opus-5-5"),
        "会话的模型是最后用的"
    );
    assert_eq!(
        adapter
            .parse_transcript(&adapter.file_ref(&path).unwrap())
            .unwrap()
            .meta
            .tokens_used,
        s.meta.tokens_used
    );
}

/// Codex:token_count 事件一次调用记一笔。累计没变的是重复上报;累计计数器中途归零重数的不丢
/// 归零之前的;第一条累计比它那次调用大的,多出来的是这份文件开始之前花的
#[test]
fn codex_counts_every_call_once_across_counter_resets() {
    setup();
    let home = tempfile::tempdir().unwrap();
    let day = home.path().join("sessions/2026/11/03");
    fs::create_dir_all(&day).unwrap();
    let id = "01a12345-0000-7000-8000-0000000c0de5";
    let usage = |input: i64, cached: i64, output: i64| {
        serde_json::json!({
            "input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0,
            "output_tokens": output, "reasoning_output_tokens": 0, "total_tokens": input + output
        })
    };
    let count = |at: &str, total: serde_json::Value, last: serde_json::Value| {
        serde_json::json!({"timestamp": at, "type": "event_msg",
            "payload": {"type": "token_count", "info": {"total_token_usage": total,
                "last_token_usage": last, "model_context_window": 272000}}})
    };
    let turn = |at: &str, model: &str| {
        serde_json::json!({"timestamp": at, "type": "turn_context",
            "payload": {"cwd": "/work/wake", "model": model}})
    };
    let lines = [
        serde_json::json!({"timestamp": "2026-11-03T08:00:00.000Z", "type": "session_meta",
            "payload": {"id": id, "timestamp": "2026-11-03T08:00:00.000Z", "cwd": "/work/wake",
                "originator": "codex_cli_rs", "source": "cli", "cli_version": "0.170.0"}}),
        serde_json::json!({"timestamp": "2026-11-03T08:00:01.000Z", "type": "response_item",
            "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "Count every call"}]}}),
        turn("2026-11-03T08:00:02.000Z", "gpt-6-astra"),
        // 第一条:累计 5000,这次调用 1100——多出来的 3900 是这份文件开始之前花的
        count(
            "2026-11-03T08:00:10.000Z",
            usage(4800, 0, 200),
            usage(1000, 800, 100),
        ),
        // 没有 info 的、累计没变的重复上报都不算
        serde_json::json!({"timestamp": "2026-11-03T08:00:11.000Z", "type": "event_msg",
            "payload": {"type": "token_count", "info": null}}),
        count(
            "2026-11-03T08:00:12.000Z",
            usage(4800, 0, 200),
            usage(1000, 800, 100),
        ),
        turn("2026-11-03T08:10:00.000Z", "gpt-6.2-astra"),
        count(
            "2026-11-03T08:10:05.000Z",
            usage(7000, 0, 250),
            usage(2200, 2000, 50),
        ),
        // 计数器归零重数:累计变小了,这次调用照记
        count(
            "2026-11-03T08:20:00.000Z",
            usage(300, 0, 30),
            usage(300, 0, 30),
        ),
        count(
            "2026-11-03T08:20:30.000Z",
            usage(700, 0, 80),
            usage(400, 300, 50),
        ),
    ];
    let path = day.join(format!("rollout-2026-11-03T08-00-00-{id}.jsonl"));
    fs::write(&path, jsonl(&lines)).unwrap();
    let adapter = CodexAdapter::new().with_custom_root(home.path().to_path_buf());
    let r = adapter.file_ref(&path).expect("codex file_ref");
    let s = adapter.parse_session(&r).unwrap();
    assert_eq!(
        usage_lines(&s),
        [
            "- - rest=3900",
            // input 里含着缓存读取:减出来
            "2026-11-03T08:00:10Z gpt-6-astra in=200 out=100 r=800",
            "2026-11-03T08:10:05Z gpt-6.2-astra in=200 out=50 r=2000",
            "2026-11-03T08:20:00Z gpt-6.2-astra in=300 out=30",
            "2026-11-03T08:20:30Z gpt-6.2-astra in=100 out=50 r=300",
        ]
    );
    // 只取最后一个累计的话是 780;归零之前的 7250 不能丢
    assert_eq!(s.meta.tokens_used, Some(7250 + 780));
    assert_eq!(s.meta.tokens_used, usage_total(&s.usage));
    assert_eq!(
        adapter.parse_transcript(&r).unwrap().meta.tokens_used,
        s.meta.tokens_used
    );
}
