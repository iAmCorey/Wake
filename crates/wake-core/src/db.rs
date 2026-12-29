use crate::models::*;
use crate::text::{fts_terms, highlight_all, make_snippet};
use anyhow::{Context as _, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub type LocationOverrides = (
    Vec<(AgentId, std::path::PathBuf)>,
    Vec<AgentId>,
    Vec<(AgentId, std::path::PathBuf)>,
);

/// remote_hosts 表的一行(Settings → Remote hosts / roster 组装共用)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHost {
    pub name: String,
    pub enabled: bool,
    /// epoch ms;None = 从未成功同步过
    pub last_sync_at: Option<i64>,
    pub last_sync_error: Option<String>,
}

/// tombstones 表的一行(`Store::tombstones`):一次删除记下的会话。key 在老库里可能为空
#[derive(Debug, Clone)]
pub struct Tombstone {
    pub file_path: String,
    pub key: String,
    /// epoch ms;同一次删除(连同随它一起删的子会话)是同一个值
    pub deleted_at: i64,
}

const DDL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_meta (key TEXT PRIMARY KEY, value TEXT);

CREATE TABLE IF NOT EXISTS sessions (
  key            TEXT PRIMARY KEY,
  agent_id       TEXT NOT NULL,
  native_id      TEXT NOT NULL,
  title          TEXT NOT NULL DEFAULT '',
  project_path   TEXT NOT NULL DEFAULT '',
  project_name   TEXT NOT NULL DEFAULT '',
  git_branch     TEXT,
  created_at     INTEGER DEFAULT 0,
  updated_at     INTEGER DEFAULT 0,
  message_count  INTEGER DEFAULT 0,
  tokens_used    INTEGER,
  model          TEXT,
  source         TEXT,
  archived       INTEGER DEFAULT 0,
  file_path      TEXT NOT NULL UNIQUE,
  file_size      INTEGER DEFAULT 0,
  file_mtime     INTEGER DEFAULT 0,
  unknown_lines  INTEGER DEFAULT 0,
  parent_key     TEXT NOT NULL DEFAULT '',
  host           TEXT NOT NULL DEFAULT '',
  spawned        INTEGER NOT NULL DEFAULT 0,
  copy_of        TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_agent   ON sessions(agent_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_project ON sessions(project_path, updated_at DESC);

CREATE TABLE IF NOT EXISTS messages (
  id           INTEGER PRIMARY KEY,
  session_key  TEXT NOT NULL,
  sidechain_id TEXT,
  seq          INTEGER NOT NULL,
  role         TEXT, ts INTEGER,
  text         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_key);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
  text,
  content='messages', content_rowid='id',
  tokenize="trigram case_sensitive 0"
);

CREATE TABLE IF NOT EXISTS user_data (
  session_key TEXT PRIMARY KEY,
  favorite    INTEGER DEFAULT 0,
  pinned      INTEGER DEFAULT 0,
  updated_at  INTEGER
);

CREATE TABLE IF NOT EXISTS tombstones (
  file_path  TEXT PRIMARY KEY,
  key        TEXT,
  deleted_at INTEGER,
  -- 单条删除把文件移进废纸篓之前记下的文件指纹(`put_back_fingerprint`):同一路径再
  -- 出现、指纹对得上,就是用户从废纸篓放回来了(`Store::release_put_back`)。没被移走的、
  -- 批量清理与老版本写的墓碑留 NULL,永远对不上
  file_size  INTEGER,
  file_mtime INTEGER
);

CREATE TABLE IF NOT EXISTS custom_roots (
  agent    TEXT NOT NULL,
  path     TEXT NOT NULL,
  added_at INTEGER,
  PRIMARY KEY (agent, path)
);

CREATE TABLE IF NOT EXISTS removed_defaults (
  agent      TEXT PRIMARY KEY,
  removed_at INTEGER
);

CREATE TABLE IF NOT EXISTS removed_default_roots (
  agent      TEXT NOT NULL,
  path       TEXT NOT NULL,
  removed_at INTEGER,
  PRIMARY KEY (agent, path)
);

-- 应用级 UI 偏好。与 schema_meta 同形但语义不同:schema_meta 是索引
-- 自身的迁移状态,迁移代码可随意增删;prefs 是用户数据(user_data 同类,
-- 只是不挂在会话上),勿合并两表
CREATE TABLE IF NOT EXISTS prefs (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS disabled_locations (
  agent       TEXT NOT NULL,
  path        TEXT NOT NULL,
  disabled_at INTEGER,
  PRIMARY KEY (agent, path)
);

CREATE TABLE IF NOT EXISTS remote_hosts (
  name            TEXT PRIMARY KEY,
  enabled         INTEGER DEFAULT 1,
  added_at        INTEGER,
  last_sync_at    INTEGER,
  last_sync_error TEXT,
  os              TEXT NOT NULL DEFAULT ''
);

-- 标题的全文索引。独立一张表而不挂在 messages 上:标题不是转录消息、没有 seq
-- 可对,塞成假消息会破坏 seq 契约。key 不索引、只用来回查/删除
CREATE VIRTUAL TABLE IF NOT EXISTS titles_fts USING fts5(
  key UNINDEXED,
  title,
  tokenize="trigram case_sensitive 0"
);

-- agent 自己写下的记忆(Claude Code auto-memory、Codex memories)的只读镜像:
-- 扫描收尾按 (agent, host) 整组替换(2026-09-17)。正文一并入库(小 Markdown),
-- 搜索走 memories_fts(rowid = memories.id,删改按 rowid 定位——FTS 表里
-- UNINDEXED 列的 WHERE 是整表扫描,正文列在里面扫不起);阅读时文件型先读
-- 磁盘、读不到再用这份。project_path 多半为空,读时按 session_key 连 sessions 解析
CREATE TABLE IF NOT EXISTS memories (
  id           INTEGER PRIMARY KEY,
  key          TEXT NOT NULL UNIQUE,
  agent_id     TEXT NOT NULL,
  host         TEXT NOT NULL DEFAULT '',
  scope        TEXT NOT NULL,
  project_path TEXT NOT NULL DEFAULT '',
  project_name TEXT NOT NULL DEFAULT '',
  session_key  TEXT NOT NULL DEFAULT '',
  path         TEXT NOT NULL,
  title        TEXT NOT NULL DEFAULT '',
  updated_at   INTEGER DEFAULT 0,
  size_bytes   INTEGER DEFAULT 0,
  source       TEXT NOT NULL DEFAULT '',
  body         TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_memories_group ON memories(agent_id, host);
CREATE TABLE IF NOT EXISTS memory_sources_custom (
  agent    TEXT NOT NULL,
  path     TEXT NOT NULL,
  added_at INTEGER NOT NULL,
  PRIMARY KEY (agent, path)
);
CREATE TABLE IF NOT EXISTS memory_sources_disabled (
  agent       TEXT NOT NULL,
  source      TEXT NOT NULL,
  disabled_at INTEGER NOT NULL,
  PRIMARY KEY (agent, source)
);
CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
  title,
  body,
  tokenize="trigram case_sensitive 0"
);

-- agent 查 Wake 的每一次调用(解析时从工具调用里认出,2026-09-17)。与 messages
-- 同一事务写、同 key 删;channel = mcp | cli,tool = MCP 工具名或命令行二进制名,
-- ts = 所在消息的时间(缺则 NULL,归窗时退回会话 updated_at)。老库首开由
-- FTS_FORMAT 换代的全量重解析回填
CREATE TABLE IF NOT EXISTS wake_lookups (
  session_key TEXT NOT NULL,
  seq         INTEGER NOT NULL,
  ts          INTEGER,
  channel     TEXT NOT NULL,
  tool        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_wake_lookups_session ON wake_lookups(session_key);

-- 外壳产品认领的别家会话(2026-09-24,Craft Agents:它的 Claude 后端跑的是 Claude Agent
-- SDK,引擎在 ~/.claude/projects 里另落一份转录,同一段对话会以 Claude Code 身份再列一次)。
-- key 是替身的会话 key,claimant 是认领方 agent。被认领的 key 不入库(写入闸门在
-- write_session_guarded / write_meta_only 的事务里),认领落地时已入库的一并删掉;
-- 每轮扫描按认领方整组替换,认领方的会话没了,替身下一轮就回来。另一种是引擎自己认出的副本
-- (Alma 用 ACP 跑的 Codex):original 是原件的 key,原件在索引里才认领、不在了就放回来
-- (sync_linked_claims;整组替换只管 original 为空的)。只有 GUI 与写库的 CLI 碰它,只读读者
-- 不查(NEWEST_* 不动)
CREATE TABLE IF NOT EXISTS claimed_sessions (
  key      TEXT PRIMARY KEY,
  claimant TEXT NOT NULL,
  original TEXT NOT NULL DEFAULT ''
);

-- 用量明细(2026-12-25):一个会话花掉的 token,按 15 分钟一格(slot = 这一格的起点,epoch ms、
-- UTC;0 = 来源不记时间)、按模型、按是否快速模式与提示长度档(models::prompt_tier)分行,各类
-- token 分开存——"这 7 天花了多少""每个模型各花了多少"由它答,以后估算花费也靠它。本地日期在
-- 读的时候换,换时区不会算错天。一个会话各行之和恒等于 sessions.tokens_used(写入只在
-- replace_usage,会话行的写点 upsert_session 收尾时调)。会话的转录没了以后这些行留着(见 gone_sessions)。只有 GUI
-- 与年度总结读它,年度总结遇到没有这张表的老库退回老算法,所以 NEWEST_* 不动
CREATE TABLE IF NOT EXISTS usage (
  session_key    TEXT NOT NULL,
  slot           INTEGER NOT NULL,
  model          TEXT NOT NULL DEFAULT '',
  fast           INTEGER NOT NULL DEFAULT 0,
  tier           INTEGER NOT NULL DEFAULT 0,
  input          INTEGER NOT NULL DEFAULT 0,
  output         INTEGER NOT NULL DEFAULT 0,
  cache_write_5m INTEGER NOT NULL DEFAULT 0,
  cache_write_1h INTEGER NOT NULL DEFAULT 0,
  cache_write    INTEGER NOT NULL DEFAULT 0,
  cache_read     INTEGER NOT NULL DEFAULT 0,
  unsplit        INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_key, slot, model, fast, tier)
) WITHOUT ROWID;

-- 转录已经不在了、数字还留着的会话(用户 2026-12-25 定:只留数字,不留对话文字)。Claude Code
-- 会清掉 30 天没动的转录,不留的话 Insights 的总数、活跃天数会跟着缩水。出库那一刻从 sessions
-- 抄一行过来(keep_numbers),连同它每一格的提问数(gone_prompts)与 usage 里的行;同一个 key
-- 再入库(放回原处、取消隐藏、位置加回来)时这里的行删掉、usage 整组换新,不会算两遍。
-- counted = 它的路径还在某个启用的位置底下(扫描时对账,`Store::recount_gone`):位置被移除 /
-- 停用、远程机器删掉的不计入,加回来就恢复
CREATE TABLE IF NOT EXISTS gone_sessions (
  key          TEXT PRIMARY KEY,
  agent_id     TEXT NOT NULL,
  native_id    TEXT NOT NULL,
  host         TEXT NOT NULL DEFAULT '',
  project_path TEXT NOT NULL DEFAULT '',
  project_name TEXT NOT NULL DEFAULT '',
  model        TEXT,
  created_at   INTEGER DEFAULT 0,
  updated_at   INTEGER DEFAULT 0,
  spawned      INTEGER NOT NULL DEFAULT 0,
  file_path    TEXT NOT NULL,
  gone_at      INTEGER NOT NULL,
  counted      INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS gone_prompts (
  session_key TEXT NOT NULL,
  slot        INTEGER NOT NULL,
  n           INTEGER NOT NULL,
  PRIMARY KEY (session_key, slot)
) WITHOUT ROWID;

-- 分支 / 分叉"从哪一刻起才是自己的"(epoch ms)。原会话出库、数字留下时,给它还在的分支各记
-- 一行(`AgentId::branch_unfolds_without_source` 的几家):原会话的转录没了,这些分支会把开头
-- 复制来的那段展开,那段的调用与提问原会话的行里已经有了。此后写入与统计都不算这一刻之前的
CREATE TABLE IF NOT EXISTS usage_floors (
  session_key TEXT PRIMARY KEY,
  own_from    INTEGER NOT NULL
) WITHOUT ROWID;
"#;

/// 会话元数据和 FTS 单元的派生规则版本(`adapters::units_from_messages` 及其上游解析)。改了派生
/// 规则就换个值:旧库首开时挂 fts_reindex 旗子,下一轮扫描强制重解析全部文件。
/// "1" = 2026-09-14 前(工具段不过滤 Wake 自指),"2" = 过滤自指回声,
/// "3" = Pi / omp / OpenClaw 累计每次 assistant 调用的 token,
/// "4" = Cursor 项目路径优先读取工作区元数据,并恢复 slug 中的空格,
/// "5" / "6" = 未发布分支各自用过的中间态(#42 用过 5;meter-handoff 用过 6:同一派生里
///       记下 agent 查 Wake 的每次调用,落 wake_lookups 表,老库靠这轮重解析回填),
/// "7" = 三条分支合到 main 时对齐(2026-09-21/22):Codex spawn_agent 子线程折叠、
///       wake_lookups、记忆层一起回填——开发库可能戳着 5 或 6,换代判据是精确不等,
///       两个都跳过;
/// "8" = Cursor 会话补上模型与 token(IDE 库的 modelInfo / modelConfig / usageData /
///       tokenCount;转录胜出的会话向同一个 composer 借),老行靠这轮重解析回填;
/// "9" = OpenCode 系(OpenCode / ZCode / 新增的 Kilo Code)认得 subtask / agent / retry /
///       compaction 四种 part(subtask 写回用户敲的 `/命令`,其余不再计未知行),Windows 上
///       OpenCode 存的 `C:/…` 目录换回反斜杠,老行靠这轮重解析回填;
/// "10" = Kimi Code 桌面端(0.4x)的助手回复与思考(agent.message.appended)、每条记录的时间、
///       Windows 上 `C:/…` 形态的工作目录换成反斜杠(PR #61),老行靠这轮重解析回填;
/// "11" = Kimi Code CLI 的助手回复(context.append_loop_event 的 text / think / 工具调用与结果)、
///       系统产生的输入记 Meta、分叉复制来的历史折成一条、迁移来的 `ses_` 会话;pi / dsh / Hermes
///       的回复合并改走同一个封顶合并(恰好停在上限上的回复也补截断标记),老行靠这轮重解析回填;
/// "12" = Claude Code 的分支会话(开头原样复制了原对话的那种)折掉复制来的一段、挂到原件下,
///       token / 标题 / 创建时间只算分支自己的行;后台任务结束时注入的 `<task-notification>`
///       user 行归注入内容(Meta),老行靠这轮重解析回填;
/// "13" = dsh 的子代理会话收录、挂到派它的会话下(issue #63),fork 出来的会话折掉从父会话
///       复制来的一段、标题 / 模型 / 用量只算截点之后的,老行靠这轮重解析回填;
/// "14" = ZCode 的分叉折掉从父任务复制来的一段、辅助对话的固定标题退回首条提问,两者的
///       token / 模型只算复制边界之后的,时间线分隔条不再计未知行,老行靠这轮重解析回填;
/// "15" = 各家把 agent 派出去的子会话标出来(sessions.spawned,Insights 的提问数与会话数不算
///       它),老行靠这轮重解析写对;
/// "16" = 会话目录里的子代理转录(Claude Code 含 Workflow、Cursor CLI、CodeBuddy / WorkBuddy、
///       Qoder、Kimi)作为子会话入库、标 spawned,`<git-context>` 不进标题;旧版监听当顶层会话收进来
///       的 Workflow 转录(sidechain 行被滤掉、零消息)文件没变、引用也没变,靠这轮重解析写对;
/// "17" = Claude Code 转录里桌面端的占位标题 "New session" 不算名字(退回桌面会话的名字或首条
///       提问);桌面端已经没有记录的老会话引用不变,靠这轮重解析写对;
/// "18" = Codex 2025 年的老格式 rollout(首行没有信封、条目不带 payload)读得出消息、标题与工作
///       目录;标题不再是 IDE 扩展的编辑器上下文包装(`# Context from my IDE setup`),取其后的
///       提问。文件早就不再变,原先入库的是空会话,靠这轮重解析写对;
/// "19" = Claude Code 命令行自己起的标题(`ai-title`,#74)在没有 custom-title 时当标题(原先退回
///       首条提问);分支照抄来的标题与每一份更早的同根文件比,不只比原件——分支的分支抄的是
///       中间那份的名字;2.1 起的记账记录(agent-name、cost-state 等)不再计未知行。"18" 推上
///       main 时还没有这几条,跑过那时构建的库已经戳着它,所以另起一档;
/// "23" = CodeBuddy / WorkBuddy 的用户行先剥开头的 IDE 上下文再判(提问不再跟着上下文成 Meta),
///       压缩摘要、队友汇报、hook 回灌、本地命令输出不算提问(PR #88 的发现),老行靠这轮重解析
///       写对。"20"–"22" 是没合入的 PR #88 分支各提交用过的值,跑过它的库可能戳着其中任一个,
///       换代判据是精确不等,所以都跳过;
/// "24" = 垫在用户提问前面的 `<system-reminder>`(Claude 桌面端的 "Linked sessions now…"、Qoder 同款)
///       切下来单独一条 Meta,提问不再跟着成 Meta、照常进搜索与提问数;CodeBuddy 改用同一个切法。
///       "23" 推上 main 时还没有这条,所以另起一档;
/// "25" = 用户按停时补写的 `[Request interrupted by user…]` 不算提问(Claude Code 等;原先当用户消息
///       显示、计数);Qoder 收进 IDE / Qoder CN 的任务转录(PR #81)。"24" 已推上 main,所以另起一档;
/// "26" = Codex 认出 Alma 用 ACP 开的会话:Alma 塞的系统提示与每轮的上下文切成 Meta(提问不再带着
///       它们、标题不再是系统提示),会话记上原件(sessions.copy_of),Alma 那个线程在索引里时归它认领;
/// "27" = 同一产品有命令行又有桌面端 / IDE 的几家挂上来源徽章(sessions.source):Claude Code 按
///       entrypoint、Antigravity 按会话所在的 app 数据目录、Cursor、Qoder、Kimi Code、CodeBuddy;
///       Hermes / OpenClaw 的命令行会话也挂 "CLI"。徽章是解析时派生的,老行靠这轮重解析写对。
///       "26" 已推上 main,所以另起一档;
/// "28" = OpenCode 新版的助手内容从 session_part 读(issue #97),并认上 skill / location-switched /
///       idle 三种记录:skill 多出一条隐藏消息、后面的 seq 跟着后移,而没有拆分内容的老会话变更戳
///       没变、不会自己重解析;原先因为这几种记录被记了未知行的会话也靠这一轮清掉;
/// "29" = token 重算:Claude Code 一条回复拆成几行、每行带着同一份 usage,原先逐行相加;同时 Claude
///       Code、OpenCode / Kilo、MiMo 的合计补上缓存读取(口径见 `SessionMeta::tokens_used`)。另把
///       命令输出、Codex 的中断标记与 skill 正文归进隐藏内容,不再算提问;
/// "30" = 用量明细(usage 表):逐次记 token 的家按每次调用的时间与模型入库;Codex 的累计计数器
///       中途归零重数的会话不再只取最后一个累计值。老行开库时先按会话合计各补一行,这一轮
///       重解析换成明细
/// "31" = claude.ai 项目里的本机会话:占位名不当标题,人说的话从 `<wake>` 包装里取出来,协调者转来的
///       `<relay>` 归进隐藏内容
pub const FTS_FORMAT: &str = "31";

/// 正文里中日韩字符的两字组索引(issue #79):trigram 对两个字的词 MATCH 不出东西,而中文最常搜的
/// 恰恰是两字词。只收有两个以上相连中日韩字符的行,文本是 `cjk_bigrams` 切好、空格隔开的两字组,
/// rowid = messages.id;只存索引不存内容,删改按 rowid(contentless_delete)。文本里只有中日韩字符与
/// 空格,ascii 分词器按空格切出的词与 unicode61 一模一样,写入快两成。与 messages_fts 同在
/// `replace_units` 里维护;建表与换代在 open_conn(见 `CJK_FORMAT`)
const CJK_DDL: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS messages_cjk USING fts5(
  text,
  content='', contentless_delete=1,
  tokenize="ascii"
);
"#;

/// 两字组表的切法版本:哪些字算中日韩(`is_cjk`)、怎么切(`cjk_pairs`)、怎么建表(`CJK_DDL`)。改了
/// 就换个值——GUI 开库时整张表重建,扫描收尾的维护从头补(`Store::backfill_cjk`);只读的 MCP / CLI
/// 看到库里记的版本与自己的不一样就不用这张表,两字词照旧逐条 LIKE。`FTS_FORMAT` 管会话怎么变成
/// 单元,这里管单元怎么变成这张表的行:单元没变,换代用不着重解析
const CJK_FORMAT: &str = "1";

/// FTS 压缩的节奏(见 `Store::compact_fts`):距上次压缩满一天、或从没压过才压。没有记录
/// 就算到期——老库升级后、新建库首轮扫描收尾各压一次;`FTS_FORMAT` 换代时 open_conn 把
/// 记录清掉,换代的全量重写收尾也一定压
const FTS_COMPACT_EVERY_MS: i64 = 24 * 3600 * 1000;
/// 分块合并的块大小(FTS5 页):本机 561 MB 的 messages_fts 段实测 88 次合并、共 8 秒,
/// 每次持写锁不超过 120 ms(1000 页一块时最慢一次 550 ms,收藏切换会被它卡住)
const FTS_MERGE_PAGES: i64 = 250;

fn open_conn(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_millis(3000))?;
    let sessions_existed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sessions')",
        [],
        |row| row.get(0),
    )?;
    let usage_existed = table_exists(&conn, "usage")?;
    conn.execute_batch(DDL)
        .context("failed to initialize SQLite schema")?;
    // 用量明细的表是新加的(2026-12-25):老库里已有的会话先按合计各补一行(落在会话开始那一格、
    // 记在它的模型上,就是原先的算法),`FTS_FORMAT` "30" 的重解析再逐个换成明细——重解析那一两
    // 分钟里 Insights 的数不会缺,"各行之和 = 合计"也从头成立
    if sessions_existed && !usage_existed {
        conn.execute(
            &format!(
                "INSERT INTO usage(session_key, slot, model, unsplit)
                 SELECT key, {slot}, COALESCE(model, ''), tokens_used
                 FROM sessions WHERE tokens_used > 0",
                slot = slot_of("created_at")
            ),
            [],
        )?;
    }
    // tombstones.key 迁移(2026-08-24 加列,老库无此列;重复加列报错即忽略):
    // 墓碑按逻辑会话(key)+物理路径双轨屏蔽,多 location 副本不得复活已删会话
    let _ = conn.execute("ALTER TABLE tombstones ADD COLUMN key TEXT", []);
    // 放回识别的指纹列(2026-10-09):老墓碑的指纹是 NULL,永远不会被当成放回。逐列判:
    // 半途中断留下的半套列不得让下次开库报 duplicate column(那会被当成坏库重建)
    for column in ["file_size", "file_mtime"] {
        if !table_has_column(&conn, "tombstones", column)? {
            conn.execute(
                &format!("ALTER TABLE tombstones ADD COLUMN {column} INTEGER"),
                [],
            )?;
        }
    }
    if !table_has_column(&conn, "sessions", "parent_key")? {
        let tx = conn.transaction()?;
        tx.execute(
            "ALTER TABLE sessions ADD COLUMN parent_key TEXT NOT NULL DEFAULT ''",
            [],
        )?;
        // 只有从旧 schema 升级时才需要强制重解析 Grok；新库第一次增量扫描
        // 本来就会解析全部文件，不应额外记一个永久升级状态。
        if sessions_existed {
            tx.execute(
                "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('grok_parent_backfill', '1')",
                [],
            )?;
        }
        tx.commit()?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_sessions_parent ON sessions(parent_key)",
        [],
    )?;
    // FTS 派生规则换代:库里记的版本与 FTS_FORMAT 不一致且已有会话 → 挂 fts_reindex
    // 旗子,下一轮扫描把全部文件重解析一遍(增量按 mtime/size 跳过的也重来),否则
    // 旧行会按旧规则一直留着,直到用户手动全量刷新(Codex review 2026-09-14)
    if read_meta(&conn, "fts_format")?.as_deref() != Some(FTS_FORMAT) {
        if sessions_existed {
            conn.execute(
                "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('fts_reindex', '1')",
                [],
            )?;
            // 全量重写会给每一行留一份删除标记加一份新段,收尾必须压一次:清掉上次压缩的
            // 记录,让它到期
            conn.execute("DELETE FROM schema_meta WHERE key = 'fts_compacted_at'", [])?;
        }
        conn.execute(
            "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('fts_format', ?1)",
            params![FTS_FORMAT],
        )?;
    }
    // 两字组表:库里记的切法版本与 CJK_FORMAT 不一样(老库首开还没有这张表,或换了切法 / 分词器)
    // 就整张表重建,已有的消息由扫描收尾的维护补进去(`Store::backfill_cjk`,cjk_backfill 记补到哪条
    // messages.id)。补齐之前搜索不用它——表里只有之后写入的行,两字词照旧逐条 LIKE。全新的库没有
    // 消息可补,只记版本
    if read_meta(&conn, "cjk_format")?.as_deref() != Some(CJK_FORMAT) {
        let tx = conn.transaction()?;
        tx.execute_batch(&format!("DROP TABLE IF EXISTS messages_cjk;{CJK_DDL}"))?;
        if sessions_existed {
            tx.execute(
                "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('cjk_backfill', '0')",
                [],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('cjk_format', ?1)",
            params![CJK_FORMAT],
        )?;
        tx.commit()?;
    }
    // 远程 host 的系统家族(2026-12-29 Windows 远端支持):第一次同步探测后
    // 写回 'posix' / 'windows',后续同步与恢复命令都按它分流;空串 = 还没探测过
    if !table_has_column(&conn, "remote_hosts", "os")? {
        conn.execute(
            "ALTER TABLE remote_hosts ADD COLUMN os TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    // host 迁移(2026-09-01 远程会话加列;空串 = 本地)。老库首扫时既有行
    // 全部落 '',与远程装饰器生产的非空 host 天然分域,无需回填
    if !table_has_column(&conn, "sessions", "host")? {
        conn.execute(
            "ALTER TABLE sessions ADD COLUMN host TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    // agent 派出去的子会话(2026-10-12):Insights 的提问数与会话数不算它。只有 GUI 的 Insights
    // 读,不进 NEWEST_COLUMN(只读旁路不查它);老行是 0,FTS_FORMAT "15" 的重解析把它写对
    if !table_has_column(&conn, "sessions", "spawned")? {
        conn.execute(
            "ALTER TABLE sessions ADD COLUMN spawned INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    // 引擎自己认出的副本记下原件(2026-12-15,Alma 用 ACP 跑的 Codex):原件不在索引里时副本照常
    // 入库,原件来了按这一列收成认领(sync_linked_claims);认领表记着原件,原件没了放回来。只有
    // 扫描读它们,不进 NEWEST_COLUMN;老行是空串,FTS_FORMAT "26" 的重解析把 copy_of 写对
    if !table_has_column(&conn, "sessions", "copy_of")? {
        conn.execute(
            "ALTER TABLE sessions ADD COLUMN copy_of TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    if !table_has_column(&conn, "claimed_sessions", "original")? {
        conn.execute(
            "ALTER TABLE claimed_sessions ADD COLUMN original TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    // 记忆来源列(记忆可见层二期,2026-09-21):source = 所属来源的 id。memories 表还
    // 没发布过,但开发机上的库已按旧 DDL 建过;老行 source 为空,下一轮扫描按来源
    // 指纹重写(开发机上短暂存在过的 origin 列留着不碍事,DDL 与读写都不再提它)
    // 守卫写死列名、不引用 NEWEST_COLUMN:那个常量下次迁移就会改指别的列,这里跟着改指
    // 就会对已迁移的库再 ALTER 一次,duplicate column 让 open_or_rebuild 把好端端的索引
    // 当坏库重建(2026-09-22 review)
    if !table_has_column(&conn, "memories", "source")? {
        conn.execute(
            "ALTER TABLE memories ADD COLUMN source TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    // 部分索引须在 host 列就位后建(放 DDL 里对未迁移老库会 no such column):
    // host_counts 的 GROUP BY 从全表扫降为远小于全表的索引扫
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_sessions_host ON sessions(host) WHERE host != ''",
        [],
    )?;
    // titles_fts 回填(2026-09-14 加表):老库首次打开时表是空的而 sessions 不空,
    // 把既有标题一次性灌进去;之后由 upsert_session 逐行维护。判据是"空表且有
    // 会话",不记 schema_meta 旗子——全删过的库再开也只是白查一次 count
    let needs_titles: bool = conn.query_row(
        "SELECT (SELECT count(*) FROM titles_fts) = 0 AND EXISTS (SELECT 1 FROM sessions)",
        [],
        |r| r.get(0),
    )?;
    if needs_titles {
        conn.execute(
            "INSERT INTO titles_fts(key, title) SELECT key, title FROM sessions WHERE title != ''",
            [],
        )?;
    }
    Ok(conn)
}

/// 最近一次迁移加的、**只读读者(wake-mcp / wake-cli)会查的**列——`open_read_only`
/// 用它判断库够不够新。加了只读路径要读的新列就改这里,否则只读入口会放行老库、
/// 深处查询才报 no such column;只有 GUI 读的表/列(如 wake_lookups)不算,否则
/// 一次 GUI 侧的加表就让旁路二进制对所有老库拒开
const NEWEST_COLUMN: (&str, &str) = ("memories", "source");
/// 最近一次迁移加的、只读读者会查的表(wake_list_memories 读 memories),与
/// NEWEST_COLUMN 同一用途、同一维护规矩。可有可无的加速表不算:两字组表(messages_cjk)由只读读者
/// 在查询时按库里记的切法版本判断能不能用(`cjk_index_ready`),用不了就照旧逐条 LIKE,不该因此拒开老库
const NEWEST_TABLE: &str = "memories";

/// schema_meta 里的一个值(开库时的迁移判断与 `Store::meta_value` 共用)
fn read_meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM schema_meta WHERE key = ?1",
        params![key],
        |r| r.get(0),
    )
    .optional()
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type IN ('table','view') AND name = ?1)",
        params![table],
        |r| r.get(0),
    )?)
}

/// 只读连接:不建表、不迁移、不改 journal_mode(旁路进程用;`open_read_only`
/// 与只读 Store 的 insights 临时连接共用,别的入口不要直开)
fn open_conn_ro(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_millis(3000))?;
    Ok(conn)
}

fn table_has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 打开索引库;打不开就把它连同 WAL/SHM 一起挪到 `.corrupt` 旁路再建一个空的。
/// 索引本来就能从磁盘全量重扫恢复,重建的真实损失只有 user_data(收藏/置顶)
/// 与 location 配置——而它远好过 GUI 无提示秒退。
/// 返回的 `Some(_)` 是给用户看的说明文案。
pub fn open_or_rebuild(path: &Path) -> Result<(Store, Option<String>)> {
    let first = match Store::open(path) {
        Ok(store) => return Ok((store, None)),
        Err(e) => e,
    };
    // 挪走的是**真实文件**:默认路径是符号链接时链接留着、新库仍沿链接建在目标处,GUI 手里
    // `IndexLock` 锁的正是目标旁那把;挪链接本身会让锁留在旧目标旁、新库无人看管
    // (Codex review 2026-09-23)。重开仍走原路径,`Store.path` 与远程镜像目录不变。
    // 三件套一起挪:留下 WAL 或 SHM 任何一个,新库都会接着读旧日志
    let real = canonical(path);
    let backup = std::path::PathBuf::from(format!("{}.corrupt", real.display()));
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::rename(&real, &backup);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", real.display()));
    }
    let store = Store::open(path).with_context(|| format!("rebuild failed after: {first}"))?;
    Ok((
        store,
        Some(format!(
            "Index was damaged and has been rebuilt — stars, pins and location \
             settings are gone. The old file is kept at {}",
            backup.display()
        )),
    ))
}

/// 索引库的**跨进程**写者锁。`scanner::SCAN_GATE` 只管一个进程里的两条扫描串行,
/// 这把锁管进程之间:GUI 与 `wake-cli refresh` / `wake-cli index` / scan bin 都是写者,
/// 同一时刻只能有一个——两个进程各建一份 roster,launchd 与 Dock 起的 GUI 看到的 env
/// 未必相同(CODEX_HOME / XDG_DATA_HOME / WAKE_HOME 各解各的根),删除检测会把对方收进来
/// 的会话当"磁盘已删"清掉、下一轮再由对方加回,每十分钟互删一次;靠 busy_timeout 排队
/// 解决不了这个,只能不并发。
///
/// 形态:`<db>.lock` 旁路文件上的文件锁(unix flock / Windows LockFileEx,std 的
/// `File::try_lock`),路径按库的**真实路径**派生——`--db` 给到符号链接别名也得撞上同一把。
/// **GUI 另持一把 `<db>.lock.app`**:别人拿不到主锁时探这把锁,拿不到就是有个活着的 GUI——
/// 锁随进程生死,不会残留,"持有者是不是 GUI"这条决定 GUI 等不等、CLI 怎么措辞的判据
/// 只认它。持有者自述(`"wake-cli refresh 4242"`)另写在 `<db>.lock.holder`,**只用来点名**:
/// 它写在拿到锁之后,拿到与写完之间读到的是上一任的残留,拿它做判断就会把新起的 GUI 误
/// 劝退;也不写进锁文件——Windows 的文件锁是强制锁,别的句柄读不到被锁的内容(三条都是
/// 2026-09-23 Codex review)。
/// **谁写库谁持有,且持有期必须盖住读写 `Store` 的整个生命期**:GUI 从启动持到退出
/// (watcher 与扫描随时会写),CLI 写命令只在干活那几秒持有;只读旁路(wake-mcp、
/// wake-cli 的查询)不拿。锁不长在 `Store::open` 里,因为同一进程会同时开多个 Store
/// (scanner_finale 的用例、Dock 重开)而 `open_or_rebuild` 还会把库挪走重开,锁的生命期
/// 得独立于单个 Store——写者名单是封闭的,见 `Store::open` 的约定。锁跟着文件描述符走,
/// 进程退出(含 SIGKILL)即释放,不留残骸;锁文件本身不删——删了别人接着 open 出来的
/// 是另一个 inode,两把锁互不相见
pub struct IndexLock {
    _file: File,
    /// GUI 才有的第二把(`<db>.lock.app`)
    _app: Option<File>,
}

/// 拿不到锁时的持有者:`app` 来自 `.lock.app` 那把锁(活着的 GUI 才持有),文字来自
/// 旁路自述(可能残留,只用来点名)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockHolder {
    pub app: bool,
    description: String,
}

impl LockHolder {
    fn new(app: bool, note: &str) -> Self {
        let description = match note.trim() {
            "" => "another process",
            s => s,
        };
        Self {
            app,
            description: description.to_string(),
        }
    }
}

impl std::fmt::Display for LockHolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.description)
    }
}

/// `IndexLock::try_acquire` 的结果
pub enum Ownership {
    Ours(IndexLock),
    Held(LockHolder),
}

/// `IndexLock::acquire_or_wait` 的结果
pub enum Wait {
    Ours(IndexLock),
    /// GUI 持有:没等,它不会让
    HeldByApp(LockHolder),
    /// 等满了还是别人的
    TimedOut(LockHolder),
}

/// GUI 拿锁时报的种类名;CLI 写命令写 "wake-cli index" / "wake-cli refresh"。种类是
/// GUI 才多持 `.lock.app` 那把锁
pub const LOCK_KIND_APP: &str = "Wake";

fn open_lock_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl IndexLock {
    /// `<db>.lock`,按库的真实路径派生(见 `canonical`)
    pub fn path_for(db: &Path) -> PathBuf {
        PathBuf::from(format!("{}.lock", canonical(db).display()))
    }

    /// 持有者自述的旁路文件 `<db>.lock.holder`
    fn holder_path(lock: &Path) -> PathBuf {
        PathBuf::from(format!("{}.holder", lock.display()))
    }

    /// GUI 的第二把锁 `<db>.lock.app`
    fn app_path(lock: &Path) -> PathBuf {
        PathBuf::from(format!("{}.app", lock.display()))
    }

    /// 非阻塞。`kind` 是自述的前半段,pid 由这里补
    pub fn try_acquire(db: &Path, kind: &str) -> std::io::Result<Ownership> {
        let path = Self::path_for(db);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = open_lock_file(&path)?;
        match file.try_lock() {
            Ok(()) => {
                // 自述只用来点名,写不进去(权限一类)不能把刚到手的主锁放掉——放掉后 GUI 的
                // 对策是无锁启动,那就成了并发写库;尽力写,写不成别人只看到 "another process"
                // (Codex review 2026-09-23)
                let _ = std::fs::write(
                    Self::holder_path(&path),
                    format!("{kind} {}", std::process::id()),
                );
                // 主锁到手就算拿到了;`.lock.app` 拿不到(权限一类)只让别人认不出这是 GUI:
                // CLI 会当成别的写者退让,另一个 GUI 会等满再报——都不会并发写库
                let app = if kind == LOCK_KIND_APP {
                    Self::take_app_lock(&path).ok()
                } else {
                    None
                };
                Ok(Ownership::Ours(IndexLock {
                    _file: file,
                    _app: app,
                }))
            }
            Err(TryLockError::WouldBlock) => {
                // 主锁被占是已经确认的事实,探 `.lock.app` 失败不能把它翻成 I/O 错——GUI 对
                // 拿锁出错的对策是无锁启动,那就成了并发写库;保守按"被占、不是 GUI"报,
                // GUI 会等、CLI 会退让(Codex review 2026-09-23)
                let app = Self::app_lock_is_held(&path).unwrap_or(false);
                let note = std::fs::read_to_string(Self::holder_path(&path)).unwrap_or_default();
                Ok(Ownership::Held(LockHolder::new(app, &note)))
            }
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// 主锁在手时拿 `.lock.app`(独占)。活着的 GUI 只可能是我们自己,所以它本该是空的;
    /// 别人的共享锁探测会瞬时占住几微秒(拿到即放),撞上就隔一下再拿,别当失败
    fn take_app_lock(lock: &Path) -> std::io::Result<File> {
        let path = Self::app_path(lock);
        let mut tries = 0;
        loop {
            let file = open_lock_file(&path)?;
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if tries < 50 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(std::io::Error::other(
                        "another Wake holds the app lock while the index lock was free",
                    ))
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
    }

    /// 探 `.lock.app`:以**共享锁**探,拿到即放,拿不到就是有个活着的 GUI 持着独占锁。
    /// 共享锁探测者之间不互斥——两个 CLI 或 CLI 与正在启动的 GUI 同时探,用独占锁探会把
    /// 对方的瞬时占用当成 GUI(Codex review 2026-09-23)
    fn app_lock_is_held(lock: &Path) -> std::io::Result<bool> {
        let probe = open_lock_file(&Self::app_path(lock))?;
        match probe.try_lock_shared() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// 有没有一个活着的 Wake 窗口用着这个库:只探 `.lock.app`,不碰主锁、不写自述。Windows /
    /// Linux 上点开的 `wake://` 链接据此决定交给它还是自己起(`links`);探不出来按没有算
    pub fn app_running(db: &Path) -> bool {
        Self::app_lock_is_held(&Self::path_for(db)).unwrap_or(false)
    }

    /// 等着拿(GUI 启动用,阻塞调用方,放在开窗之前):持有者是 CLI 写命令就隔 100ms
    /// 再试直到 `timeout`——它几秒到几十秒就完;是另一个 GUI 立刻放弃,它不会让。
    /// 用轮询不用阻塞的 `File::lock`:阻塞版认不出持有者中途从 CLI 换成了 GUI,
    /// 会无窗地挂死
    pub fn acquire_or_wait(db: &Path, kind: &str, timeout: Duration) -> std::io::Result<Wait> {
        let deadline = Instant::now() + timeout;
        loop {
            match Self::try_acquire(db, kind)? {
                Ownership::Ours(lock) => return Ok(Wait::Ours(lock)),
                Ownership::Held(holder) if holder.app => return Ok(Wait::HeldByApp(holder)),
                Ownership::Held(holder) if Instant::now() >= deadline => {
                    return Ok(Wait::TimedOut(holder))
                }
                Ownership::Held(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}

/// `Store.path` 的形态:相对路径按 cwd 补成绝对——`--db wake.db` 这种相对目录不然会以相对
/// 形态拼进远程镜像的 file_path,换个 cwd 就读不到;**不解析符号链接**:远程镜像
/// `remotes/<host>` 挂在"你打开的那个路径"旁边,把库文件链到别的盘、链接留在默认位置的
/// 用户,镜像一直在默认目录里,解析了就找不到、下一轮扫描会把远程会话全判成已删(两条都是
/// 2026-09-23 Codex review)。锁文件另按 `canonical` 落在真实文件旁
fn anchored(db: &Path) -> PathBuf {
    std::path::absolute(db).unwrap_or_else(|_| db.to_path_buf())
}

/// 库的真实绝对路径:文件在就解析它本身;还不在(`index` 建库前、清过索引再启动)就
/// 顺着符号链接走到目标、解析目标的父目录再接文件名——`Store::open` 沿链接建库建在目标
/// 处,锁得提前落在那里;都解析不了原样用。锁文件落在哪、`open_or_rebuild` 挪哪个文件按它(`Store.path` 不按,见 `anchored`)
fn canonical(db: &Path) -> PathBuf {
    if let Ok(real) = db.canonicalize() {
        return strip_verbatim(real);
    }
    let mut target = db.to_path_buf();
    for _ in 0..8 {
        let Ok(link) = std::fs::read_link(&target) else {
            break;
        };
        target = match target.parent() {
            Some(dir) => dir.join(link),
            None => link,
        };
    }
    match (target.parent(), target.file_name()) {
        (Some(dir), Some(name)) => dir
            .canonicalize()
            .map(|dir| strip_verbatim(dir).join(name))
            .unwrap_or_else(|_| target.clone()),
        _ => target,
    }
}

/// Windows 的 `canonicalize` 给的是 `\\?\C:\…` 的 verbatim 形态;它存进 `Store.path`、
/// 派生成 `remotes/<host>` 根再与库里既有的 `C:\…` 形态的 file_path 按字符串前缀比,就
/// 全对不上(Codex review 2026-09-23)。盘符与 UNC 两种各剥回普通写法;其他平台原样
fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

/// 这文件是不是 Wake 自己的索引:`wake-cli refresh --db` 指错到别家 SQLite(Cursor 的
/// state.vscdb、Hermes 的 state.db)时,`Store::open` 会对它改 journal_mode、建 Wake 的表——
/// 别家数据只读是铁律(Codex review 2026-09-23)。只读开、只看三张表在不在,老版本的 Wake
/// 索引照样认(refresh 要能升级它);打不开、不是 SQLite 都算不是
pub fn is_wake_index(path: &Path) -> bool {
    let Ok(conn) = open_conn_ro(path) else {
        return false;
    };
    ["schema_meta", "sessions", "messages_fts"]
        .iter()
        .all(|table| table_exists(&conn, table).unwrap_or(false))
}

/// "没有索引"这一句的唯一出处:只读旁路(wake-mcp / wake-cli 查询)与 `wake-cli refresh`
/// 说的是同一句,docs/cli.md 的排障条目照抄它
pub fn missing_index(path: &Path) -> String {
    format!(
        "no Wake index at {} — launch Wake once to build it",
        path.display()
    )
}

/// `Store::year_activity` 的结果:年度总结要的原始行,分桶与补数在 `wrapped`
#[derive(Debug, Clone, Default)]
pub struct YearActivity {
    pub prompts: Vec<YearPrompt>,
    pub sessions: Vec<YearSession>,
    /// 窗内花掉的 token,按 (agent, 模型) 合计
    pub tokens: Vec<YearTokens>,
    /// 索引里所有 Claude Code 会话的原生 id(任何 host、归档与否;转录没了、数字还留着的也在内——
    /// 它们的提问已经数过了)
    pub claude_ids: std::collections::HashSet<String>,
}

/// 窗内花在一个模型上的 token
#[derive(Debug, Clone)]
pub struct YearTokens {
    pub agent: String,
    /// 调用用的模型;来源不记的是会话的模型,都没有为空
    pub model: String,
    pub tokens: i64,
}

/// 一次主线用户提问
#[derive(Debug, Clone)]
pub struct YearPrompt {
    pub agent: String,
    pub ts: i64,
}

/// 窗内新开的一个会话
#[derive(Debug, Clone)]
pub struct YearSession {
    /// agent 派出去的子会话
    pub spawned: bool,
    /// 会话最后用的模型
    pub model: Option<String>,
    pub agent: String,
}

/// `Store::sessions_untouched_since` 的一行
#[derive(Debug, Clone)]
pub struct UntouchedSession {
    pub key: String,
    pub title: String,
    pub project_name: String,
    pub file_path: String,
    pub source: Option<String>,
}

/// 读写分连接(WAL 单写多读);Connection 非 Sync,各自套 Mutex
pub struct Store {
    write: Mutex<Connection>,
    read: Mutex<Connection>,
    /// insights() 开临时连接用:统计要连扫 messages 几十毫秒,共用唯一
    /// 读连接会让 UI 线程的列表查询排队等它(2026-08-27 Codex review)
    path: std::path::PathBuf,
    /// `open_read_only` 建的实例:所有连接(含 insights 的临时连接)都只读,
    /// 写方法在运行期报 SQLITE_READONLY
    read_only: bool,
    /// `create_counts_only` 建的实例:写入时丢掉消息正文
    counts_only: bool,
}

impl Store {
    /// 读写打开(建表、迁移)。**写真实索引的进程必须先持 `IndexLock`**,名单是封闭的:
    /// GUI(main.rs `hold_index_lock`)、`scanner::build_index` / `refresh_index`、
    /// scan bin——新写者照做。锁为什么不在这里拿,见 `IndexLock` 的注释
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            write: Mutex::new(open_conn(path)?),
            read: Mutex::new(open_conn(path)?),
            path: anchored(path),
            read_only: false,
            counts_only: false,
        })
    }

    /// 新建一份只用来数的索引(temp_index.rs,用完就删):会话与每条消息的角色、时间都在,正文与标题
    /// 不存。对话不落进临时目录,也省掉首扫绝大部分时间——那是花在正文与它的全文索引上的。搜不出
    /// 东西,所以不给 crate 外面用
    pub(crate) fn create_counts_only(path: &Path) -> Result<Self> {
        anyhow::ensure!(!path.exists(), "{} already exists", path.display());
        Ok(Self {
            counts_only: true,
            ..Self::open(path)?
        })
    }

    pub(crate) fn counts_only(&self) -> bool {
        self.counts_only
    }

    /// 会话行入库时的样子:只数数的库不存标题(正文在 `write_session_guarded` 里丢)。没人读它,而
    /// `upsert_session` 每次都要先在 titles_fts 里按 key 整表找一遍旧标题——表空着,这一步才不随
    /// 会话数变慢
    fn stored<'a>(&self, meta: &'a SessionMeta) -> std::borrow::Cow<'a, SessionMeta> {
        if self.counts_only {
            std::borrow::Cow::Owned(SessionMeta {
                title: String::new(),
                ..meta.clone()
            })
        } else {
            std::borrow::Cow::Borrowed(meta)
        }
    }

    /// 只读打开既有索引库(wake-mcp 这类旁路读者用):不建表、不迁移、不改
    /// journal_mode;库不存在或 schema 太老直接报错——重建权只归 GUI 的
    /// `open_or_rebuild`,旁路进程绝不能把正在被 GUI 写的库挪走重建
    /// (例外只有两个,都先拿 `IndexLock`:库不存在时 `scanner::build_index` 建一个,
    /// Wake 没开时 `scanner::refresh_index` 增量刷一轮)。
    /// WAL 下读者不阻塞 GUI 写入;只读连接要能建 -shm,同用户下目录可写即可
    pub fn open_read_only(path: &Path) -> Result<Self> {
        if !path.is_file() {
            anyhow::bail!("{}", missing_index(path));
        }
        let read = open_conn_ro(path)?;
        if !table_has_column(&read, NEWEST_COLUMN.0, NEWEST_COLUMN.1)?
            || !table_exists(&read, NEWEST_TABLE)?
        {
            anyhow::bail!(
                "Wake index at {} is empty or from an older version — launch Wake once to upgrade it",
                path.display()
            );
        }
        Ok(Self {
            // Store 的形状要求有 write 连接;这里给的同样是只读句柄
            write: Mutex::new(open_conn_ro(path)?),
            read: Mutex::new(read),
            path: anchored(path),
            read_only: true,
            counts_only: false,
        })
    }

    /// 索引覆盖到的最新会话活动时间(epoch ms;空库 None)。wake-mcp 把它随
    /// 每次工具返回带给 agent,让对方知道索引有多新——GUI 没跑时 watcher 不在,
    /// 搜索/列表只反映到这个时刻(读会话是现场解析,不受影响)
    pub fn latest_activity(&self) -> Result<Option<i64>> {
        let conn = self.read.lock().unwrap();
        let latest: Option<i64> =
            conn.query_row("SELECT MAX(updated_at) FROM sessions", [], |r| r.get(0))?;
        Ok(latest.filter(|t| *t > 0))
    }

    // ---------- 写路径(扫描器/用户操作) ----------

    pub fn write_session(
        &self,
        meta: &SessionMeta,
        file_mtime: i64,
        units: &[IndexUnit],
    ) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        // 不经裁决的直写只有测试在用(生产路径全走 write_session_guarded),
        // 不带 Wake 调用记录与用量明细(合计自成一行)
        write_session_tx(&tx, meta, file_mtime, units, &[], &[])?;
        tx.commit()?;
        Ok(())
    }

    /// 增量写入的并发安全版:胜者比较与写入**同一事务**——先查后写分开时,
    /// 败方副本的事件能与全量扫描交错、后发落库,让 file_path 违背 mtime 裁决
    /// (2026-08-24 Codex review)。裁决与 scanner 枚举时的候选排序是同一把尺子:
    /// 先比副本所属实例的 `dedup_rank`(`rank_of` 按 file_path 给出,小者胜),
    /// 同级再比 mtime 新者、平局路径字典序——两条路径尺子不一,会话就会在两份
    /// 副本之间摇摆(2026-09-15 Codex review)。`supersedes` 是刚解析失败的那份
    /// 副本(路径 + 枚举时看到的 mtime,scanner 回退分支传入):库里这条 key 的行
    /// 若正是它——同路径,且 file_mtime 不晚于枚举时看到的 mtime(quick 阶段占位
    /// 的 0、早先入库后来损坏的旧版本都算)——它已不是竞争者,本次写入直接接管;
    /// 期间 watcher 已把修好的同路径文件成功入库(mtime 更新)则不让位,照常裁决。判定与写入必须
    /// 同一事务,先查再删再写会让并发写入的第三份副本被误删;单凭 file_mtime=0
    /// 推断占位也不行,真实文件同样可能给 0(Codex review 二、三、四轮)。
    /// 返回 false = 本次是败方副本,一字未写。`usage` 是这次解析出的用量明细
    /// (`ParsedSession::usage`),随会话同一事务入库
    #[allow(clippy::too_many_arguments)]
    pub fn write_session_guarded(
        &self,
        meta: &SessionMeta,
        file_mtime: i64,
        units: &[IndexUnit],
        lookups: &[WakeLookup],
        usage: &[UsageEvent],
        rank_of: &dyn Fn(&str) -> u8,
        supersedes: Option<(&str, i64)>,
        copy_of: Option<&str>,
    ) -> Result<bool> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        // 被外壳产品认领的替身不入库。与写入同一事务:认领在并发间隙落地也挡得住
        if is_claimed(&tx, &meta.key)? {
            return Ok(false);
        }
        let cur: Option<(String, i64)> = tx
            .query_row(
                "SELECT file_path, file_mtime FROM sessions WHERE key = ?1",
                params![meta.key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((cur_path, cur_mtime)) = cur {
            // 让位只认"库里还是我们解析失败的那个版本或更旧的":同路径且行上的
            // file_mtime ≤ 枚举时看到的 mtime(quick 占位的 0 自然包含;早先入库、
            // 后来损坏的转录是"更旧");期间 watcher 已把修好的同路径文件成功入库
            //(mtime 更新)就不让位,照常裁决(Codex review 第四轮)
            let yields = supersedes
                .is_some_and(|(failed, seen_mtime)| failed == cur_path && cur_mtime <= seen_mtime);
            if cur_path != meta.file_path && !yields {
                let (cur_rank, new_rank) = (rank_of(&cur_path), rank_of(&meta.file_path));
                let loses = cur_rank < new_rank
                    || (cur_rank == new_rank
                        && (cur_mtime > file_mtime
                            || (cur_mtime == file_mtime
                                && cur_path.as_str() < meta.file_path.as_str())));
                if loses {
                    return Ok(false); // 事务未提交即弃
                }
            }
        }
        // 引擎自己认出的副本(`ParsedSession::copy_of`):原件在(`original_present`)就改记成认领、
        // 已入库的旧行删掉(删了才算库变了),枚举此后按 key 跳过它;原件不在照常入库、记下原件。
        // 放在副本裁决之后:同一会话的旧备份收到事件时,不能借它认出的原件把胜出的那份删掉
        if let Some(original) = copy_of {
            if original_present(&tx, original)? {
                let removed = claim_copy(&tx, &meta.key, original)?;
                tx.commit()?;
                return Ok(removed);
            }
        }
        let blank: Vec<IndexUnit>;
        let units = if self.counts_only {
            blank = units
                .iter()
                .map(|u| IndexUnit {
                    text: String::new(),
                    sidechain_id: u.sidechain_id.clone(),
                    ..*u
                })
                .collect();
            &blank
        } else {
            units
        };
        write_session_tx(&tx, &self.stored(meta), file_mtime, units, lookups, usage)?;
        tx.prepare_cached("UPDATE sessions SET copy_of = ?2 WHERE key = ?1 AND copy_of <> ?2")?
            .execute(params![meta.key, copy_of.unwrap_or_default()])?;
        // 原件不在、副本照常入库:原件若是"转录没了、数字留着"的,那些数就是这份副本的——副本
        // 现在自己带着,留着就算两遍
        if let Some(original) = copy_of {
            forget_numbers(&tx, original)?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// 引擎自己认出的副本(sessions.copy_of / claimed_sessions.original)按原件在不在
    /// (`original_present`)对账:原件没了的认领撤销(副本下一轮扫描回来),原件进了索引的副本
    /// 收成认领并删行。扫描开头、写库循环之后各跑一次——冷启动时外壳(Alma)排在 roster 末尾,
    /// 它的线程比副本后入库。都没有要动的只在读连接上看一眼。返回库是否变了
    pub fn sync_linked_claims(&self) -> Result<bool> {
        const STALE: &str = "SELECT c.key FROM claimed_sessions c WHERE c.original <> ''
                             AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.key = c.original)
                             AND NOT EXISTS (SELECT 1 FROM tombstones b WHERE b.key = c.original)";
        const DUE: &str = "SELECT s.key, s.copy_of FROM sessions s WHERE s.copy_of <> ''
                           AND (EXISTS (SELECT 1 FROM sessions o WHERE o.key = s.copy_of)
                                OR EXISTS (SELECT 1 FROM tombstones b WHERE b.key = s.copy_of))";
        let pending = |conn: &Connection| -> Result<bool> {
            Ok(conn.query_row(
                &format!("SELECT EXISTS ({STALE}) OR EXISTS ({DUE})"),
                [],
                |r| r.get(0),
            )?)
        };
        if !pending(&self.read.lock().unwrap())? {
            return Ok(false);
        }
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        let released = tx.execute(
            &format!("DELETE FROM claimed_sessions WHERE key IN ({STALE})"),
            [],
        )?;
        let due: Vec<(String, String)> = tx
            .prepare(DUE)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (key, original) in &due {
            claim_copy(&tx, key, original)?;
        }
        tx.commit()?;
        Ok(released > 0 || !due.is_empty())
    }

    pub fn write_meta_only(&self, metas: &[(SessionMeta, i64)]) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        for (meta, mtime) in metas {
            // quick 路径也是写库路径,认领的替身同样挡在门外
            if !is_claimed(&tx, &meta.key)? {
                upsert_session(&tx, &self.stored(meta), *mtime, None)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Sidecar-only updates must not replace transcript contents or steal a
    /// session from another copy. Changed files go through normal parsing;
    /// children inherit their project through replace_parent_links instead.
    /// A field the sidecar does not know (`None` / empty) is left as it is.
    pub(crate) fn update_sidecar_meta(
        &self,
        refs: &[SessionFileRef],
        updates: &HashMap<String, SidecarMeta>,
    ) -> Result<bool> {
        if updates.is_empty() {
            return Ok(false);
        }
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        let mut changed = false;
        for r in refs {
            let Some(update) = updates.get(&r.file_path) else {
                continue;
            };
            // 每轮扫描对每份胜出的副本都跑一遍,语句走缓存、不每行重新编译
            if let Some(project) = update.project.as_deref().filter(|p| !p.is_empty()) {
                let name = crate::adapters::parse_utils::project_name_of(project);
                changed |= tx
                    .prepare_cached(
                        "UPDATE sessions SET project_path = ?1, project_name = ?2
                         WHERE file_path = ?3 AND file_mtime = ?4 AND file_size = ?5
                           AND parent_key = '' AND (project_path <> ?1 OR project_name <> ?2)",
                    )?
                    .execute(params![project, name, r.file_path, r.mtime_ms, r.size])?
                    > 0;
            }
            // 模型与来源徽章:侧档知道才写,不知道的不清掉库里已有的
            for (column, value) in [("model", &update.model), ("source", &update.source)] {
                let Some(value) = value.as_deref().filter(|v| !v.is_empty()) else {
                    continue;
                };
                changed |= tx
                    .prepare_cached(&format!(
                        "UPDATE sessions SET {column} = ?1
                         WHERE file_path = ?2 AND file_mtime = ?3 AND file_size = ?4
                           AND {column} IS NOT ?1"
                    ))?
                    .execute(params![value, r.file_path, r.mtime_ms, r.size])?
                    > 0;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// schema_meta 里的一个值;没有、或读不出都给 None
    fn meta_value(&self, key: &str) -> Option<String> {
        read_meta(&self.read.lock().unwrap(), key).unwrap_or(None)
    }

    /// schema_meta 里的一次性旗子(升级后要补做的事),做完由 scanner 清掉
    fn has_meta_flag(&self, key: &str) -> bool {
        self.meta_value(key).is_some()
    }

    fn clear_meta_flag(&self, key: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute("DELETE FROM schema_meta WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// 旧索引第一次升级到父子会话 schema 后，现有 Grok 行需要强制重解析，
    /// 才能把临时 worktree cwd 统一回主会话项目。
    pub fn needs_grok_parent_backfill(&self) -> bool {
        self.has_meta_flag("grok_parent_backfill")
    }

    pub fn finish_grok_parent_backfill(&self) -> Result<()> {
        self.clear_meta_flag("grok_parent_backfill")
    }

    /// FTS 派生规则换代后(见 `FTS_FORMAT`)全部文件要重解析一遍;由 scanner 在
    /// 一轮没有解析失败的扫描后清掉,失败过就留着下次再来
    pub fn needs_fts_reindex(&self) -> bool {
        self.has_meta_flag("fts_reindex")
    }

    pub fn finish_fts_reindex(&self) -> Result<()> {
        self.clear_meta_flag("fts_reindex")
    }

    /// 该不该做一次 FTS 压缩(节奏见 `FTS_COMPACT_EVERY_MS`)。读不出记录按到期算——
    /// 多压一次只费几秒
    pub fn fts_compaction_due(&self, now: i64) -> bool {
        self.meta_value("fts_compacted_at")
            .and_then(|v| v.parse::<i64>().ok())
            .is_none_or(|at| now.saturating_sub(at) >= FTS_COMPACT_EVERY_MS)
    }

    /// 把四张 FTS 表各自的段合并成一棵 b-tree,顺带丢掉删除标记。会话每重写一次
    /// (watcher 的增量、`FTS_FORMAT` 换代的全量重解析)都只追加新段与删除标记,automerge
    /// 收不回大段里的旧版本:本机实测 661 MB 的库里 557 MB 是 messages_fts 的段,压完
    /// 87 MB,多词查询从 10–20 ms 降到 0.4–2 ms。
    ///
    /// 按 FTS5 文档的分块做法:第一次 merge 传负数(所有段归到同一层、开局),之后传正数
    /// 续跑,`total_changes` 的增量小于 2 就是做完了。每块之间放开写锁,watcher 写入与
    /// 收藏切换照常插队;插进来的新段由正数续跑接着并,不会让合并重新开局
    pub fn compact_fts(&self, now: i64) -> Result<()> {
        // 防御上限:持续有写入时合并也终会收敛,这里只防万一卡在循环里(250 页一块,
        // 一万块远超任何真实索引)
        const MAX_CHUNKS: usize = 10_000;
        for table in ["messages_fts", "messages_cjk", "titles_fts", "memories_fts"] {
            let sql = format!("INSERT INTO {table}({table}, rank) VALUES ('merge', ?1)");
            let mut pages = -FTS_MERGE_PAGES;
            for _ in 0..MAX_CHUNKS {
                let conn = self.write.lock().unwrap();
                let before = conn.total_changes();
                conn.execute(&sql, params![pages])?;
                let done = conn.total_changes() - before < 2;
                drop(conn);
                if done {
                    break;
                }
                pages = FTS_MERGE_PAGES;
            }
        }
        self.write.lock().unwrap().execute(
            "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('fts_compacted_at', ?1)",
            params![now.to_string()],
        )?;
        Ok(())
    }

    /// 老库升级或换了切法之后(见 `CJK_FORMAT`)把已有的消息补进两字组表(`messages_cjk`;open_conn
    /// 重建表时挂 cjk_backfill,值是补到哪条 messages.id)。按 id 分块,每块一个写事务、块之间放开
    /// 写锁,监听的增量写入照常插队;中途退出下次接着补。补完撤掉旗子,搜索才开始用这张表
    pub fn backfill_cjk(&self) -> Result<()> {
        // 一块 2000 行,本机正文平均每行两百多字,一块的写锁持有在几十毫秒以内
        const ROWS: i64 = 2000;
        let Some(mut after) = self
            .meta_value("cjk_backfill")
            .and_then(|v| v.parse::<i64>().ok())
        else {
            return Ok(());
        };
        loop {
            let mut conn = self.write.lock().unwrap();
            let tx = conn.transaction()?;
            let rows: Vec<(i64, String)> = tx
                .prepare_cached("SELECT id, text FROM messages WHERE id > ?1 ORDER BY id LIMIT ?2")?
                .query_map(params![after, ROWS], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let Some(&(last, _)) = rows.last() else {
                tx.execute("DELETE FROM schema_meta WHERE key = 'cjk_backfill'", [])?;
                tx.commit()?;
                return Ok(());
            };
            {
                let mut cjk = CjkRows::new(&tx)?;
                for (id, text) in &rows {
                    // 之后写入的行已经由 replace_units 带进表里了:先删再写
                    cjk.forget(*id, text)?;
                    cjk.put(*id, text)?;
                }
            }
            // 整库重建会把旗子撤掉:这时 UPDATE 什么都不改,剩下的行照样补完(都是幂等的)
            tx.execute(
                "UPDATE schema_meta SET value = ?1 WHERE key = 'cjk_backfill'",
                params![last.to_string()],
            )?;
            tx.commit()?;
            after = last;
        }
    }

    /// 压缩后空闲页占到三成、且至少 64 MiB 才 VACUUM,把文件真正缩回去(Settings → Data
    /// 显示的占用随之下降)。VACUUM 持写锁重写整个文件(本机 161 MB 约 1 秒),所以只在
    /// 确有大块空闲时做;做完把 WAL 截断,否则 WAL 文件会停在整库那么大
    pub fn reclaim_free_pages(&self) -> Result<()> {
        let conn = self.write.lock().unwrap();
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let free: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        if free * 10 < pages * 3 || free * page_size < 64 << 20 {
            return Ok(());
        }
        conn.execute_batch("VACUUM")?;
        // 有读者(MCP / CLI 进程)占着快照时截不了,下次检查点再缩;不算失败
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(())
    }

    /// 当前胜出副本的 `(key, file_path)`，scanner 用 file_path 把同一 agent
    /// 的多 location 会话交回真正拥有它的 adapter 快照。
    pub fn session_sources_for_agent(&self, agent: AgentId) -> Result<Vec<(String, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT key, file_path FROM sessions WHERE agent_id = ?1 ORDER BY key",
        )?;
        let rows = stmt.query_map(params![agent.as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// scanner 在替换全量关系前用它找出解除/换父的 child；这些会话必须先
    /// 从自己的源文件重解析，恢复被父项目覆盖前的 canonical project。
    pub fn parent_links_for_agent(&self, agent: AgentId) -> Result<HashMap<String, String>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT key, parent_key FROM sessions
             WHERE agent_id = ?1 AND parent_key != '' ORDER BY key",
        )?;
        let rows = stmt.query_map(params![agent.as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 用某家 adapter 的全量快照原子替换父子关系。只接受库内存在、同 agent、
    /// 非自指的父子键；陈旧关系会被清空。返回是否真的改变了任何行。
    pub fn replace_parent_links(&self, agent: AgentId, links: &[(String, String)]) -> Result<bool> {
        // 关系每批 watcher 事件都会对账一遍,绝大多数时候什么都没变:在读连接上比一眼即回,
        // 不开写事务(replace_claims 同款早退)。有要改的也只改那几行——Claude 的子代理一挂就是
        // 上千条关系,整组清掉重写一次要持写锁十几毫秒
        if parent_link_changes(&self.read.lock().unwrap(), agent, links)?.is_empty() {
            return Ok(false);
        }
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        // 写事务里再算一遍:读连接那一眼之后可能有别的写入
        let changes = parent_link_changes(&tx, agent, links)?;
        let mut changed = false;
        {
            let mut clear =
                tx.prepare_cached("UPDATE sessions SET parent_key = '' WHERE key = ?1")?;
            // 项目在 parent_link_changes 里按这一轮的关系算好:逐行照父会话此刻的抄,结果就看
            // 先写父还是先写子
            let mut set = tx.prepare_cached(
                "UPDATE sessions AS child SET parent_key = ?1, project_path = ?2, project_name = ?3
                 WHERE child.key = ?4 AND child.agent_id = ?5 AND child.key != ?1
                   AND EXISTS (
                     SELECT 1 FROM sessions parent
                     WHERE parent.key = ?1 AND parent.agent_id = child.agent_id
                   )",
            )?;
            // 只铺项目、父会话没换的不算关系变了(与整组重写时的口径一样,不惊动列表)
            for change in &changes {
                let written = match &change.parent {
                    Some((parent, path, name)) => {
                        set.execute(params![parent, path, name, change.child, agent.as_str()])?
                    }
                    None => clear.execute(params![change.child])?,
                };
                changed |= written > 0 && change.relinks;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// 把这些会话标成 agent 派出去的(sessions.spawned;`AgentAdapter::linked_children_are_spawned`
    /// 的家在关系同步时调)。已经标过的不动:一条都不用改时只在读连接上看一眼、不开写事务——
    /// watcher 每批 Grok 事件都会走到这里
    pub fn mark_spawned<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let pending = {
            let conn = self.read.lock().unwrap();
            let mut stmt =
                conn.prepare_cached("SELECT 1 FROM sessions WHERE key = ?1 AND spawned = 0")?;
            let mut pending = Vec::new();
            for key in keys {
                if stmt.exists(params![key])? {
                    pending.push(key);
                }
            }
            pending
        };
        if pending.is_empty() {
            return Ok(());
        }
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("UPDATE sessions SET spawned = 1 WHERE key = ?1")?;
            for key in pending {
                stmt.execute(params![key])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 出库、不记墓碑:扫描与 watcher 发现文件已经不在了。用户删除走
    /// `remove_trashed_sessions`,批量清理走 `complete_cleanup`。三条路都把这条会话的数字留下
    /// (`keep_numbers`):对话没了,token 是花掉了的
    pub fn remove_session(&self, key: &str) -> Result<()> {
        self.remove_sessions_recorded(
            &[key.to_string()],
            false,
            &[],
            now_ms(),
            &HashMap::new(),
            true,
        )
    }

    /// 出库、数字也不留:这个 key 不该再被数到——同一份文件换了归属(改了 location 的 agent、
    /// 更深的别家根接管),马上要以新的 key 重新入库
    pub fn forget_session(&self, key: &str) -> Result<()> {
        self.remove_sessions_recorded(
            &[key.to_string()],
            false,
            &[],
            now_ms(),
            &HashMap::new(),
            false,
        )
    }

    /// "转录没了、数字留着"的会话按路径对账算不算数(gone_sessions.counted):路径还在**它那一家、
    /// 那台 host** 某个启用的位置底下(`owned(agent_id, host, path)`)才算——位置被移除或停用、
    /// 远程机器删掉的不计入,加回来就恢复;同一个目录改挂到别家名下(Pi 的位置移除后当 Oh My Pi
    /// 加回来)不算回来,那些文件会以新的身份另行入库。每轮扫描枚举完跑一次;没有要改的只在读
    /// 连接上看一遍。返回库是否变了
    pub fn recount_gone(&self, owned: &dyn Fn(&str, &str, &str) -> bool) -> Result<bool> {
        // 读连接是界面在用的:锁里只取行,对账(逐条问归属)放到锁外
        let rows: Vec<(String, String, String, String, bool)> = {
            let conn = self.read.lock().unwrap();
            let mut stmt = conn.prepare_cached(
                "SELECT key, agent_id, host, file_path, counted FROM gone_sessions",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, i64>(4)? != 0,
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let flips: Vec<(String, bool)> = rows
            .into_iter()
            .filter_map(|(key, agent, host, path, counted)| {
                let now = owned(&agent, &host, &path);
                (now != counted).then_some((key, now))
            })
            .collect();
        if flips.is_empty() {
            return Ok(false);
        }
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut set =
                tx.prepare_cached("UPDATE gone_sessions SET counted = ?2 WHERE key = ?1")?;
            for (key, counted) in &flips {
                set.execute(params![key, *counted as i64])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// 一条会话在 usage 表里的行(测试与排查用):(格的起点, 模型, 快速模式, 提示长度档, 各类 token),
    /// 按主键序
    pub fn usage_rows(&self, key: &str) -> Result<Vec<UsageRow>> {
        read_usage(&self.read.lock().unwrap(), key)
    }

    /// "转录没了、数字留着"的会话:(key, 算不算数)。测试与排查用
    pub fn gone_sessions(&self) -> Result<Vec<(String, bool)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt =
            conn.prepare_cached("SELECT key, counted FROM gone_sessions ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 单条删除:文件已经进了废纸篓。`fingerprint` 给出被移走的会话文件在移动**之前**的
    /// 指纹(`put_back_fingerprint`;SQLite 型会话的虚拟路径、移动前就不在的文件给 None),
    /// 记进墓碑。用户从废纸篓放回原处后,扫描看到同一路径、同一指纹的文件就撤掉墓碑
    /// (`release_put_back`)——确认框说"放回原处就会重新出现"靠的是这个。批量清理不走
    /// 这里:它有自己的清理记录与 Check 校验(内容哈希)
    pub fn remove_trashed_sessions(
        &self,
        keys: &[String],
        prints: &HashMap<String, (i64, i64)>,
    ) -> Result<()> {
        self.remove_sessions_recorded(keys, true, &[], now_ms(), prints, true)
    }

    /// Keep the reviewed paths even if the watcher already removed a missing
    /// source row. File moves and watcher delivery cannot share a transaction.
    pub fn complete_cleanup(&self, sessions: &[SessionMeta], stamp: i64) -> Result<()> {
        let keys = sessions.iter().map(|s| s.key.clone()).collect::<Vec<_>>();
        self.remove_sessions_recorded(&keys, true, sessions, stamp, &HashMap::new(), true)
    }

    /// 这条路径压在墓碑下吗。扫描对每份候选文件都会问;读不出交 Err,扫描当它压着
    pub fn is_tombstoned(&self, file_path: &str) -> Result<bool> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT 1 FROM tombstones WHERE file_path = ?1")?;
        Ok(stmt.exists(params![file_path])?)
    }

    /// 墓碑表的全部行,按写入先后(rowid:一次删除里先写用户点的那条,随它一起删的子会话
    /// 在后)。Settings → Data 的"已隐藏的会话"拿它对照各家此刻还列得出的会话
    /// (`cleanup::hidden_sessions`)
    pub fn tombstones(&self) -> Result<Vec<Tombstone>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT file_path, COALESCE(key, ''), COALESCE(deleted_at, 0) FROM tombstones
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Tombstone {
                file_path: r.get(0)?,
                key: r.get(1)?,
                deleted_at: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 取消隐藏:撤掉压着这些会话的墓碑——按 key 也按路径,同一会话别的副本记下的那行一并撤,
    /// 否则扫描照样挡着它(`cleanup::unhide`)
    pub fn release_tombstones(&self, keys: &[String], file_paths: &[String]) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut by_key = tx.prepare_cached("DELETE FROM tombstones WHERE key = ?1")?;
            for key in keys {
                by_key.execute(params![key])?;
            }
            let mut by_path = tx.prepare_cached("DELETE FROM tombstones WHERE file_path = ?1")?;
            for path in file_paths {
                by_path.execute(params![path])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 放回识别:磁盘上这份文件的指纹(`put_back_fingerprint`)与删除前记下的一致——用户
    /// 把它从废纸篓放回原处了,撤掉墓碑(路径与 key 是同一行)。返回撤没撤。比较只在这条
    /// DELETE 的 WHERE 里:没记指纹的墓碑(批量清理、老墓碑、库存型会话)永远对不上,agent
    /// 在同一路径重新写出的文件也对不上,删除照旧生效
    pub fn release_put_back(&self, file_path: &str, print: (i64, i64)) -> Result<bool> {
        let conn = self.write.lock().unwrap();
        let released = conn.execute(
            "DELETE FROM tombstones WHERE file_path = ?1 AND file_size = ?2 AND file_mtime = ?3",
            params![file_path, print.0, print.1],
        )?;
        Ok(released > 0)
    }

    fn remove_sessions_recorded(
        &self,
        keys: &[String],
        tombstone: bool,
        recorded: &[SessionMeta],
        stamp: i64,
        prints: &HashMap<String, (i64, i64)>,
        keep_numbers: bool,
    ) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        for key in keys {
            if let Some(expected) = recorded.iter().find(|s| s.key == *key) {
                let sql=format!("SELECT {SESSION_COLS} FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key WHERE s.key = ?1");
                if let Some(current) = tx.query_row(&sql, params![key], row_to_meta).optional()? {
                    anyhow::ensure!(
                        current.file_path == expected.file_path
                            && current.updated_at == expected.updated_at
                            && current.created_at == expected.created_at
                            && current.favorite == expected.favorite
                            && current.pinned == expected.pinned,
                        "Session changed before index update: {}",
                        current.title
                    );
                }
            }
            let file_path: Option<String> = tx
                .query_row(
                    "SELECT file_path FROM sessions WHERE key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()?;
            let leaving = keep_numbers.then_some(Leaving {
                hidden: tombstone,
                at: stamp,
            });
            delete_session_row(&tx, key, leaving)?;
            if tombstone {
                if let Some(fp) = file_path.or_else(|| {
                    recorded
                        .iter()
                        .find(|s| s.key == *key)
                        .map(|s| s.file_path.clone())
                }) {
                    let (size, mtime) = prints.get(&fp).copied().unzip();
                    tx.execute(
                        "INSERT OR REPLACE INTO tombstones
                           (file_path, key, deleted_at, file_size, file_mtime)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![fp, key, stamp, size, mtime],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 索引里这条路径的变更戳 (file_mtime, file_size),没入库给 None。watcher 拿它与
    /// `file_ref` 现算的引用比:没入库 = 新出现的文件,对不上 = 引用变了(`ref_dependents`)
    pub fn file_stamp(&self, file_path: &str) -> Result<Option<(i64, i64)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt =
            conn.prepare_cached("SELECT file_mtime, file_size FROM sessions WHERE file_path = ?1")?;
        Ok(stmt
            .query_row(params![file_path], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// file_path 落在 `[from, to)` 里的会话 → 它们的变更戳 (file_mtime, file_size)。watcher 对账
    /// `sessions_in` 时一次取齐挂在一个文件名下的虚拟路径(区间由 `sqlite_ro::virtual_path_bounds` 给)
    pub fn file_stamps_in(&self, from: &str, to: &str) -> Result<HashMap<String, (i64, i64)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT file_path, file_mtime, file_size FROM sessions
             WHERE file_path >= ?1 AND file_path < ?2",
        )?;
        let rows = stmt.query_map(params![from, to], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 这家在本机、会话文件从 `before_ms` 之前起就没再动过的会话(按索引里记的修改时间)。
    /// `retention` 算 Claude Code 的清理期限用:只是先筛一遍,到期与否由它现 stat 文件定
    pub fn sessions_untouched_since(
        &self,
        agent: AgentId,
        before_ms: i64,
    ) -> Result<Vec<UntouchedSession>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT key, title, project_name, file_path, source FROM sessions
             WHERE agent_id = ?1 AND host = '' AND file_mtime < ?2",
        )?;
        let rows = stmt.query_map(params![agent.as_str(), before_ms], |r| {
            Ok(UntouchedSession {
                key: r.get(0)?,
                title: r.get(1)?,
                project_name: r.get(2)?,
                file_path: r.get(3)?,
                source: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 这个 key 眼下挂在哪条路径上;没入库给 None
    pub fn file_path_of(&self, key: &str) -> Result<Option<String>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT file_path FROM sessions WHERE key = ?1")?;
        Ok(stmt.query_row(params![key], |r| r.get(0)).optional()?)
    }

    /// 一条会话停在哪:主线上最后一句用户提问与最后一条助手回复,各折成一行(单元怎么读回
    /// 一句话在 `adapters::unit_prompt` / `unit_reply`,与写单元的 `units_from_messages` 放在
    /// 一处)。新会话开场的交接用(`tools::session_start_context`)。两个角色各查各的:一次
    /// 提问之后 agent 连跑几百步工具时,混在一起往回数会够不着那句提问,整场会话就被当成没
    /// 提问(2026-10-10 Codex review);往回几百步都只有工具调用的,不给最后一答
    pub fn last_exchange(&self, key: &str) -> Result<(Option<String>, Option<String>)> {
        let conn = self.read.lock().unwrap();
        Ok((
            last_unit_of(&conn, key, Role::User, 50, crate::adapters::unit_prompt)?,
            last_unit_of(&conn, key, Role::Assistant, 200, |text| {
                crate::adapters::unit_reply(text).map(str::to_string)
            })?,
        ))
    }

    /// 路径 → 现行 key(watcher 增量的易主清理用)
    pub fn key_for_path(&self, file_path: &str) -> Result<Option<String>> {
        let conn = self.read.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT key FROM sessions WHERE file_path = ?1",
                params![file_path],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// 按路径删行,返回被删会话的 key——watcher 用它触发幸存副本上位
    ///(同 key 的另一 location 副本接管,Codex review P2)
    pub fn remove_by_path(&self, file_path: &str) -> Result<Option<String>> {
        let key: Option<String> = {
            let conn = self.read.lock().unwrap();
            conn.query_row(
                "SELECT key FROM sessions WHERE file_path = ?1",
                params![file_path],
                |r| r.get(0),
            )
            .optional()?
        };
        if let Some(k) = &key {
            self.remove_session(k)?;
        }
        Ok(key)
    }

    pub fn set_user_data(
        &self,
        key: &str,
        favorite: Option<bool>,
        pinned: Option<bool>,
    ) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "INSERT INTO user_data(session_key, favorite, pinned, updated_at)
             VALUES (?1, COALESCE(?2, 0), COALESCE(?3, 0), ?4)
             ON CONFLICT(session_key) DO UPDATE SET
               favorite = COALESCE(?2, user_data.favorite),
               pinned   = COALESCE(?3, user_data.pinned),
               updated_at = excluded.updated_at",
            params![
                key,
                favorite.map(|v| v as i64),
                pinned.map(|v| v as i64),
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// 应用级 KV 偏好(Open In 目标记忆等 UI 状态)。value 语义由调用方定
    /// (多为 json),不存在回 None
    pub fn pref_get(&self, key: &str) -> Option<String> {
        let conn = self.write.lock().unwrap();
        conn.query_row(
            "SELECT value FROM prefs WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn pref_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO prefs(key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    /// Cleanup journals survive ordinary index rebuilds, like other user prefs.
    pub fn cleanup_journals(&self) -> Result<Vec<String>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT value FROM prefs WHERE key LIKE 'cleanup.batch.%' ORDER BY key DESC",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Fresh ownership metadata for inventory and each deletion check. Deliberately
    /// independent of the message index, which can contain millions of rows.
    pub fn cleanup_index(&self) -> Result<Vec<crate::cleanup::IndexedSession>> {
        let conn = self.read.lock().unwrap();
        let sql = format!("SELECT {SESSION_COLS}, s.parent_key FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_indexed)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Display-only counts, collected once per cleanup inventory, never per tree
    /// during review or execution. Sidechain prompts do not belong to the mainline.
    pub fn cleanup_prompt_counts(&self) -> Result<std::collections::HashMap<String, i64>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare("SELECT session_key, COUNT(*) FROM messages WHERE role = 'user' AND sidechain_id IS NULL GROUP BY session_key")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Check before moving restored files, then check again in the transaction.
    pub fn validate_cleanup_restore(&self, sessions: &[SessionMeta], stamp: i64) -> Result<()> {
        let conn = self.read.lock().unwrap();
        for s in sessions {
            let conflict: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM tombstones WHERE (key = ?1 OR file_path = ?2) AND deleted_at != ?3)", params![s.key, s.file_path, stamp], |r| r.get(0))?;
            anyhow::ensure!(!conflict, "A newer deletion protects {}", s.file_path);
        }
        Ok(())
    }

    /// Only undo the tombstones written by this cleanup, never later deletions.
    pub fn restore_cleanup(&self, sessions: &[SessionMeta], stamp: i64) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        for s in sessions {
            let conflict: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tombstones WHERE (key = ?1 OR file_path = ?2) AND deleted_at != ?3)", params![s.key, s.file_path, stamp], |r| r.get(0))?;
            anyhow::ensure!(!conflict, "A newer deletion protects {}", s.file_path);
            tx.execute(
                "DELETE FROM tombstones WHERE key = ?1 AND file_path = ?2 AND deleted_at = ?3",
                params![s.key, s.file_path, stamp],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---------- 自定义 location(Session locations 面板的 Add location) ----------

    /// 与收藏/置顶同层级的用户数据:索引重扫不动它,只有索引文件本体损坏
    /// 重建才丢(open_or_rebuild 的提示文案已列入)
    pub fn list_custom_roots(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt =
            conn.prepare_cached("SELECT agent, path FROM custom_roots ORDER BY added_at, path")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.flatten().collect())
    }

    pub fn add_custom_root(&self, agent: &str, path: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO custom_roots(agent, path, added_at) VALUES (?1, ?2, ?3)",
            params![agent, path, now_ms()],
        )?;
        Ok(())
    }

    /// location 配置一次取齐(自定义根 + 被移除预设/预设路径),解析成模型层类型;
    /// 未识别的 agent 名(库被降级版本写过)静默跳过。GUI 与 scan CLI 共用
    pub fn location_overrides(&self) -> LocationOverrides {
        let customs = self
            .list_custom_roots()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(a, p)| AgentId::from_str(&a).map(|a| (a, std::path::PathBuf::from(p))))
            .collect();
        let removed = self
            .list_removed_defaults()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|a| AgentId::from_str(&a))
            .collect();
        let removed_roots = self
            .list_removed_default_roots()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(a, p)| AgentId::from_str(&a).map(|a| (a, std::path::PathBuf::from(p))))
            .collect();
        (customs, removed, removed_roots)
    }

    /// 被用户暂时停用的数据根。与 removed_defaults 不同：停用只控制扫描，
    /// location 配置本身仍在，因此管理面板可以原位重新开启。
    pub fn disabled_locations(&self) -> Vec<(AgentId, std::path::PathBuf)> {
        self.list_disabled_locations()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(a, p)| AgentId::from_str(&a).map(|a| (a, std::path::PathBuf::from(p))))
            .collect()
    }

    pub fn list_disabled_locations(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT agent, path FROM disabled_locations ORDER BY disabled_at, agent, path",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.flatten().collect())
    }

    /// location 开关的唯一写入口。enabled=true 删除停用标记；false 幂等记入。
    pub fn set_location_enabled(&self, agent: &str, path: &str, enabled: bool) -> Result<()> {
        let conn = self.write.lock().unwrap();
        if enabled {
            conn.execute(
                "DELETE FROM disabled_locations WHERE agent = ?1 AND path = ?2",
                params![agent, path],
            )?;
        } else {
            conn.execute(
                "INSERT OR IGNORE INTO disabled_locations(agent, path, disabled_at)
                 VALUES (?1, ?2, ?3)",
                params![agent, path, now_ms()],
            )?;
        }
        Ok(())
    }

    /// 编辑 location 的全形态原子写入(2026-08-24 Codex review:分开自动提交
    /// 时第二步失败会把配置改成半生效)。旧单元:自定义 = 删记录,普通预设 =
    /// 压整家默认,多产品库预设 = 只压该 root;新单元一律记自定义——含换
    /// agent 的编辑,全在一个事务里
    pub fn replace_location(
        &self,
        old_agent: &str,
        old_custom_path: Option<&str>,
        old_default_root: Option<&str>,
        old_data_root: &str,
        new_agent: &str,
        new_path: &str,
    ) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        // 编辑被停用的 location 后，新路径按启用状态开始；旧路径留下停用记录
        // 会在用户日后重新添加同一路径时意外继承，因此随旧配置一并清理。
        let disabled: Vec<String> = {
            let mut stmt = tx.prepare_cached(
                "SELECT path FROM disabled_locations WHERE agent = ?1 ORDER BY path",
            )?;
            let rows = stmt.query_map(params![old_agent], |r| r.get(0))?;
            rows.flatten().collect()
        };
        // 自定义配置可能派生多个数据根，按落库父路径整组清；内置配置则按
        // 用户正在编辑的真实数据根清。old_default_root 只管 Remove/替换语义，
        // 不能兼任这里的状态键（多数 adapter 在该参数中是 None）。
        let disabled_unit = old_custom_path.unwrap_or(old_data_root);
        for path in disabled
            .iter()
            .filter(|path| crate::adapters::path_owns(disabled_unit, path))
        {
            tx.execute(
                "DELETE FROM disabled_locations WHERE agent = ?1 AND path = ?2",
                params![old_agent, path],
            )?;
        }
        match (old_custom_path, old_default_root) {
            (Some(p), _) => {
                tx.execute(
                    "DELETE FROM custom_roots WHERE agent = ?1 AND path = ?2",
                    params![old_agent, p],
                )?;
            }
            (None, Some(root)) => {
                tx.execute(
                    "INSERT OR IGNORE INTO removed_default_roots(agent, path, removed_at) VALUES (?1, ?2, ?3)",
                    params![old_agent, root, now_ms()],
                )?;
            }
            (None, None) => {
                tx.execute(
                    "INSERT OR IGNORE INTO removed_defaults(agent, removed_at) VALUES (?1, ?2)",
                    params![old_agent, now_ms()],
                )?;
            }
        }
        tx.execute(
            "INSERT OR IGNORE INTO custom_roots(agent, path, added_at) VALUES (?1, ?2, ?3)",
            params![new_agent, new_path, now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ---------- 远程 host(Settings → Remote hosts,SSH 会话聚合) ----------

    /// 与 location 配置同层级的用户数据:重扫不动,索引重建才丢。
    /// name 即 ssh 目标(`~/.ssh/config` 的 Host 别名或 user@host),
    /// 字符集校验在 add_remote_host 那道门
    pub fn list_remote_hosts(&self) -> Result<Vec<RemoteHost>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT name, enabled, last_sync_at, last_sync_error
             FROM remote_hosts ORDER BY added_at, name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(RemoteHost {
                name: r.get(0)?,
                enabled: r.get::<_, i64>(1)? != 0,
                last_sync_at: r.get(2)?,
                last_sync_error: r.get(3)?,
            })
        })?;
        Ok(rows.flatten().collect())
    }

    /// roster 组装(create_adapter_roster_for)与 UI 起同步共用——远程实例
    /// 集合与同步目标集合必须同源,别各自 filter 一遍。
    pub fn enabled_remote_host_names(&self) -> Vec<String> {
        self.list_remote_hosts()
            .unwrap_or_default()
            .into_iter()
            .filter(|h| h.enabled)
            .map(|h| h.name)
            .collect()
    }

    pub fn add_remote_host(&self, name: &str) -> Result<()> {
        // 校验在写库这道门(而非各入口自记):host 名进 session key 作中段、
        // 直接当 ssh/rsync 参数,任何未来入口(CLI/导入)都不得绕过
        if !crate::remote::valid_host_name(name) {
            return Err(anyhow::anyhow!("invalid host name: {name:?}"));
        }
        let conn = self.write.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO remote_hosts(name, enabled, added_at) VALUES (?1, 1, ?2)",
            params![name, now_ms()],
        )?;
        Ok(())
    }

    /// 移除 host 配置本身。缓存目录与已入库会话由调用方另行清理
    /// (Workbench 删缓存目录后补扫,run_scan 的删除检测出清库内行)
    pub fn remove_remote_host(&self, name: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute("DELETE FROM remote_hosts WHERE name = ?1", params![name])?;
        Ok(())
    }

    pub fn set_remote_host_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "UPDATE remote_hosts SET enabled = ?2 WHERE name = ?1",
            params![name, enabled as i64],
        )?;
        Ok(())
    }

    /// 已探测出的远端系统家族;None = 还没探测过(新加的 host 或老库)
    pub fn remote_host_os(&self, name: &str) -> Option<crate::remote::RemoteOs> {
        let conn = self.read.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT os FROM remote_hosts WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        raw.and_then(|s| crate::remote::RemoteOs::parse(&s))
    }

    /// 记下探测出的系统家族(第一次成功同步时写)
    pub fn set_remote_host_os(&self, name: &str, os: crate::remote::RemoteOs) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "UPDATE remote_hosts SET os = ?2 WHERE name = ?1",
            params![name, os.as_str()],
        )?;
        Ok(())
    }

    /// 同步收尾统一写状态:成功清 error,失败保留上次成功时间
    pub fn record_remote_sync(&self, name: &str, error: Option<&str>) -> Result<()> {
        let conn = self.write.lock().unwrap();
        match error {
            None => conn.execute(
                "UPDATE remote_hosts SET last_sync_at = ?2, last_sync_error = NULL WHERE name = ?1",
                params![name, now_ms()],
            )?,
            Some(e) => conn.execute(
                "UPDATE remote_hosts SET last_sync_error = ?2 WHERE name = ?1",
                params![name, e],
            )?,
        };
        Ok(())
    }

    /// 每个远程 host 的库内会话数(Remote hosts 面板;不滤 archived,
    /// 与 locations 面板的 counts_by_path_prefix 同口径)
    pub fn host_counts(&self) -> Result<HashMap<String, i64>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn
            .prepare_cached("SELECT host, COUNT(*) FROM sessions WHERE host != '' GROUP BY host")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.flatten().collect())
    }

    /// 索引库文件所在目录(远程缓存 `remotes/<host>` 挂在它下面)。
    /// 打开哪个库就用哪个库旁边的缓存——GUI 与 scan CLI 的 --tmp 隔离库
    /// 由此天然分开,互不读写对方的缓存树
    pub fn db_dir(&self) -> Option<std::path::PathBuf> {
        self.path.parent().map(|p| p.to_path_buf())
    }

    /// 恢复初始:清空全部 location 偏离（自定义、被移除预设与停用状态）。
    pub fn clear_location_overrides(&self) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM custom_roots;
             DELETE FROM removed_defaults;
             DELETE FROM removed_default_roots;
             DELETE FROM disabled_locations;",
        )?;
        Ok(())
    }

    /// 预设 location 的移除是"压制该家默认实例"而非删路径——默认根随
    /// env(CODEX_HOME 等)在构造时活解析,不能物化落库,故只记偏离
    pub fn list_removed_defaults(&self) -> Result<Vec<String>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT agent FROM removed_defaults ORDER BY agent")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.flatten().collect())
    }

    pub fn add_removed_default(&self, agent: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO removed_defaults(agent, removed_at) VALUES (?1, ?2)",
            params![agent, now_ms()],
        )?;
        Ok(())
    }

    /// 多默认根 adapter 可只压制其中一条；路径保留为构造时解析出的绝对值，
    /// 不会因为移除 next 库而连带关掉同一 agent 的 stable 库。
    pub fn list_removed_default_roots(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT agent, path FROM removed_default_roots ORDER BY removed_at, path",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.flatten().collect())
    }

    pub fn add_removed_default_root(&self, agent: &str, path: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO removed_default_roots(agent, path, removed_at) VALUES (?1, ?2, ?3)",
            params![agent, path, now_ms()],
        )?;
        Ok(())
    }

    pub fn remove_custom_root(&self, agent: &str, path: &str) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM custom_roots WHERE agent = ?1 AND path = ?2",
            params![agent, path],
        )?;
        // 同一配置可能派生多个真实根（如 Codex sessions + archived）；真正
        // Remove 时一并清掉这些根的停用标记，今后重新添加应默认启用。
        let disabled: Vec<String> = {
            let mut stmt = tx.prepare_cached(
                "SELECT path FROM disabled_locations WHERE agent = ?1 ORDER BY path",
            )?;
            let rows = stmt.query_map(params![agent], |r| r.get(0))?;
            rows.flatten().collect()
        };
        for disabled_path in disabled
            .iter()
            .filter(|disabled_path| crate::adapters::path_owns(path, disabled_path))
        {
            tx.execute(
                "DELETE FROM disabled_locations WHERE agent = ?1 AND path = ?2",
                params![agent, disabled_path],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn rebuild_all(&self) -> Result<()> {
        let conn = self.write.lock().unwrap();
        // 两字组表清空后,之后写进来的行都带着两字组,没补完的回填也就不用补了
        conn.execute_batch(
            "DELETE FROM messages; DELETE FROM messages_fts; DELETE FROM titles_fts;
             INSERT INTO messages_cjk(messages_cjk) VALUES ('delete-all');
             DELETE FROM schema_meta WHERE key = 'cjk_backfill';
             DELETE FROM memories; DELETE FROM memories_fts; DELETE FROM wake_lookups;
             DELETE FROM usage WHERE session_key NOT IN (SELECT key FROM gone_sessions);
             DELETE FROM sessions;",
        )?;
        Ok(())
    }

    // ---------- 读路径(UI 查询) ----------

    pub fn known_files(&self) -> Result<HashMap<String, (i64, i64, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt =
            conn.prepare_cached("SELECT file_path, file_mtime, file_size, key FROM sessions")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (path, v) = row?;
            map.insert(path, v);
        }
        Ok(map)
    }

    /// 逻辑会话级墓碑:同 key 的任何副本(别的 location 里的拷贝)都不得
    /// 让已删会话复活(2026-08-24 Codex review P1,不变量 3 的多副本延伸)
    pub fn is_key_tombstoned(&self, key: &str) -> bool {
        let conn = self.read.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM tombstones WHERE key = ?1",
            params![key],
            |_| Ok(()),
        )
        .optional()
        .map(|o| o.is_some())
        .unwrap_or(false)
    }

    /// 被外壳产品认领的全部会话 key(见 claimed_sessions 表)。scanner 在枚举时一次
    /// 取齐,跳过这些文件的解析;写入闸门另在事务里逐条查
    pub fn claimed_keys(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT key FROM claimed_sessions")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 单条查询版,watcher 的增量路由用(与 is_key_tombstoned 同位置)
    pub fn is_key_claimed(&self, key: &str) -> bool {
        is_claimed(&self.read.lock().unwrap(), key).unwrap_or(false)
    }

    /// 库里持有认领的 agent。roster 里已经没有的认领方(location 全删、停用)要整组
    /// 撤销,否则它藏起来的替身就一直藏着
    pub fn claimants(&self) -> Result<Vec<AgentId>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn
            .prepare_cached("SELECT DISTINCT claimant FROM claimed_sessions WHERE original = ''")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let names: Vec<String> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(names.iter().filter_map(|n| AgentId::from_str(n)).collect())
    }

    /// 用某个认领方的全量快照原子替换它的认领,并在同一事务里删掉已经入库的替身
    /// (认领之前扫进来的那些——清法与 remove_sessions 相同,不留墓碑:认领撤销后
    /// 替身要能回来)。返回库是否变了
    pub fn replace_claims(&self, claimant: AgentId, keys: &[String]) -> Result<bool> {
        let wanted: std::collections::BTreeSet<&str> = keys.iter().map(String::as_str).collect();
        let unchanged = |conn: &Connection| -> Result<bool> {
            let mut stmt = conn.prepare_cached(
                "SELECT key FROM claimed_sessions WHERE claimant = ?1 AND original = '' ORDER BY key",
            )?;
            let held: Vec<String> = stmt
                .query_map(params![claimant.as_str()], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(held.iter().map(String::as_str).eq(wanted.iter().copied()))
        };
        // 认领方每存一次盘、每轮扫描都会走到这里,而认领集合几乎从不变:在读连接上比一眼
        // 就回,不碰写锁。集合没变时库里也不会冒出替身——写入闸门一直挡着
        if unchanged(&self.read.lock().unwrap())? {
            return Ok(false);
        }
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        // 并发的另一轮可能刚写完同一份
        if unchanged(&tx)? {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM claimed_sessions WHERE claimant = ?1 AND original = ''",
            params![claimant.as_str()],
        )?;
        for key in &wanted {
            claim_key(&tx, key, claimant.as_str(), "")?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn list_sessions(&self, f: &SessionFilter) -> Result<(Vec<SessionMeta>, i64)> {
        let mut wheres: Vec<String> = Vec::new();
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        // 根会话的"活动时间"是连子会话一起聚合的(排序、返回值都如此),since
        // 过滤必须用同一口径——只看父行会把"父旧子新"的整棵树滤掉
        let updated_col = match (f.roots_only, f.include_archived) {
            (true, false) => TREE_UPDATED_ACTIVE,
            (true, true) => TREE_UPDATED_ALL,
            _ => "s.updated_at",
        };
        push_session_filters(f, updated_col, &mut wheres, &mut args);
        if f.roots_only {
            wheres.push(if f.include_archived {
                ROOT_IGNORING_ARCHIVED.into()
            } else {
                ROOT_WHEN_HIDING_ARCHIVED.into()
            });
        }
        let where_sql = if wheres.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wheres.join(" AND "))
        };
        let order_col = match (f.roots_only, f.sort, f.include_archived) {
            (true, SortKey::Updated, false) => TREE_UPDATED_ACTIVE,
            (true, SortKey::Updated, true) => TREE_UPDATED_ALL,
            (true, SortKey::Messages, false) => TREE_MESSAGES_ACTIVE,
            (true, SortKey::Messages, true) => TREE_MESSAGES_ALL,
            (_, SortKey::Updated, _) => "s.updated_at",
            (_, SortKey::Created, _) => "s.created_at",
            (_, SortKey::Messages, _) => "s.message_count",
        };
        let order_dir = if f.ascending { "ASC" } else { "DESC" };
        let pin_order = pin_order(f);

        let conn = self.read.lock().unwrap();
        let total: i64 = conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key {where_sql}"
            ),
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            |r| r.get(0),
        )?;

        let selected_cols = if f.roots_only {
            if f.include_archived {
                ROOT_SESSION_COLS_ALL
            } else {
                ROOT_SESSION_COLS_ACTIVE
            }
        } else {
            SESSION_COLS
        };
        let sql = format!(
            "SELECT {selected_cols} FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key
             {where_sql}
             ORDER BY {pin_order}{order_col} {order_dir}, s.key ASC LIMIT ? OFFSET ?"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let limit = if f.limit > 0 { f.limit } else { 500 };
        args.push(Box::new(limit));
        args.push(Box::new(f.offset));
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            row_to_meta,
        )?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok((out, total))
    }

    /// 当前筛选下各会话可见的直接子会话数,一次 GROUP BY parent_key:关系入库时已压平(树最多
    /// 两层),分支下面的子代理算在分支名下
    pub fn child_counts(&self, f: &SessionFilter) -> Result<HashMap<String, i64>> {
        let (where_sql, args) = child_filter_sql(f, None);
        let conn = self.read.lock().unwrap();
        let sql = format!(
            "SELECT s.parent_key, COUNT(*)
             FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key
             {where_sql} GROUP BY s.parent_key"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|arg| arg.as_ref())),
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let mut counts = HashMap::new();
        for row in rows {
            let (key, count) = row?;
            if !key.is_empty() {
                counts.insert(key, count);
            }
        }
        Ok(counts)
    }

    pub fn list_children(&self, parent_key: &str, f: &SessionFilter) -> Result<Vec<SessionMeta>> {
        let (where_sql, args) = child_filter_sql(f, Some(parent_key));
        let order_col = match f.sort {
            SortKey::Updated => "s.updated_at",
            SortKey::Created => "s.created_at",
            SortKey::Messages => "s.message_count",
        };
        let order_dir = if f.ascending { "ASC" } else { "DESC" };
        let pin_order = pin_order(f);
        let conn = self.read.lock().unwrap();
        let sql = format!(
            "SELECT {SESSION_COLS}
             FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key
             {where_sql}
             ORDER BY {pin_order}{order_col} {order_dir}, s.key ASC"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|arg| arg.as_ref())),
            row_to_meta,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn parent_key_of(&self, key: &str) -> Result<Option<String>> {
        let conn = self.read.lock().unwrap();
        let value: Option<String> = conn
            .prepare_cached("SELECT NULLIF(parent_key, '') FROM sessions WHERE key = ?1")?
            .query_row(params![key], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(value)
    }

    /// 删除确认使用：不受当前列表筛选和 archived 状态影响，递归取完整子树。
    /// 一条会话下面的全部子孙,各带它的直接父会话(删除时按它判哪些挂在留下的分支下面)
    pub fn all_descendants(&self, key: &str) -> Result<Vec<crate::cleanup::IndexedSession>> {
        let conn = self.read.lock().unwrap();
        let sql = format!(
            "WITH RECURSIVE descendants(key) AS (
               SELECT key FROM sessions WHERE parent_key = ?1
               UNION
               SELECT child.key FROM sessions child
               JOIN descendants parent ON child.parent_key = parent.key
             )
             SELECT {SESSION_COLS}, s.parent_key
             FROM sessions s
             JOIN descendants d ON d.key = s.key
             LEFT JOIN user_data u ON u.session_key = s.key
             ORDER BY s.created_at, s.key"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![key], row_to_indexed)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 这些 key 里库里有的(详情页只给索引里真有的子会话画跳转按钮)
    pub fn indexed_keys<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> Result<std::collections::HashSet<String>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT 1 FROM sessions WHERE key = ?1")?;
        let mut found = std::collections::HashSet::new();
        for key in keys {
            if stmt.exists(params![key])? {
                found.insert(key.to_string());
            }
        }
        Ok(found)
    }

    pub fn get_session(&self, key: &str) -> Result<Option<SessionMeta>> {
        let conn = self.read.lock().unwrap();
        let sql = format!(
            "SELECT {SESSION_COLS} FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key WHERE s.key = ?1"
        );
        Ok(conn.query_row(&sql, params![key], row_to_meta).optional()?)
    }

    /// 按原生 id 反查(wake-mcp 的 key 兜底:对方常只拿到 resume 用的那个 id)。
    /// 同 UUID 在多台 host 各续跑过会多于一行,由调用方裁决
    pub fn find_by_native_id(&self, native_id: &str) -> Result<Vec<SessionMeta>> {
        let conn = self.read.lock().unwrap();
        let sql = format!(
            "SELECT {SESSION_COLS} FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key
             WHERE s.native_id = ?1 ORDER BY s.key"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![native_id], row_to_meta)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 项目清单(根会话按 project_path 聚合)。GUI 侧栏与 wake_list_projects 传
    /// false 只算未归档;wake-mcp 解析 `project` 参数时传 true——搜索本身覆盖
    /// 归档会话,只剩归档会话的项目不能在解析这一步就被挡掉
    pub fn list_projects(&self, include_archived: bool) -> Result<Vec<ProjectInfo>> {
        let (root_updated, root_cond, archived) = if include_archived {
            (TREE_UPDATED_ALL, ROOT_IGNORING_ARCHIVED, "")
        } else {
            (
                TREE_UPDATED_ACTIVE,
                ROOT_WHEN_HIDING_ARCHIVED,
                "s.archived = 0 AND ",
            )
        };
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT s.project_path, s.project_name, COUNT(*), MAX({root_updated}) AS activity
             FROM sessions s
             WHERE {archived}{root_cond}
             GROUP BY s.project_path ORDER BY activity DESC"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok(ProjectInfo {
                path: r.get(0)?,
                name: r.get(1)?,
                session_count: r.get(2)?,
                last_active: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn starred_count(&self) -> Result<i64> {
        let conn = self.read.lock().unwrap();
        Ok(conn.query_row(
            // archived 过滤与 agent_counts/list_projects 同口径,徽标数 = 点开后可见数
            "SELECT COUNT(*) FROM user_data u JOIN sessions s ON s.key = u.session_key WHERE u.favorite = 1 AND s.archived = 0",
            [],
            |r| r.get(0),
        )?)
    }

    // ---------- 记忆(agent 写的 Markdown,只读镜像) ----------

    /// 一组 (agent, host) 的记忆整体对齐到 `docs`:多出的删、变了的换(按 updated_at、
    /// size 与归属锚点 / 项目判,正文不比)、没变的不动;返回有没有改动。同 key
    /// 重复后者胜。这是 memories / memories_fts 的**唯一写点**(rebuild_all 只清空)
    pub fn replace_memories(
        &self,
        agent: AgentId,
        host: &str,
        docs: &[MemoryDoc],
        frozen: &[String],
    ) -> Result<bool> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        // key → (id, 指纹);指纹 = (updated_at, size, session_key, project_path, source, title):
        // 锚点换了(目录里来了更新的会话)同样要重写,否则项目归属定格在首次入库那一刻;
        // 来源换了(同一文件从自定义变成默认)也重写;标题也在指纹里——标题是从文件派生
        // 的,派生规则换了(2026-09-21 改成文件名带扩展名)文件没变也要跟上,正文不比
        type Stamp = (i64, i64, String, String, String, String);
        let existing: HashMap<String, (i64, Stamp)> = {
            let mut stmt = tx.prepare_cached(
                "SELECT key, id, updated_at, size_bytes, session_key, project_path, source, title
                 FROM memories WHERE agent_id = ?1 AND host = ?2",
            )?;
            let rows = stmt.query_map(params![agent.as_str(), host], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (
                        r.get::<_, i64>(1)?,
                        (
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ),
                    ),
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let unchanged = |s: &Stamp, d: &MemoryDoc| {
            s.0 == d.updated_at
                && s.1 == d.size_bytes
                && s.2 == d.session_key
                && s.3 == d.project_path
                && s.4 == d.source
                && s.5 == d.title
        };
        // 同 key 重复**前者胜**:docs 按来源计划的顺序读入(默认来源 → 项目模式 → 自定义,
        // 默认实例 → 自定义实例),先到的是默认那份——自定义目录盖住默认文件(加 ~/.claude
        // 当自定义目录,里面的 CLAUDE.md 已是默认来源)时计数与开关才落在默认行上,而不是
        // 默认行显示 0 份、关掉也不生效(2026-09-22 review)。先按 key 收成一份再写,不然
        // 写了第一份、第二份与库里相同被跳过,胜负就看谁先到库里
        let mut latest: std::collections::BTreeMap<&str, &MemoryDoc> =
            std::collections::BTreeMap::new();
        for d in docs {
            latest.entry(d.key.as_str()).or_insert(d);
        }
        let mut changed = false;
        for d in latest.values() {
            if existing.get(&d.key).is_some_and(|(_, s)| unchanged(s, d)) {
                continue;
            }
            upsert_memory(&tx, d)?;
            changed = true;
        }
        // `frozen` 是这一轮读失败的实例的来源 id:那些来源的行不删(它们没出现在 docs
        // 里只是因为读不出,不是文件没了)
        let mut stmt_fts = tx.prepare_cached("DELETE FROM memories_fts WHERE rowid = ?1")?;
        let mut stmt_row = tx.prepare_cached("DELETE FROM memories WHERE key = ?1")?;
        for (key, (id, stamp)) in existing.iter() {
            if latest.contains_key(key.as_str()) || frozen.contains(&stamp.4) {
                continue;
            }
            stmt_fts.execute(params![id])?;
            stmt_row.execute(params![key])?;
            changed = true;
        }
        drop(stmt_fts);
        drop(stmt_row);
        tx.commit()?;
        Ok(changed)
    }

    /// Settings → Memory locations 的计数:每个 (agent, 来源 id) 有多少份
    pub fn memory_source_counts(&self) -> Result<HashMap<(String, String), i64>> {
        let conn = self.read.lock().unwrap();
        let mut stmt =
            conn.prepare_cached("SELECT agent_id, source, COUNT(*) FROM memories GROUP BY 1, 2")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                r.get::<_, i64>(2)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 已索引的本地项目根(host 为空、路径非空),给记忆的项目模式(`<project>/CLAUDE.md`
    /// 一类)展开;远程会话的项目是别的机器上的路径,不在其中
    pub fn local_project_roots(&self) -> Result<Vec<PathBuf>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT project_path FROM sessions
             WHERE host = '' AND project_path != '' ORDER BY project_path",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(PathBuf::from)
            .collect())
    }

    // ---------- 记忆来源配置(Settings → Memory locations) ----------

    /// 与 Session locations 同一层级的用户数据:自定义来源(目录或文件)与被停用的
    /// 默认来源(按 `MemorySource::id`),重扫不动它。对外只有 `memory_source_overrides`
    /// 一次取齐
    fn list_memory_sources_custom(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT agent, path FROM memory_sources_custom ORDER BY added_at, path",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn add_memory_source(&self, agent: &str, path: &str) -> Result<()> {
        let conn = self.write.lock().unwrap();
        insert_memory_source(&conn, agent, path)
    }

    /// 删自定义来源,连同它的停用记录(日后重新添加同一路径要按启用开始)
    pub fn remove_memory_source(&self, agent: &str, path: &str) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        delete_memory_source(&tx, agent, path)?;
        tx.commit()?;
        Ok(())
    }

    /// 编辑自定义来源:删旧记新,一个事务(半程失败不得半生效)
    pub fn replace_memory_source(
        &self,
        old_agent: &str,
        old_path: &str,
        new_agent: &str,
        new_path: &str,
    ) -> Result<()> {
        let mut conn = self.write.lock().unwrap();
        let tx = conn.transaction()?;
        delete_memory_source(&tx, old_agent, old_path)?;
        insert_memory_source(&tx, new_agent, new_path)?;
        tx.commit()?;
        Ok(())
    }

    fn list_memory_sources_disabled(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT agent, source FROM memory_sources_disabled ORDER BY disabled_at, source",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 来源开关的唯一写入口。enabled=true 删停用标记;false 幂等记入
    pub fn set_memory_source_enabled(
        &self,
        agent: &str,
        source: &str,
        enabled: bool,
    ) -> Result<()> {
        let conn = self.write.lock().unwrap();
        if enabled {
            conn.execute(
                "DELETE FROM memory_sources_disabled WHERE agent = ?1 AND source = ?2",
                params![agent, source],
            )?;
        } else {
            conn.execute(
                "INSERT OR IGNORE INTO memory_sources_disabled(agent, source, disabled_at)
                 VALUES (?1, ?2, ?3)",
                params![agent, source, now_ms()],
            )?;
        }
        Ok(())
    }

    /// Restore defaults:清空自定义来源与停用记录
    pub fn clear_memory_source_overrides(&self) -> Result<()> {
        let conn = self.write.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM memory_sources_custom;
             DELETE FROM memory_sources_disabled;",
        )?;
        Ok(())
    }

    /// 记忆来源配置一次取齐,解析成模型层类型;未识别的 agent 名静默跳过。停用表给
    /// 集合——调用方都是按 (agent, 来源 id) 查它。scanner 与 Settings 共用。读失败原样
    /// 报 Err:scanner 拿它做"按缺席删",折成"什么都没配置"会删光项目指令文件、把停用的
    /// 来源重新索引进来(2026-09-22 review);Settings 只是显示,自己 unwrap_or_default
    pub fn memory_source_overrides(
        &self,
    ) -> Result<(
        Vec<(AgentId, PathBuf)>,
        std::collections::HashSet<(AgentId, String)>,
    )> {
        let customs = self
            .list_memory_sources_custom()?
            .into_iter()
            .filter_map(|(a, p)| AgentId::from_str(&a).map(|a| (a, PathBuf::from(p))))
            .collect();
        let disabled = self
            .list_memory_sources_disabled()?
            .into_iter()
            .filter_map(|(a, s)| AgentId::from_str(&a).map(|a| (a, s)))
            .collect();
        Ok((customs, disabled))
    }

    /// 库里现有记忆的 (agent, host) 分组——scanner 拿它对照当前 roster,不再配置的来源
    /// (删掉的远程 host、停用的 agent)整组清掉
    pub fn memory_groups(&self) -> Result<Vec<(AgentId, String)>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT DISTINCT agent_id, host FROM memories")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (agent, host) = r?;
            if let Some(agent) = AgentId::from_str(&agent) {
                out.push((agent, host));
            }
        }
        Ok(out)
    }

    /// Memory 页侧栏的计数:agent 按 AgentId 声明序(与会话侧栏同序,计数平局不抖),
    /// 项目按最近更新降序、没归属的一项(path 为空)垫底。项目按读时解析的归属算,
    /// 与 list_memories 同一口径:**项目行只数项目记忆**(GUI 的项目行喂
    /// `UserMemories::Excluded`),用户级另给 `user`——曾把用户级加进每个项目行
    /// (2026-09-21 review),用户 2026-09-22 定用户记忆不进项目、自成一行;两种口径
    /// 下都是点开看到多少行、徽章就是多少
    pub fn memory_counts(&self) -> Result<MemoryCounts> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT m.agent_id, {MEMORY_PROJECT},
                    COALESCE(NULLIF(m.project_name, ''), s.project_name, ''),
                    m.scope, COUNT(*), MAX(m.updated_at)
             FROM memories m {MEMORY_SESSION_JOIN}
             GROUP BY 1, 2, 3, 4"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut counts = MemoryCounts::default();
        let mut agents: HashMap<AgentId, i64> = HashMap::new();
        let mut projects: HashMap<String, MemoryProject> = HashMap::new();
        let mut user_level = 0i64;
        for r in rows {
            let (agent, path, name, scope, n, last) = r?;
            let Some(agent) = AgentId::from_str(&agent) else {
                continue;
            };
            counts.total += n;
            *agents.entry(agent).or_default() += n;
            if scope == MemoryScope::User.as_str() {
                user_level += n;
                continue;
            }
            let p = projects
                .entry(path.clone())
                .or_insert_with(|| MemoryProject {
                    path,
                    name,
                    count: 0,
                    updated_at: 0,
                });
            p.count += n;
            p.updated_at = p.updated_at.max(last);
        }
        counts.user = user_level;
        counts.agents = agents.into_iter().collect();
        counts.agents.sort_by_key(|(agent, _)| *agent);
        counts.projects = projects.into_values().collect();
        counts.projects.sort_by(|a, b| {
            a.path
                .is_empty()
                .cmp(&b.path.is_empty())
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(counts)
    }

    /// 记忆列表:项目级按项目路径成组、组内新到旧,没归属的一组排在项目之后,
    /// 用户级(对每个项目都成立)最后;项目筛选下用户级照列(`f.user` 默认 Alongside,
    /// GUI 的项目行 Excluded、User memory 行 Only)。**`limit` 只封项目级**:
    /// 用户级排在最后,一刀切的 LIMIT 砍掉的正是筛选特意放进来的那几份(2026-09-21
    /// review),所以项目级带 LIMIT 查、用户级不限量另查再接上。**行里 body 是空串**
    /// (`MEMORY_LIST_COLS`),要正文走 `get_memory`
    pub fn list_memories(&self, f: &MemoryFilter) -> Result<Vec<MemoryDoc>> {
        let (filter_sql, args) = memory_filter(f);
        let user = MemoryScope::User.as_str();
        let conn = self.read.lock().unwrap();
        let order = format!(
            "ORDER BY m.scope = '{user}', {MEMORY_PROJECT} = '', {MEMORY_PROJECT},
                      m.updated_at DESC, m.key"
        );
        if f.limit <= 0 {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {MEMORY_LIST_COLS} FROM memories m {MEMORY_SESSION_JOIN}
                 WHERE 1 = 1{filter_sql} {order}"
            ))?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
                row_to_memory,
            )?;
            return Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        let mut out = {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {MEMORY_LIST_COLS} FROM memories m {MEMORY_SESSION_JOIN}
                 WHERE m.scope != '{user}'{filter_sql} {order} LIMIT ?"
            ))?;
            let limit: Box<dyn rusqlite::ToSql> = Box::new(f.limit);
            let rows = stmt.query_map(
                rusqlite::params_from_iter(
                    args.iter()
                        .chain(std::iter::once(&limit))
                        .map(|b| b.as_ref()),
                ),
                row_to_memory,
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {MEMORY_LIST_COLS} FROM memories m {MEMORY_SESSION_JOIN}
             WHERE m.scope = '{user}'{filter_sql} {order}"
        ))?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            row_to_memory,
        )?;
        out.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        Ok(out)
    }

    pub fn get_memory(&self, key: &str) -> Result<Option<MemoryDoc>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {MEMORY_COLS} FROM memories m {MEMORY_SESSION_JOIN} WHERE m.key = ?1"
        ))?;
        Ok(stmt.query_row(params![key], row_to_memory).optional()?)
    }

    /// 记忆全文搜索(标题 + 正文),与会话搜索同一套分词(`Terms`,记忆没有两字组表);命中按
    /// bm25 排、snippet 取自正文。筛选同 list_memories;命中行与列表行一样不带正文(片段已经
    /// 取好,要正文按 key 另取)
    pub fn search_memories(&self, q: &str, f: &MemoryFilter) -> Result<Vec<MemoryHit>> {
        let segs = fts_terms(q);
        if segs.is_empty() {
            return Ok(Vec::new());
        }
        let limit = if f.limit > 0 { f.limit } else { 20 };
        let (filter_sql, filter_args) = memory_filter(f);
        // 三字以上的词走 memories_fts、按 bm25 排,其余的词在候选里 LIKE;只有短词才整条按时间扫
        // (记忆没有两字组表,几百份,扫得起)。片段取自正文、在 make_snippet 里开窗(FTS5 的
        // snippet() 在 trigram 下只露十几个字);只在标题里命中的,正文里找不到词,给正文开头
        let terms = Terms::split(&segs, false);
        let (like_sql, like_args) = like_filter(&["m.title", "m.body"], &terms.short);
        let mut all_args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let sql = if terms.unindexed() {
            format!(
                "SELECT {MEMORY_COLS} FROM memories m {MEMORY_SESSION_JOIN}
                 WHERE 1 = 1{like_sql}{filter_sql}
                 ORDER BY m.updated_at DESC LIMIT ?"
            )
        } else {
            all_args.push(Box::new(fts_match_expr(&terms.trigram)));
            format!(
                "SELECT {MEMORY_COLS}
                 FROM memories_fts JOIN memories m ON m.id = memories_fts.rowid
                 {MEMORY_SESSION_JOIN}
                 WHERE memories_fts MATCH ?{like_sql}{filter_sql}
                 ORDER BY bm25(memories_fts) LIMIT ?"
            )
        };
        all_args.extend(like_args);
        all_args.extend(filter_args);
        all_args.push(Box::new(limit));
        let conn = self.read.lock().unwrap();
        let docs: Vec<MemoryDoc> = conn
            .prepare_cached(&sql)?
            .query_map(
                rusqlite::params_from_iter(all_args.iter().map(|b| b.as_ref())),
                row_to_memory,
            )?
            .collect::<rusqlite::Result<_>>()?;
        // 片段在放开读锁之后取:几十万字的 CLAUDE.md 开窗也要时间,UI 线程的查询别排在它后面
        drop(conn);
        Ok(docs
            .into_iter()
            .map(|mut doc| {
                let snippet = make_snippet(&std::mem::take(&mut doc.body), &segs);
                MemoryHit { doc, snippet }
            })
            .collect())
    }

    pub fn agent_counts(&self) -> Result<HashMap<String, i64>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT s.agent_id, COUNT(*) FROM sessions s
             WHERE s.archived = 0 AND (s.parent_key = '' OR NOT EXISTS (
               SELECT 1 FROM sessions p WHERE p.key = s.parent_key AND p.archived = 0
             ))
             GROUP BY s.agent_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut map = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            map.insert(k, v);
        }
        Ok(map)
    }

    /// 各数据源目录下的会话数(Session locations 面板用):一次扫表按
    /// **(agent, 数据根)** 归属,免去每个目录一次往返。**不过滤 archived**
    /// ——归档目录本就该显示自己的量,那正是 agent_counts(WHERE archived = 0)
    /// 看不见的那部分。
    /// 必须连 agent 一起比,且边界走 adapters::path_owns:CODEX_HOME / XDG_DATA_HOME
    /// 允许把一家的数据根搬进另一家的树下,只认裸路径前缀会把整批会话静默
    /// 记到别家行上
    pub fn counts_by_path_prefix(&self, sources: &[(String, String)]) -> Result<Vec<i64>> {
        let conn = self.read.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT agent_id, file_path FROM sessions")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut counts = vec![0i64; sources.len()];
        for row in rows {
            let (agent, path) = row?;
            if let Some(i) = sources
                .iter()
                .position(|(a, root)| *a == agent && crate::adapters::path_owns(root, &path))
            {
                counts[i] += 1;
            }
        }
        Ok(counts)
    }

    /// 统计用的临时连接,不与 UI 的 read 连接抢锁:WAL 多读并发,几十毫秒的统计扫描不该让
    /// 导航点击的列表查询排队(2026-08-27 Codex review)。连接是这次调用私有的,只读连接也能
    /// 建 temp 表
    fn stats_conn(&self) -> Result<Connection> {
        Ok(if self.read_only {
            open_conn_ro(&self.path)?
        } else {
            open_conn(&self.path)?
        })
    }

    /// 年度总结(`wrapped::year_review`)要的原始行,时间窗 `[from_ms, to_ms)`:
    /// 主线用户提问(口径同 Insights)、窗内新开的会话、窗内花掉的 token(按每次调用的时间,同
    /// Insights)、索引里全部 Claude Code 会话的原生 id(补输入历史时去重)。转录没了、数字还留着
    /// 的会话照算(gone_sessions),**归档的也算**——数的是这一年真用过的,与 Insights 同一批会话。
    /// 多台 host 上同一会话的镜像只算一份(`create_stat_sessions`)。
    /// 扫整张 messages 表,调用方走后台。几条查询在同一个读事务里,看到的是同一版索引:CLI 可能
    /// 正赶上 app 在写库,一个 Claude Code 会话若在查提问之后、查 id 之前被删,已经数过的提问会被
    /// 输入历史再补一遍
    pub fn year_activity(&self, from_ms: i64, to_ms: i64) -> Result<YearActivity> {
        let conn = self.stats_conn()?;
        let snapshot = conn.unchecked_transaction()?;
        // 用量明细与留下来的数字是 2026-12-25 加的表:`wake-cli wrapped` 只读打开的可能是还没被新版
        // GUI 迁移过的老库,没有就退回原先的算法(token 按会话合计、算在开会话的那一年)
        let detailed = table_exists(&conn, "usage")? && table_exists(&conn, "gone_sessions")?;
        create_stat_sessions(&conn, detailed)?;
        let mut prompts = conn
            .prepare(&format!(
                "SELECT s.agent_id, m.ts
                 FROM messages m JOIN stat_sessions s ON s.key = m.session_key
                 WHERE {OWN_PROMPT} AND s.live = 1 AND {OWN_SESSION}
                   AND m.ts >= ?1 AND m.ts < ?2"
            ))?
            .query_map([from_ms, to_ms], |r| {
                Ok(YearPrompt {
                    agent: r.get(0)?,
                    ts: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let sessions = conn
            .prepare(
                "SELECT s.spawned, s.model, s.agent_id FROM stat_sessions s
                 WHERE s.created_at >= ?1 AND s.created_at < ?2",
            )?
            .query_map([from_ms, to_ms], |r| {
                Ok(YearSession {
                    spawned: r.get::<_, i64>(0)? != 0,
                    model: r.get(1)?,
                    agent: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut claude_ids = conn
            .prepare("SELECT native_id FROM sessions WHERE agent_id = ?1")?
            .query_map([AgentId::ClaudeCode.as_str()], |r| r.get(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<String>>>()?;
        let year_tokens = |r: &rusqlite::Row<'_>| {
            Ok(YearTokens {
                agent: r.get(0)?,
                model: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                tokens: r.get(2)?,
            })
        };
        let tokens = if detailed {
            // 转录没了的会话:提问数按格留着,一格里的几次都记在这一格的起点上(同一天,分桶不受影响)
            let gone = conn
                .prepare(&format!(
                    "SELECT s.agent_id, p.slot, p.n
                     FROM gone_prompts p JOIN stat_sessions s ON s.key = p.session_key
                     WHERE s.live = 0 AND {OWN_SESSION} AND p.slot >= ?1 AND p.slot < ?2"
                ))?
                .query_map([from_ms, to_ms], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (agent, slot, n) in gone {
                prompts.extend((0..n).map(|_| YearPrompt {
                    agent: agent.clone(),
                    ts: slot,
                }));
            }
            claude_ids.extend(
                conn.prepare(
                    "SELECT native_id FROM gone_sessions WHERE agent_id = ?1 AND counted = 1",
                )?
                .query_map([AgentId::ClaudeCode.as_str()], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            );
            // 窗的两头是本地零点,正好落在格的边界上
            conn.prepare(&format!(
                "SELECT s.agent_id, u.model, SUM({sum})
                 FROM usage u JOIN stat_sessions s ON s.key = u.session_key
                 WHERE u.slot >= ?1 AND u.slot < ?2
                 GROUP BY 1, 2",
                sum = usage_sum("u.")
            ))?
            .query_map([from_ms, to_ms], year_tokens)?
            .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            conn.prepare(
                "SELECT s.agent_id, s.model, SUM(COALESCE(t.tokens_used, 0))
                 FROM stat_sessions s JOIN sessions t ON t.key = s.key
                 WHERE s.created_at >= ?1 AND s.created_at < ?2
                 GROUP BY 1, 2",
            )?
            .query_map([from_ms, to_ms], year_tokens)?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        // 只读过(写的只有这个连接私有的临时表),回滚与提交一样;显式收尾,别等 drop
        snapshot.rollback()?;
        Ok(YearActivity {
            prompts,
            sessions,
            tokens,
            claude_ids,
        })
    }

    /// Insights 页统计快照。`today` 由调用方传入(streak 相对它计算,
    /// 也让测试不依赖真实时钟);SQL 侧 `'localtime'` 与 chrono `Local`
    /// 同取系统时区,日界一致。messages 全表扫一遍(`create_stat_prompts`),
    /// 量级几十万行、几十毫秒——调用方走后台任务,别在 UI 线程等它。
    pub fn insights(&self, today: chrono::NaiveDate) -> Result<InsightsData> {
        use chrono::Datelike as _;
        // SQL 侧 date() 出来的本地日 → 可进分桶的日。时钟漂移的脏数据可能带
        // 未来日期:不进任何分桶(prompts 总数无日期语义仍计入)。热力图不画
        // 未来格,streak/活跃天数若认了就会与它互相矛盾(2026-08-27 Codex review)
        let day_of = |s: &str| {
            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .ok()
                .filter(|d| *d <= today)
        };
        let conn = self.stats_conn()?;
        // 整页数的是同一批会话(stat_sessions:还在的加上转录没了、数字留着的,归档的也在内)、
        // 同一批提问(stat_prompts)、同一张用量表——内联多份的话谓词一漂移,总数就会与分桶 / 榜单
        // 悄悄不一致
        create_stat_sessions(&conn, true)?;
        create_stat_prompts(&conn)?;
        let mut data = InsightsData {
            as_of: today,
            // Agents asking Wake:窗同 Last 7 days,按调用时刻归窗;与其余语句同一
            // 连接、同一张 canonical_sessions
            wake_lookups_7d: tally_wake_lookups(&conn, week_window_start_ms(today))?,
            ..Default::default()
        };

        (data.sessions, data.first_ts, data.project_count) = conn.query_row(
            &format!(
                "SELECT COUNT(*) FILTER (WHERE {OWN_SESSION}),
                        COALESCE(MIN(NULLIF(s.created_at,0)),0),
                        COUNT(DISTINCT NULLIF(s.project_path,''))
                 FROM stat_sessions s"
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;

        // 第一遍:按(日,时)组合分桶(行数 = 活跃日×活跃时段,千级)。
        // 无 ts 的行落 NULL 桶只计入总数;weekday/monthly 由日期在 Rust 侧
        // 派生,省去再让 SQL 各扫一遍 + 每行多次 strftime 时区换算。格是 15 分钟的,
        // 换成本地的日与时都不会跨界
        let mut stmt = conn.prepare_cached(
            "SELECT CASE WHEN p.slot > 0 THEN date(p.slot/1000,'unixepoch','localtime') END d,
                    CASE WHEN p.slot > 0 THEN CAST(strftime('%H', p.slot/1000,'unixepoch','localtime') AS INTEGER) END h,
                    SUM(p.n)
             FROM stat_prompts p
             GROUP BY d, h ORDER BY d",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (d, h, n) = row?;
            data.prompts += n;
            let Some(day) = d.as_deref().and_then(day_of) else {
                continue;
            };
            if let Some(h) = h.filter(|h| (0..24).contains(h)) {
                data.hourly[h as usize] += n;
            }
            data.weekday[day.weekday().num_days_from_monday() as usize] += n;
            data.monthly[day.month0() as usize] += n;
            // ORDER BY d 保证同日相邻,尾项聚合即可
            match data.daily.last_mut() {
                Some((last, c)) if *last == day => *c += n,
                _ => data.daily.push((day, n)),
            }
        }
        drop(stmt);

        // 第二遍:榜单 prompts 按(agent,项目,模型,日)一次分组(行数 = 组合数×
        // 活跃日,千级),拆三张榜单 map + agent 周桶回填——榜单求和不看日期
        // (无 ts / 未来行也计),周桶只收落在趋势窗内的日。模型不出周桶:
        // s.model 是会话末态,按它切周会把整段历史归给最后用的模型
        let mut prompts_by_agent: HashMap<String, i64> = HashMap::new();
        let mut prompts_by_project: HashMap<String, i64> = HashMap::new();
        let mut prompts_by_model: HashMap<String, i64> = HashMap::new();
        let mut by_agent: HashMap<String, Vec<i64>> = HashMap::new();
        let mut stmt = conn.prepare_cached(
            "SELECT s.agent_id, s.project_path, COALESCE(s.model,''),
                    CASE WHEN p.slot > 0 THEN date(p.slot/1000,'unixepoch','localtime') END d,
                    SUM(p.n)
             FROM stat_prompts p JOIN stat_sessions s ON s.key = p.session_key
             GROUP BY 1, 2, 3, 4",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        for row in rows {
            let (agent, project, model, d, n) = row?;
            *prompts_by_agent.entry(agent.clone()).or_default() += n;
            *prompts_by_project.entry(project).or_default() += n;
            if !model.is_empty() {
                *prompts_by_model.entry(model).or_default() += n;
            }
            let Some(ix) = d
                .as_deref()
                .and_then(day_of)
                .and_then(|day| trend_week_index(today, day))
            else {
                continue;
            };
            by_agent
                .entry(agent)
                .or_insert_with(|| vec![0; TREND_WEEKS])[ix] += n;
        }
        drop(stmt);
        data.trend_agents = by_agent
            .into_iter()
            .map(|(name, weekly)| TrendSeries { name, weekly })
            .collect();
        data.trend_agents
            .sort_by(|a, b| b.total().cmp(&a.total()).then_with(|| a.name.cmp(&b.name)));

        // token 都从用量表来:合计、三张榜单各自的那一列、按花掉那天的序列。**模型那一张按每次
        // 调用的模型算**(来源不逐次记的才是会话的模型)——按会话最后用的模型算,换过模型的会话会把
        // 前面花的全记到最后那个头上
        let mut tokens_by_agent: HashMap<String, i64> = HashMap::new();
        let mut tokens_by_project: HashMap<String, i64> = HashMap::new();
        let mut tokens_by_model: HashMap<String, i64> = HashMap::new();
        let mut tokens_by_day: std::collections::BTreeMap<chrono::NaiveDate, i64> =
            Default::default();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT s.agent_id, s.project_path, u.model,
                    CASE WHEN u.slot > 0 THEN date(u.slot/1000,'unixepoch','localtime') END d,
                    SUM({sum})
             FROM usage u JOIN stat_sessions s ON s.key = u.session_key
             GROUP BY 1, 2, 3, 4",
            sum = usage_sum("u.")
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        for row in rows {
            let (agent, project, model, d, n) = row?;
            data.tokens += n;
            *tokens_by_agent.entry(agent).or_default() += n;
            *tokens_by_project.entry(project).or_default() += n;
            if !model.is_empty() {
                *tokens_by_model.entry(model).or_default() += n;
            }
            if let Some(day) = d.as_deref().and_then(day_of) {
                *tokens_by_day.entry(day).or_default() += n;
            }
        }
        drop(stmt);
        data.daily_tokens = tokens_by_day.into_iter().collect();

        // 榜单主体只查会话(几百行),prompts 与 tokens 由上面的 map 回填。
        // display 与 group 分开传:项目按 path 分组、按名展示(同名异路径
        // 各占一行,合并会把两个真实目录混作一处)。全量返回不截断——
        // top-N 由 UI 按当前度量排序后取,否则换度量会漏项
        let usage = |display: &str,
                     group: &str,
                     filter: &str,
                     prompts: &HashMap<String, i64>,
                     tokens: &mut HashMap<String, i64>|
         -> Result<Vec<UsageTally>> {
            let sql = format!(
                "SELECT MAX({display}), {group}, COUNT(*) FILTER (WHERE {OWN_SESSION}) AS own
                 FROM stat_sessions s{filter}
                 GROUP BY {group} ORDER BY own DESC, MAX({display})"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    UsageTally {
                        name: r.get(0)?,
                        sessions: r.get(2)?,
                        ..Default::default()
                    },
                    r.get::<_, String>(1)?,
                ))
            })?;
            rows.map(|row| {
                let (mut tally, key) = row?;
                tally.prompts = prompts.get(&key).copied().unwrap_or(0);
                tally.tokens = tokens.remove(&key).unwrap_or(0);
                Ok(tally)
            })
            .collect()
        };
        data.agents = usage(
            "s.agent_id",
            "s.agent_id",
            "",
            &prompts_by_agent,
            &mut tokens_by_agent,
        )?;
        // 无 cwd 的会话 project_path 为空、name 是 "Unknown project" 占位:
        // 概览 project_count 按空 path 排除,榜单必须同谓词——按 name 滤会
        // 让页面一边数 0 一边列出 Unknown project(2026-08-27 Codex review)
        data.projects = usage(
            "s.project_name",
            "s.project_path",
            " WHERE s.project_path != ''",
            &prompts_by_project,
            &mut tokens_by_project,
        )?;
        data.models = usage(
            "s.model",
            "s.model",
            " WHERE s.model IS NOT NULL AND s.model != ''",
            &prompts_by_model,
            &mut tokens_by_model,
        )?;
        // 会话里用过、却不是哪个会话最后用的模型:会话数与提问数没有它的份,token 有。
        // 名字排序只为出入一致,UI 按当前度量重排
        let mut used_only: Vec<UsageTally> = tokens_by_model
            .into_iter()
            .filter(|(_, tokens)| *tokens > 0)
            .map(|(name, tokens)| UsageTally {
                name,
                tokens,
                ..Default::default()
            })
            .collect();
        used_only.sort_by(|a, b| a.name.cmp(&b.name));
        data.models.extend(used_only);

        // 会话按创建日分桶(Last 7 days 的 sessions 对比用)。date() 对超出
        // 其范围的正数(微秒戳、脏值)返回 NULL——按 Option 读,坏行跳过,
        // 不能让一条脏 created_at 掀翻整张快照(2026-09-03 Codex review)
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT date(s.created_at/1000,'unixepoch','localtime'), COUNT(*)
             FROM stat_sessions s WHERE s.created_at > 0 AND {OWN_SESSION}
             GROUP BY 1 ORDER BY 1"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (d, n) = row?;
            if let Some(day) = d.as_deref().and_then(day_of) {
                data.daily_sessions.push((day, n));
            }
        }
        drop(stmt);

        // Last 7 days 窗(按创建日的本地日,`week_window_start(today)` 到 today)里还在列表里的
        // 会话:按项目的那张表按它取(点进去是会话列表,归档了的、转录没了的不在里面)
        // 镜像**在没归档的几份里另排一遍**,不能拿 canonical_sessions 再滤归档:胜出的那份镜像归档
        // 了、另一台上的没归档时,列表里看得见的那份就漏了(2026-12-25 Codex review)
        conn.execute_batch(&format!(
            "CREATE TEMP TABLE listed_sessions AS
             SELECT key FROM (
                 SELECT key, ROW_NUMBER() OVER (
                     PARTITION BY {SAME_SESSION} ORDER BY updated_at DESC, host) AS rn
                 FROM sessions WHERE archived = 0) WHERE rn = 1"
        ))?;
        const LISTED: &str = "s.key IN listed_sessions";
        let window_start = crate::models::week_window_start(today)
            .format("%Y-%m-%d")
            .to_string();
        let today_str = today.format("%Y-%m-%d").to_string();

        // 按项目:这周的(只算用户自己开的)与全部的,各按最近活动倒序
        data.projects_week = project_activity(
            &conn,
            &format!(
                "{LISTED} AND {OWN_SESSION} AND s.created_at > 0
                 AND date(s.created_at/1000,'unixepoch','localtime') BETWEEN ?1 AND ?2"
            ),
            params![window_start, today_str],
        )?;
        data.projects_recent =
            project_activity(&conn, &format!("{LISTED} AND {OWN_SESSION}"), params![])?;

        (data.current_streak, data.longest_streak) = compute_streaks(&data.daily, today);
        Ok(data)
    }

    /// 全文搜索(词怎么分组、各走哪个索引见 `Terms`)。返回 (hits, degraded):degraded = 一个能走
    /// 索引的词都没有,整条退回了按时间的逐条 LIKE
    pub fn search(
        &self,
        q: &str,
        agents: &[AgentId],
        project_path: Option<&str>,
        limit: i64,
    ) -> Result<(Vec<SearchHit>, bool)> {
        self.search_with(
            q,
            &SearchFilter {
                agents: agents.to_vec(),
                project_paths: project_path
                    .map(|p| vec![p.to_string()])
                    .unwrap_or_default(),
                updated_since: None,
                limit,
            },
        )
    }

    /// 全文搜索的完整筛选形态(多项目并集 + 时间下界);`search` 是它的便捷壳。
    /// 命中按 bm25 排序、消息级一行一条;archived 会话不排除(meta.archived 标出)
    pub fn search_with(&self, q: &str, f: &SearchFilter) -> Result<(Vec<SearchHit>, bool)> {
        let segs = fts_terms(q);
        if segs.is_empty() {
            return Ok((Vec::new(), false));
        }
        let limit = if f.limit > 0 { f.limit } else { 60 };
        // 近因加权:bm25 是负数、越小越相关,乘上 (1 + W / (1 + 距今天数 / H)) 让
        // 新会话的命中"更负"。W = 1、H = 30 天:今天的会话 ×2、一个月前 ×1.5、
        // 一年前 ×1.08——同等文本相关性下新会话在前,文本相关性差一倍以上的老命中
        // 仍然赢得过。按会话的 updated_at 而不是消息自己的 ts:排的是"该翻哪场
        // 对话",同一会话内各命中的相对顺序不受影响。只用四则运算与 max(),不依赖
        // SQLite 的数学扩展;`?` 是当前时间(毫秒)。降级的 LIKE 路径本来就按时间排
        const RECENCY_BOOST: &str = "(1.0 + 1.0 / (1.0 + max(0, ? - s.updated_at) / 2592000000.0))";
        let now = now_ms();

        // 会话侧筛选(agent / 项目并集 / 时间下界):SQL 片段拼一次,参数按需重建
        // ——正文与标题是两条查询,Box<dyn ToSql> 不能 clone
        let mut filter_sql = String::new();
        if !f.agents.is_empty() {
            filter_sql.push_str(&format!(
                " AND s.agent_id IN ({})",
                placeholders(f.agents.len())
            ));
        }
        if !f.project_paths.is_empty() {
            filter_sql.push_str(&format!(
                " AND s.project_path IN ({})",
                placeholders(f.project_paths.len())
            ));
        }
        if f.updated_since.is_some() {
            filter_sql.push_str(" AND s.updated_at >= ?");
        }
        let filter_args = |f: &SearchFilter| -> Vec<Box<dyn rusqlite::ToSql>> {
            let mut v: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
            for a in &f.agents {
                v.push(Box::new(a.as_str().to_string()));
            }
            for p in &f.project_paths {
                v.push(Box::new(p.clone()));
            }
            if let Some(t) = f.updated_since {
                v.push(Box::new(t));
            }
            v
        };
        let conn = self.read.lock().unwrap();
        // 正文按能走哪个索引分词(`Terms`);两字组表用不了时(还没补齐、切法版本对不上)两字词照旧 LIKE
        let terms = Terms::split(&segs, cjk_index_ready(&conn)?);
        let degraded = terms.unindexed();

        // 正文命中:由三字以上的词(没有就由两字词)取候选、按它的 bm25 排,其余的词在候选里过滤;
        // 一个能走索引的词都没有才退回按时间的 LIKE 扫描。片段都取原文在 make_snippet 里开窗
        // (FTS5 的 snippet() 在 trigram 下只露十几个字)
        let (like_sql, like_args) = like_filter(&["m.text"], &terms.short);
        let mut all_args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let sql = if degraded {
            format!(
                "SELECT m.session_key, m.seq, m.sidechain_id, m.role, m.ts, m.text
                 FROM messages m JOIN sessions s ON s.key = m.session_key
                 WHERE 1 = 1{like_sql}{filter_sql}
                 ORDER BY m.ts DESC LIMIT ?"
            )
        } else {
            // 取候选的表与它的词;有三字以上的词时,两字词另在两字组表里过滤
            let (fts, driver, cjk_filter): (&str, &[&str], &[&str]) = if terms.trigram.is_empty() {
                ("messages_cjk", &terms.bigram, &[])
            } else {
                ("messages_fts", &terms.trigram, &terms.bigram)
            };
            all_args.push(Box::new(fts_match_expr(driver)));
            let cjk_sql = if cjk_filter.is_empty() {
                String::new()
            } else {
                all_args.push(Box::new(fts_match_expr(cjk_filter)));
                // 一元 `+` 不能去:没有它 SQLite 把这个 IN 交给 FTS5 当 rowid 约束,列表里每一项各探
                // 一次索引(本机 37–1246 ms);有它就是每扫出一个候选当场查一下,还在读 messages 那一行
                // 之前(`部署 the` 9.7 → 2.0 ms)
                format!(
                    " AND +{fts}.rowid IN (SELECT rowid FROM messages_cjk WHERE messages_cjk MATCH ?)"
                )
            };
            format!(
                "SELECT m.session_key, m.seq, m.sidechain_id, m.role, m.ts, m.text
                 FROM {fts}
                 JOIN messages m ON m.id = {fts}.rowid
                 JOIN sessions s ON s.key = m.session_key
                 WHERE {fts} MATCH ?{cjk_sql}{like_sql}{filter_sql}
                 ORDER BY bm25({fts}) * {RECENCY_BOOST} LIMIT ?"
            )
        };
        all_args.extend(like_args);
        all_args.extend(filter_args(f));
        if !degraded {
            all_args.push(Box::new(now));
        }
        all_args.push(Box::new(limit));
        let raw: Vec<(String, i64, Option<String>, String, Option<i64>, String)> = conn
            .prepare_cached(&sql)?
            .query_map(
                rusqlite::params_from_iter(all_args.iter().map(|b| b.as_ref())),
                |r| {
                    let text: String = r.get(5)?;
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        make_snippet(&text, &segs),
                    ))
                },
            )?
            .collect::<rusqlite::Result<_>>()?;

        // 标题命中:独立的 titles_fts。排在正文命中之前——词出现在标题里是最强的
        // 相关性信号;role 记 "title"、seq 记 0,跳转落到会话开头(标题没有对应的
        // 转录行,不伪造 seq)。标题没有两字组表(几千行,LIKE 扫得起):三字以上的词走
        // titles_fts,其余的词在候选里 LIKE;只有短词时按更新时间扫。三条路都给整个标题、
        // 每个词都标(highlight_all)
        let title_terms = Terms::split(&segs, false);
        let (like_sql, like_args) = like_filter(&["s.title"], &title_terms.short);
        let mut title_args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let title_sql = if title_terms.unindexed() {
            format!(
                "SELECT s.key, s.title FROM sessions s
                 WHERE 1 = 1{like_sql}{filter_sql}
                 ORDER BY s.updated_at DESC LIMIT ?"
            )
        } else {
            title_args.push(Box::new(fts_match_expr(&title_terms.trigram)));
            format!(
                "SELECT t.key, s.title FROM titles_fts t JOIN sessions s ON s.key = t.key
                 WHERE titles_fts MATCH ?{like_sql}{filter_sql}
                 ORDER BY bm25(titles_fts) * {RECENCY_BOOST} LIMIT ?"
            )
        };
        title_args.extend(like_args);
        title_args.extend(filter_args(f));
        if !title_terms.unindexed() {
            title_args.push(Box::new(now));
        }
        title_args.push(Box::new(limit));
        let title_raw: Vec<(String, String)> = conn
            .prepare_cached(&title_sql)?
            .query_map(
                rusqlite::params_from_iter(title_args.iter().map(|b| b.as_ref())),
                |r| {
                    let title: String = r.get(1)?;
                    Ok((r.get(0)?, highlight_all(&title, &segs)))
                },
            )?
            .collect::<rusqlite::Result<_>>()?;

        // 补齐 session meta:按会话只查一次(一个会话常占几十行命中),语句走
        // prepare_cached——Connection::query_row 每次都是裸 prepare
        let mut hits = Vec::new();
        let mut metas: HashMap<String, Option<SessionMeta>> = HashMap::new();
        let sql = format!(
            "SELECT {SESSION_COLS} FROM sessions s LEFT JOIN user_data u ON u.session_key = s.key WHERE s.key = ?1"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut hydrate = |key: &str| -> Result<Option<SessionMeta>> {
            if let Some(cached) = metas.get(key) {
                return Ok(cached.clone());
            }
            let meta = stmt.query_row(params![key], row_to_meta).optional()?;
            metas.insert(key.to_string(), meta.clone());
            Ok(meta)
        };
        for (key, snippet) in title_raw {
            if let Some(session) = hydrate(&key)? {
                let timestamp = Some(session.updated_at);
                hits.push(SearchHit {
                    session,
                    seq: 0,
                    sidechain_id: None,
                    role: "title".to_string(),
                    snippet,
                    timestamp,
                });
            }
        }
        for (key, seq, sidechain_id, role, ts, snippet) in raw {
            if let Some(session) = hydrate(&key)? {
                hits.push(SearchHit {
                    session,
                    seq,
                    sidechain_id,
                    role,
                    snippet,
                    timestamp: ts,
                });
            }
        }
        Ok((hits, degraded))
    }
}

const SESSION_COLS: &str =
    "s.key, s.agent_id, s.native_id, s.title, s.project_path, s.project_name,
    s.git_branch, s.created_at, s.updated_at, s.message_count, s.tokens_used, s.model, s.source,
    s.archived, s.file_path, s.file_size, COALESCE(u.favorite,0), COALESCE(u.pinned,0), s.host";

const ROOT_WHEN_HIDING_ARCHIVED: &str = "(s.parent_key = '' OR NOT EXISTS (
       SELECT 1 FROM sessions p WHERE p.key = s.parent_key AND p.archived = 0
     ))";
const ROOT_IGNORING_ARCHIVED: &str =
    "(s.parent_key = '' OR NOT EXISTS (SELECT 1 FROM sessions p WHERE p.key = s.parent_key))";
/// 会话 `s` 下面的子孙 `c`:子会话与孙会话——分支、分叉下面还挂着它们派的子代理,树最多两层
/// (scanner 的 `flattened_parent`)。`active` 不算归档的,也不算归档了的子会话下面的:隐藏归档
/// 时那些自成一棵(`ROOT_WHEN_HIDING_ARCHIVED`)
macro_rules! in_tree {
    (active) => {
        "c.archived = 0 AND (c.parent_key = s.key OR c.parent_key IN (
           SELECT m.key FROM sessions m WHERE m.parent_key = s.key AND m.archived = 0))"
    };
    (all) => {
        "(c.parent_key = s.key OR c.parent_key IN (
           SELECT m.key FROM sessions m WHERE m.parent_key = s.key))"
    };
}
/// 连子孙一起的活动时间:根会话排序、返回值与 since 过滤同一口径——只算一层的话,原件与分支
/// 都旧、只有分支派的子代理刚跑过的整棵树会被 since 滤掉(Codex review 2026-10-12)
macro_rules! tree_updated {
    ($tree:ident) => {
        concat!(
            "MAX(s.updated_at, COALESCE((SELECT MAX(c.updated_at) FROM sessions c WHERE ",
            in_tree!($tree),
            "), 0))"
        )
    };
}
macro_rules! tree_messages {
    ($tree:ident) => {
        concat!(
            "s.message_count + COALESCE((SELECT SUM(c.message_count) FROM sessions c WHERE ",
            in_tree!($tree),
            "), 0)"
        )
    };
}
/// `SESSION_COLS` 的根会话版:活动时间与消息数连子孙一起算
macro_rules! root_session_cols {
    ($tree:ident) => {
        concat!(
            "s.key, s.agent_id, s.native_id, s.title, s.project_path, s.project_name,
     s.git_branch, s.created_at, ",
            tree_updated!($tree),
            ", ",
            tree_messages!($tree),
            ", s.tokens_used, s.model, s.source, s.archived, s.file_path, s.file_size,
     COALESCE(u.favorite,0), COALESCE(u.pinned,0), s.host"
        )
    };
}
const TREE_UPDATED_ACTIVE: &str = tree_updated!(active);
const TREE_UPDATED_ALL: &str = tree_updated!(all);
const TREE_MESSAGES_ACTIVE: &str = tree_messages!(active);
const TREE_MESSAGES_ALL: &str = tree_messages!(all);
const ROOT_SESSION_COLS_ACTIVE: &str = root_session_cols!(active);
const ROOT_SESSION_COLS_ALL: &str = root_session_cols!(all);

/// 主线上某个角色最近的单元里,第一个 `decode` 读得出话的(往回最多看 `limit` 条)。按 id
/// 倒着走 idx_messages_session:同一会话的单元按 seq 顺序写入、追加只加在后面
/// (`replace_units`),id 序就是 seq 序,不用排序,也不必把整条会话的正文读出来
fn last_unit_of(
    conn: &Connection,
    key: &str,
    role: Role,
    limit: i64,
    decode: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT text FROM messages WHERE session_key = ?1 AND sidechain_id IS NULL AND role = ?2 \
         ORDER BY id DESC LIMIT ?3",
    )?;
    let mut rows = stmt.query(params![key, role.as_str(), limit])?;
    while let Some(row) = rows.next()? {
        if let Some(found) = decode(row.get_ref(0)?.as_str()?) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn child_filter_sql(
    filter: &SessionFilter,
    parent_key: Option<&str>,
) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let mut wheres = Vec::new();
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    match parent_key {
        Some(parent) => {
            wheres.push("s.parent_key = ?".to_string());
            args.push(Box::new(parent.to_string()));
        }
        None => wheres.push("s.parent_key != ''".to_string()),
    }
    // 子会话下面也可能挂着子会话(分支派的子代理):since 与根会话同一口径,连它下面的一起算
    let updated_col = if filter.include_archived {
        TREE_UPDATED_ALL
    } else {
        TREE_UPDATED_ACTIVE
    };
    push_session_filters(filter, updated_col, &mut wheres, &mut args);
    (format!("WHERE {}", wheres.join(" AND ")), args)
}

/// ORDER BY 里置顶优先的那一段;`ignore_pins` 时为空,纯按排序键
fn pin_order(f: &SessionFilter) -> &'static str {
    if f.ignore_pins {
        ""
    } else {
        "COALESCE(u.pinned,0) DESC, "
    }
}

/// `?,?,?` 占位串
fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// SessionFilter 里作用于会话行本身的谓词(agents / 项目并集 / 时间下界 /
/// 收藏 / 归档 / 标题词)。list_sessions 与 child_filter_sql 共用这一份,
/// roots_only 与 parent 谓词由各自追加——新增筛选字段只改这里(再教会
/// workbench 的两面镜子,见 models.rs SessionFilter 注释)。
/// `updated_col` 是时间下界作用的表达式:根会话列表传聚合后的活动时间
fn push_session_filters(
    f: &SessionFilter,
    updated_col: &str,
    wheres: &mut Vec<String>,
    args: &mut Vec<Box<dyn rusqlite::ToSql>>,
) {
    if !f.agents.is_empty() {
        wheres.push(format!("s.agent_id IN ({})", placeholders(f.agents.len())));
        for a in &f.agents {
            args.push(Box::new(a.as_str().to_string()));
        }
    }
    if !f.project_paths.is_empty() {
        wheres.push(format!(
            "s.project_path IN ({})",
            placeholders(f.project_paths.len())
        ));
        for p in &f.project_paths {
            args.push(Box::new(p.clone()));
        }
    }
    if let Some(t) = f.updated_since {
        wheres.push(format!("{updated_col} >= ?"));
        args.push(Box::new(t));
    }
    if f.favorite_only {
        wheres.push("COALESCE(u.favorite, 0) = 1".into());
    }
    if !f.include_archived {
        wheres.push("s.archived = 0".into());
    }
    if let Some(q) = f
        .title_query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        wheres.push("(s.title LIKE ? ESCAPE '\\' OR s.project_name LIKE ? ESCAPE '\\')".into());
        let like = format!("%{}%", escape_like(q));
        args.push(Box::new(like.clone()));
        args.push(Box::new(like));
    }
}

/// memories 连它的归属会话:项目路径在读时解析——adapter 填了就用 adapter 的,
/// 否则取 `session_key` 指向的会话的(线程级记忆是它所属的会话,Claude 项目级是
/// 同目录最新的会话)。归属随索引走,会话被重新归属、晚于记忆才入库都自动跟上
const MEMORY_SESSION_JOIN: &str = "LEFT JOIN sessions s ON s.key = m.session_key";
const MEMORY_PROJECT: &str = "COALESCE(NULLIF(m.project_path, ''), s.project_path, '')";

/// memories 的列(带 `m.` 前缀:搜索要与 memories_fts 连表,裸 key 会歧义);
/// 必须带上 `MEMORY_SESSION_JOIN` 选,项目两列就是 `MEMORY_PROJECT` 那个表达式。
/// 最后一列是正文的位置,`row_to_memory` 按位读
macro_rules! memory_cols {
    ($body:literal) => {
        concat!(
            "m.key, m.agent_id, m.host, m.scope,
    COALESCE(NULLIF(m.project_path, ''), s.project_path, ''),
    COALESCE(NULLIF(m.project_name, ''), s.project_name, ''),
    m.session_key, m.path, m.title, m.updated_at, m.size_bytes, m.source, ",
            $body
        )
    };
}
const MEMORY_COLS: &str = memory_cols!("m.body");
/// 列表用的同一组列,只是正文给空串:列表谁都不看正文(GUI 阅读时经 get_memory
/// 另取,MCP 的 wake_list_memories 只打标题),没必要每次刷新把几百 KB 文本拉出来
const MEMORY_LIST_COLS: &str = memory_cols!("''");

fn row_to_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryDoc> {
    let agent: String = r.get(1)?;
    let scope: String = r.get(3)?;
    Ok(MemoryDoc {
        key: r.get(0)?,
        agent: AgentId::from_str(&agent).unwrap_or(AgentId::ClaudeCode),
        host: r.get(2)?,
        scope: MemoryScope::parse(&scope).unwrap_or(MemoryScope::Project),
        project_path: r.get(4)?,
        project_name: r.get(5)?,
        session_key: r.get(6)?,
        path: r.get(7)?,
        title: r.get(8)?,
        updated_at: r.get(9)?,
        size_bytes: r.get(10)?,
        source: r.get(11)?,
        body: r.get(12)?,
    })
}

/// list_memories / search_memories 共用的筛选谓词(表别名 m):agent 并集;项目并集
/// 之外用户级记忆默认放行——它对每个项目都成立;`f.user` 可以把它剔掉(GUI 的
/// 项目行)或只留它(GUI 的 User memory 行)
fn memory_filter(f: &MemoryFilter) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let mut sql = String::new();
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    let user = MemoryScope::User.as_str();
    match f.user {
        UserMemories::Alongside => {}
        UserMemories::Excluded => sql.push_str(&format!(" AND m.scope != '{user}'")),
        UserMemories::Only => sql.push_str(&format!(" AND m.scope = '{user}'")),
    }
    if !f.agents.is_empty() {
        sql.push_str(&format!(
            " AND m.agent_id IN ({})",
            placeholders(f.agents.len())
        ));
        for a in &f.agents {
            args.push(Box::new(a.as_str().to_string()));
        }
    }
    if let Some(since) = f.updated_since {
        sql.push_str(" AND m.updated_at >= ?");
        args.push(Box::new(since));
    }
    if f.scopes_projects() {
        // 项目并集 ∪ 没归属的一组(显式的 unattributed,不拿空串当暗号:空串什么都
        // 不匹配)∪ 用户级(对每个项目都成立;只有 Alongside 放行——Excluded 上面已
        // 剔掉,Only 与项目筛选本就没有交集)
        let mut terms: Vec<String> = Vec::new();
        if !f.project_paths.is_empty() {
            terms.push(format!(
                "({MEMORY_PROJECT} != '' AND {MEMORY_PROJECT} IN ({}))",
                placeholders(f.project_paths.len())
            ));
            for p in &f.project_paths {
                args.push(Box::new(p.clone()));
            }
        }
        if f.unattributed {
            terms.push(format!("{MEMORY_PROJECT} = ''"));
        }
        if f.user == UserMemories::Alongside {
            terms.push(format!("m.scope = '{user}'"));
        }
        sql.push_str(&format!(" AND ({})", terms.join(" OR ")));
    }
    (sql, args)
}

/// 自定义记忆来源的两条写语句,add / remove / replace 共用(replace = 同一事务里先删后加)
fn insert_memory_source(conn: &rusqlite::Connection, agent: &str, path: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO memory_sources_custom(agent, path, added_at) VALUES (?1, ?2, ?3)",
        params![agent, path, now_ms()],
    )?;
    Ok(())
}

/// 连同它的停用记录一起删(日后重新添加同一路径要按启用开始)
fn delete_memory_source(conn: &rusqlite::Connection, agent: &str, path: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM memory_sources_custom WHERE agent = ?1 AND path = ?2",
        params![agent, path],
    )?;
    conn.execute(
        "DELETE FROM memory_sources_disabled WHERE agent = ?1 AND source = ?2",
        params![agent, path],
    )?;
    Ok(())
}

/// 写一份记忆:memories 行按 key 就地更新(id 不变,memories_fts 的 rowid 就是它),
/// FTS 那份先按 rowid 删再插。语句都走 prepare_cached——一次冷建一百多份,逐条
/// 编译 SQL 白费
fn upsert_memory(tx: &rusqlite::Transaction<'_>, d: &MemoryDoc) -> Result<()> {
    let id: i64 = tx
        .prepare_cached(
            "INSERT INTO memories(key, agent_id, host, scope, project_path, project_name,
           session_key, path, title, updated_at, size_bytes, source, body)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(key) DO UPDATE SET agent_id = excluded.agent_id, host = excluded.host,
           scope = excluded.scope, project_path = excluded.project_path,
           project_name = excluded.project_name, session_key = excluded.session_key,
           path = excluded.path, title = excluded.title, updated_at = excluded.updated_at,
           size_bytes = excluded.size_bytes, source = excluded.source, body = excluded.body
         RETURNING id",
        )?
        .query_row(
            params![
                d.key,
                d.agent.as_str(),
                d.host,
                d.scope.as_str(),
                d.project_path,
                d.project_name,
                d.session_key,
                d.path,
                d.title,
                d.updated_at,
                d.size_bytes,
                d.source,
                d.body,
            ],
            |r| r.get::<_, i64>(0),
        )?;
    tx.prepare_cached("DELETE FROM memories_fts WHERE rowid = ?1")?
        .execute(params![id])?;
    tx.prepare_cached("INSERT INTO memories_fts(rowid, title, body) VALUES (?1, ?2, ?3)")?
        .execute(params![id, d.title, d.body])?;
    Ok(())
}

/// `replace_parent_links` 要改的一行
struct LinkChange {
    child: String,
    /// Some = 挂上它、铺上这个项目(路径, 名字);None = 解挂
    parent: Option<(String, String, String)>,
    /// 父会话换了(解挂也算);只是重铺项目的为 false
    relinks: bool,
}

/// `replace_parent_links` 要改的行。每个子会话按它的第一条边;父会话不在库里、或就是自己的不挂;
/// 挂着的子会话还得已经是它该有的项目(挂上时把祖先的项目铺下来——子会话重解析后自己的项目会
/// 盖回来,那时要再铺一遍)。该有的项目按**这一轮的关系**一路往上找:从根往下第一个有项目的祖先
/// 的,都没有就是它自己的。只看父会话此刻的项目会漏掉孙会话——分支这一轮才挂到别的项目的原件下,
/// 它派的子代理还比着分支的旧项目,算成已经铺好(Codex review 2026-10-12)
fn parent_link_changes(
    conn: &Connection,
    agent: AgentId,
    links: &[(String, String)],
) -> Result<Vec<LinkChange>> {
    let mut stmt = conn.prepare_cached(
        "SELECT key, parent_key, project_path, project_name FROM sessions WHERE agent_id = ?1",
    )?;
    let rows: HashMap<String, (String, String, String)> = stmt
        .query_map(params![agent.as_str()], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut first: HashMap<&str, &str> = HashMap::new();
    for (child, parent) in links {
        first.entry(child.as_str()).or_insert(parent.as_str());
    }
    let wanted = |key: &str| {
        first
            .get(key)
            .copied()
            .filter(|parent| *parent != key && rows.contains_key(*parent))
    };
    let mut changes = Vec::new();
    for (key, (parent_key, path, name)) in &rows {
        let Some(parent) = wanted(key) else {
            if !parent_key.is_empty() {
                changes.push(LinkChange {
                    child: key.clone(),
                    parent: None,
                    relinks: true,
                });
            }
            continue;
        };
        let mut ancestors = vec![parent];
        while let Some(next) = wanted(ancestors[ancestors.len() - 1]) {
            if next == key.as_str() || ancestors.contains(&next) {
                break;
            }
            ancestors.push(next);
        }
        let inherited = |field: fn(&(String, String, String)) -> &String, own: &String| {
            ancestors
                .iter()
                .rev()
                .map(|ancestor| field(&rows[*ancestor]))
                .find(|value| !value.is_empty())
                .unwrap_or(own)
                .clone()
        };
        let project_path = inherited(|row| &row.1, path);
        let project_name = inherited(|row| &row.2, name);
        let relinks = parent_key != parent;
        if relinks || *path != project_path || *name != project_name {
            changes.push(LinkChange {
                child: key.clone(),
                parent: Some((parent.to_string(), project_path, project_name)),
                relinks,
            });
        }
    }
    // 先解挂再挂上,按 key 排:两次计算给出同一个次序
    changes.sort_by(|a, b| (a.parent.is_some(), &a.child).cmp(&(b.parent.is_some(), &b.child)));
    Ok(changes)
}

/// `SESSION_COLS` 后面再跟一列 parent_key 的行
fn row_to_indexed(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::cleanup::IndexedSession> {
    Ok(crate::cleanup::IndexedSession {
        meta: row_to_meta(r)?,
        parent: r.get(19)?,
    })
}

fn row_to_meta(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionMeta> {
    let agent_str: String = r.get(1)?;
    Ok(SessionMeta {
        key: r.get(0)?,
        agent: AgentId::from_str(&agent_str).unwrap_or(AgentId::ClaudeCode),
        id: r.get(2)?,
        title: r.get(3)?,
        project_path: r.get(4)?,
        project_name: r.get(5)?,
        git_branch: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        message_count: r.get(9)?,
        tokens_used: r.get(10)?,
        model: r.get(11)?,
        source: r.get(12)?,
        spawned: false,
        archived: r.get::<_, i64>(13)? == 1,
        file_path: r.get(14)?,
        size_bytes: r.get(15)?,
        favorite: r.get::<_, i64>(16)? == 1,
        pinned: r.get::<_, i64>(17)? == 1,
        host: r.get(18)?,
    })
}

/// Insights 的 "Agents asking Wake":各家 agent 在 `since_ms` 之后查 Wake 的次数,按接入
/// 渠道分列,总数降序、只含 >0 的家。按每次调用所在消息的时刻归窗,缺时间戳的退回
/// 会话 updated_at。跑在 insights 的私有连接上,`canonical_sessions` 是它建的 temp 表
/// (多 host 镜像只算一份;归档的照算,与整页同一批会话)。这是 mcp-roadmap 定的"阶段 A 有没有
/// 真实使用"的仪表
fn tally_wake_lookups(conn: &Connection, since_ms: i64) -> Result<Vec<LookupTally>> {
    let mut stmt = conn.prepare(
        "SELECT s.agent_id, SUM(l.channel = 'mcp'), SUM(l.channel = 'cli')
         FROM wake_lookups l JOIN sessions s ON s.key = l.session_key
         WHERE COALESCE(l.ts, s.updated_at) >= ?1 AND s.key IN canonical_sessions
         GROUP BY s.agent_id ORDER BY COUNT(*) DESC, s.agent_id",
    )?;
    let rows = stmt
        .query_map(params![since_ms], |r| {
            Ok(LookupTally {
                name: r.get(0)?,
                mcp: r.get(1)?,
                cli: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// 清掉一条会话在库里的全部派生行:messages 及其 FTS 影子、wake_lookups。删除时
/// (remove_sessions_recorded / delete_session_row)用;写入侧走同一对原语
/// (`replace_units` + 重写 wake_lookups)。titles_fts 不在这里,它随 upsert_session 走
/// (quick 路径也要改标题);usage 也不在这里——会话出库时它的数字是留是清由 `delete_session_row`
/// 定(`keep_numbers` / `forget_numbers`)。再加一张派生表只改这里和写入侧
fn clear_session_rows(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<()> {
    replace_units(tx, key, &[])?;
    tx.prepare_cached("DELETE FROM wake_lookups WHERE session_key = ?1")?
        .execute(params![key])?;
    Ok(())
}

/// 把一条会话的消息行换成 `units`,只动变了的尾部。活跃会话每追加一行、⌘R 的全量重扫、
/// `FTS_FORMAT` 换代都会把整条会话重解析一遍;原先一律整段删了重插,每次都给 FTS 留下
/// 一整份删除标记加新段(本机 661 MB 的库里 557 MB 是这些段)。现在按 id 顺序取出现有行,
/// 与新单元逐条比,最长的相同前缀原样留着,其后的旧行删掉(FTS 是外部内容表,要拿原文
/// 显式 delete)、新单元插入:没变的会话零写入,追加只写新行。新行的 id 比留下的都大,
/// 按 id 排的顺序仍是单元顺序
fn replace_units(tx: &rusqlite::Transaction<'_>, key: &str, units: &[IndexUnit]) -> Result<()> {
    type Row = (
        i64,
        Option<String>,
        i64,
        Option<String>,
        Option<i64>,
        String,
    );
    let existing: Vec<Row> = tx
        .prepare_cached(
            "SELECT id, sidechain_id, seq, role, ts, text FROM messages
             WHERE session_key = ?1 ORDER BY id",
        )?
        .query_map(params![key], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let keep = existing
        .iter()
        .zip(units)
        .take_while(|((_, sidechain, seq, role, ts, text), u)| {
            *sidechain == u.sidechain_id
                && *seq == u.seq
                && role.as_deref() == Some(u.role.as_str())
                && *ts == u.timestamp
                && *text == u.text
        })
        .count();
    let mut cjk = CjkRows::new(tx)?;
    if let Some((first_stale, ..)) = existing.get(keep) {
        let mut fts_del = tx.prepare_cached(
            "INSERT INTO messages_fts(messages_fts, rowid, text) VALUES ('delete', ?1, ?2)",
        )?;
        for (id, .., text) in &existing[keep..] {
            fts_del.execute(params![id, text])?;
            cjk.forget(*id, text)?;
        }
        tx.prepare_cached("DELETE FROM messages WHERE session_key = ?1 AND id >= ?2")?
            .execute(params![key, first_stale])?;
    }
    let mut ins_msg = tx.prepare_cached(
        "INSERT INTO messages(session_key, sidechain_id, seq, role, ts, text) VALUES (?1,?2,?3,?4,?5,?6)",
    )?;
    let mut ins_fts = tx.prepare_cached("INSERT INTO messages_fts(rowid, text) VALUES (?1, ?2)")?;
    for u in &units[keep..] {
        ins_msg.execute(params![
            key,
            u.sidechain_id,
            u.seq,
            u.role.as_str(),
            u.timestamp,
            u.text
        ])?;
        let id = tx.last_insert_rowid();
        ins_fts.execute(params![id, u.text])?;
        cjk.put(id, &u.text)?;
    }
    Ok(())
}

/// 认领检查:写入闸门(write_session_guarded / write_meta_only,在写事务里)与
/// is_key_claimed(读连接)共用
fn is_claimed(conn: &Connection, key: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM claimed_sessions WHERE key = ?1")?
        .query_row(params![key], |_| Ok(()))
        .optional()?
        .is_some())
}

/// 一条会话出库时留下数字的那一种:`hidden` = 用户在 Wake 里删除 / 隐藏的(记了墓碑),`at` =
/// 出库的时刻(epoch ms)
#[derive(Clone, Copy)]
struct Leaving {
    hidden: bool,
    at: i64,
}

/// 从库里删掉一条会话:派生行、标题索引与会话行本身。删除(remove_sessions)与认领
/// (`claim_key`)共用,墓碑由调用方决定。`leaving` 给了就把它的数字留下(`keep_numbers`),
/// 没给连数字一起清掉(`forget_numbers`)
fn delete_session_row(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    leaving: Option<Leaving>,
) -> Result<()> {
    match leaving {
        Some(leaving) => keep_numbers(tx, key, leaving)?,
        None => forget_numbers(tx, key)?,
    }
    clear_session_rows(tx, key)?;
    tx.execute("DELETE FROM titles_fts WHERE key = ?1", params![key])?;
    tx.execute("DELETE FROM sessions WHERE key = ?1", params![key])?;
    Ok(())
}

/// usage 表里一行各类 token 之和的 SQL 写法;`prefix` 是表别名带点(`"u."`),没有别名给空串
fn usage_sum(prefix: &str) -> String {
    [
        "input",
        "output",
        "cache_write_5m",
        "cache_write_1h",
        "cache_write",
        "cache_read",
        "unsplit",
    ]
    .map(|column| format!("{prefix}{column}"))
    .join(" + ")
}

/// 消息的时间 → 它所在那一格的 SQL 写法(同 `models::usage_slot`);`ts` 是时间那一列
fn slot_of(ts: &str) -> String {
    format!("CASE WHEN {ts} > 0 THEN {ts} - {ts} % {USAGE_SLOT_MS} ELSE 0 END")
}

/// 一条算数的提问(messages 行,别名 `m`):主线上的用户消息,且不在这个会话"从哪一刻起才是
/// 自己的"那条线之前(`own_from`:`stat_sessions` 带着的那一列,或直接连上的 usage_floors;
/// 没有线、没有时间的照算)。数提问的三处(`create_stat_prompts`、`year_activity`、
/// `keep_numbers`)共用——谓词一漂移,总数就会与分桶、与留下来的数悄悄不一致
const OWN_PROMPT: &str = "m.role = 'user' AND m.sidechain_id IS NULL
     AND (own_from IS NULL OR m.ts IS NULL OR m.ts <= 0 OR m.ts >= own_from)";

/// 会话出库、数字留下(表与规矩见 DDL 里 gone_sessions 的注释):会话行抄进 gone_sessions,每一格
/// 的主线提问数进 gone_prompts,usage 里的行原样留着。两种会话不留,连已有的数字一起清掉——
/// 别家目录里那份引擎转录会顶上来、自己带着数的:外壳产品的会话(`AgentId::engine_copy_returns`),
/// 以及有副本记在名下(claimed_sessions.original)、又不是用户隐藏的(隐藏的原件一直压着副本)。
/// 没入库的 key 什么都不做
fn keep_numbers(tx: &rusqlite::Transaction<'_>, key: &str, leaving: Leaving) -> Result<()> {
    let row: Option<(String, i64, String)> = tx
        .prepare_cached(
            "SELECT agent_id, COALESCE(created_at, 0), parent_key FROM sessions WHERE key = ?1",
        )?
        .query_row(params![key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((agent, created_at, parent_key)) = row else {
        return Ok(());
    };
    let agent = AgentId::from_str(&agent);
    let copy_returns = agent.is_some_and(AgentId::engine_copy_returns)
        || (!leaving.hidden
            && tx
                .prepare_cached("SELECT 1 FROM claimed_sessions WHERE original = ?1")?
                .exists(params![key])?);
    if copy_returns {
        return forget_numbers(tx, key);
    }
    tx.prepare_cached(
        "INSERT OR REPLACE INTO gone_sessions(key, agent_id, native_id, host, project_path,
           project_name, model, created_at, updated_at, spawned, file_path, gone_at, counted)
         SELECT key, agent_id, native_id, host, project_path, project_name, model, created_at,
                updated_at, spawned, file_path, ?2, 1
         FROM sessions WHERE key = ?1",
    )?
    .execute(params![key, leaving.at])?;
    tx.prepare_cached("DELETE FROM gone_prompts WHERE session_key = ?1")?
        .execute(params![key])?;
    tx.prepare_cached(&format!(
        "INSERT INTO gone_prompts(session_key, slot, n)
         SELECT m.session_key, {slot}, COUNT(*)
         FROM messages m LEFT JOIN usage_floors f ON f.session_key = m.session_key
         WHERE m.session_key = ?1 AND {OWN_PROMPT}
         GROUP BY 1, 2",
        slot = slot_of("m.ts")
    ))?
    .execute(params![key])?;
    // 同一棵树上还在的分支 / 分叉:这条会话的转录没了,它们会把开头复制来的那段展开——那段的
    // 调用与提问留在这条会话的数字里,记下各自从哪一刻起才是自己的。折着的分支的创建时间就是它
    // 自己说的第一句话;还没说过话的(创建时间不晚于树根)整份都是复制来的,从现在起才算。
    // 不是抄了这条会话的分支多记一条线也无妨:线画在它自己的第一句话上,什么都不会少算
    if agent.is_some_and(AgentId::branch_unfolds_without_source) {
        let root: Option<(String, i64)> = if parent_key.is_empty() {
            None
        } else {
            tx.prepare_cached("SELECT key, COALESCE(created_at, 0) FROM sessions WHERE key = ?1")?
                .query_row(params![parent_key], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
        };
        let (root, root_created) = root.unwrap_or_else(|| (key.to_string(), created_at));
        tx.prepare_cached(
            "INSERT INTO usage_floors(session_key, own_from)
             SELECT c.key, CASE WHEN c.created_at > ?3 THEN c.created_at ELSE ?4 END
             FROM sessions c
             WHERE c.parent_key = ?1 AND c.key <> ?2 AND c.spawned = 0
             ON CONFLICT(session_key) DO UPDATE SET own_from = max(own_from, excluded.own_from)",
        )?
        .execute(params![root, key, root_created, leaving.at])?;
    }
    Ok(())
}

/// 把一个 key 的数字清干净:用量明细、留下来的会话行与提问数、分支的那条线。会话行本身不在这里删
fn forget_numbers(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<()> {
    for sql in [
        "DELETE FROM usage WHERE session_key = ?1",
        "DELETE FROM gone_sessions WHERE key = ?1",
        "DELETE FROM gone_prompts WHERE session_key = ?1",
        "DELETE FROM usage_floors WHERE session_key = ?1",
    ] {
        tx.prepare_cached(sql)?.execute(params![key])?;
    }
    Ok(())
}

/// usage 表一行的键(主键里会话之后的部分):(格的起点, 模型, 快速模式, 提示长度档)
pub type UsageSlot = (i64, String, bool, u8);
/// usage 表的一行
pub type UsageRow = (UsageSlot, TokenKinds);

fn read_usage(conn: &Connection, key: &str) -> Result<Vec<UsageRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT slot, model, fast, tier, input, output, cache_write_5m, cache_write_1h,
                cache_write, cache_read, unsplit
         FROM usage WHERE session_key = ?1 ORDER BY slot, model, fast, tier",
    )?;
    let rows = stmt.query_map(params![key], |r| {
        Ok((
            (
                r.get(0)?,
                r.get(1)?,
                r.get::<_, i64>(2)? != 0,
                r.get::<_, u8>(3)?,
            ),
            TokenKinds {
                input: r.get(4)?,
                output: r.get(5)?,
                cache_write_5m: r.get(6)?,
                cache_write_1h: r.get(7)?,
                cache_write: r.get(8)?,
                cache_read: r.get(9)?,
                unsplit: r.get(10)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn write_usage(tx: &rusqlite::Transaction<'_>, key: &str, rows: &[UsageRow]) -> Result<()> {
    tx.prepare_cached("DELETE FROM usage WHERE session_key = ?1")?
        .execute(params![key])?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO usage(session_key, slot, model, fast, tier, input, output, cache_write_5m,
           cache_write_1h, cache_write, cache_read, unsplit)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
    )?;
    for ((slot, model, fast, tier), tokens) in rows {
        insert.execute(params![
            key,
            slot,
            model,
            *fast as i64,
            tier,
            tokens.input,
            tokens.output,
            tokens.cache_write_5m,
            tokens.cache_write_1h,
            tokens.cache_write,
            tokens.cache_read,
            tokens.unsplit,
        ])?;
    }
    Ok(())
}

/// 让一条会话在 usage 里的行与它的合计对上(会话行刚写好;`upsert_session` 收尾时调,所以每条
/// 写库路径都过这里)。`usage` 是这次解析出的明细:逐笔归到 (格, 模型, 快速模式, 提示长度档) 上
/// 相加,不记时间的落在会话开始那一格,不记模型的用会话的模型。`None` = 这条路径没有明细可写
/// (quick 阶段只有会话行):库里已有的行就当明细,比合计还多(合计变小了)就整组不要,随后的全量
/// 解析再换成明细。明细之外还差的那部分——来源另报的合计更大,或者这家根本不逐次记——补成一行
/// 分不出类别的,落在会话开始那一格。**各行之和恒等于 sessions.tokens_used**;写完对不上的只有
/// 一种:这是一条画了线的分支(usage_floors),线之前的调用不算它的,合计跟着改小。与库里已有的
/// 行一样就不写
fn replace_usage(
    tx: &rusqlite::Transaction<'_>,
    meta: &SessionMeta,
    usage: Option<&[UsageEvent]>,
) -> Result<()> {
    let reported = meta.tokens_used.unwrap_or(0);
    let stored = read_usage(tx, &meta.key)?;
    let floor: Option<i64> = tx
        .prepare_cached("SELECT own_from FROM usage_floors WHERE session_key = ?1")?
        .query_row(params![meta.key], |r| r.get(0))
        .optional()?;
    // 画了线的分支展开以后,创建时间退回到复制来的那段开头(原会话的):不带时间的用量落在它
    // 自己的起点(那条线)上,不然整笔会挪到原会话开始的那一天(Droid 的分叉只有会话级合计)
    let start = usage_slot(floor.map_or(meta.created_at, |own| own.max(meta.created_at)));
    let session_model = meta.model.as_deref().unwrap_or_default();
    let mut rows: std::collections::BTreeMap<UsageSlot, TokenKinds> = Default::default();
    let (mut counted, mut copied) = (0i64, 0i64);
    if let Some(usage) = usage {
        for event in usage {
            let tokens = event.tokens.total();
            if tokens <= 0 {
                continue;
            }
            if floor
                .zip(event.timestamp)
                .is_some_and(|(floor, at)| at < floor)
            {
                copied = copied.saturating_add(tokens);
                continue;
            }
            counted = counted.saturating_add(tokens);
            let slot = event.timestamp.map_or(start, usage_slot);
            let model = event.model.as_deref().unwrap_or(session_model);
            rows.entry((slot, model.to_string(), event.fast, event.tier))
                .or_default()
                .add(&event.tokens);
        }
    } else {
        let have = stored
            .iter()
            .fold(0i64, |sum, (_, tokens)| sum.saturating_add(tokens.total()));
        if have <= reported {
            counted = have;
            rows = stored.iter().cloned().collect();
        }
    }
    let rest = reported
        .saturating_sub(copied)
        .saturating_sub(counted)
        .max(0);
    if rest > 0 {
        rows.entry((start, session_model.to_string(), false, 0))
            .or_default()
            .unsplit += rest;
    }
    let total = counted.saturating_add(rest);
    if total != reported {
        tx.prepare_cached("UPDATE sessions SET tokens_used = ?2 WHERE key = ?1")?
            .execute(params![meta.key, (total > 0).then_some(total)])?;
    }
    let rows: Vec<UsageRow> = rows.into_iter().collect();
    if stored != rows {
        write_usage(tx, &meta.key, &rows)?;
    }
    Ok(())
}

/// 把一个会话记成认领、删掉已入库的那一行(同一事务):外壳列出的替身 `original` 为空(按认领方
/// 整组替换),引擎认出的副本记着原件。返回删没删掉行
fn claim_key(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    claimant: &str,
    original: &str,
) -> Result<bool> {
    tx.prepare_cached(
        "INSERT OR IGNORE INTO claimed_sessions(key, claimant, original) VALUES (?1, ?2, ?3)",
    )?
    .execute(params![key, claimant, original])?;
    // 没入库的不删:titles_fts 按 key 删是整表扫描。数字不留:这段对话由认领它的那一条数着,
    // 它早先"转录没了、数字留着"的那份也一并清掉
    let indexed = is_indexed(tx, key)?;
    if indexed {
        delete_session_row(tx, key, None)?;
    } else {
        forget_numbers(tx, key)?;
    }
    Ok(indexed)
}

/// 引擎认出的副本:认领方是原件那一家(key 的第一段)
fn claim_copy(tx: &rusqlite::Transaction<'_>, key: &str, original: &str) -> Result<bool> {
    let claimant = original.split(':').next().unwrap_or_default();
    claim_key(tx, key, claimant, original)
}

fn is_indexed(conn: &Connection, key: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM sessions WHERE key = ?1")?
        .exists(params![key])?)
}

/// 引擎认出的副本的原件算不算"在":在索引里,或被用户在 Wake 里隐藏了(墓碑按 key 记着)——
/// 隐藏原件是不想再看到这段对话,不能让它换成副本的身份回来。`sync_linked_claims` 的
/// STALE / DUE 是同一个判据的 SQL 写法
fn original_present(conn: &Connection, key: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE key = ?1)
                 OR EXISTS (SELECT 1 FROM tombstones WHERE key = ?1)",
        )?
        .query_row(params![key], |r| r.get(0))?)
}

/// write_session / write_session_guarded 共用的事务内核
fn write_session_tx(
    tx: &rusqlite::Transaction<'_>,
    meta: &SessionMeta,
    file_mtime: i64,
    units: &[IndexUnit],
    lookups: &[WakeLookup],
    usage: &[UsageEvent],
) -> Result<()> {
    upsert_session(tx, meta, file_mtime, Some(usage))?;
    replace_units(tx, &meta.key, units)?;
    // Wake 调用记录与 messages 同事务、同 key 删插(行数很少,整份重写);quick 路径
    // (write_meta_only)不经这里,所以不会把记录冲掉。绝大多数会话一次都没有,别为它
    // 白取一次插入语句
    tx.prepare_cached("DELETE FROM wake_lookups WHERE session_key = ?1")?
        .execute(params![meta.key])?;
    if !lookups.is_empty() {
        let mut ins_lookup = tx.prepare_cached(
            "INSERT INTO wake_lookups(session_key, seq, ts, channel, tool) VALUES (?1,?2,?3,?4,?5)",
        )?;
        for l in lookups {
            ins_lookup.execute(params![
                meta.key,
                l.seq,
                l.timestamp,
                l.channel.as_str(),
                l.tool
            ])?;
        }
    }
    Ok(())
}

/// 会话行的**唯一写点**(全量、增量、quick 三条路都经这里)。`usage` 是这次解析出的用量明细,
/// quick 路径没有就给 None;会话行写完随手把 usage 里的行对上(`replace_usage`)——合计只在这里写,
/// "各行之和 = 合计"也就只在这里守
fn upsert_session(
    tx: &rusqlite::Transaction<'_>,
    m: &SessionMeta,
    file_mtime: i64,
    usage: Option<&[UsageEvent]>,
) -> Result<()> {
    // 这个 key 又在了(放回原处、取消隐藏、位置加回来):它"转录没了"时留下的会话行与提问数作废,
    // usage 里的行在下面收尾时换成新的——同一个 key 不会算两遍
    tx.prepare_cached("DELETE FROM gone_sessions WHERE key = ?1")?
        .execute(params![m.key])?;
    tx.prepare_cached("DELETE FROM gone_prompts WHERE session_key = ?1")?
        .execute(params![m.key])?;
    // titles_fts 与 sessions.title 同步的**唯一写点**:全量、增量、quick(write_meta_only)
    // 三条路都经这里,标题一改索引即跟上。按 key 删再插(UNINDEXED 列的 DELETE 是
    // 整表扫,几千行也就微秒级),空标题不入索引
    tx.execute("DELETE FROM titles_fts WHERE key = ?1", params![m.key])?;
    if !m.title.is_empty() {
        tx.execute(
            "INSERT INTO titles_fts(key, title) VALUES (?1, ?2)",
            params![m.key, m.title],
        )?;
    }
    tx.execute(
        "INSERT INTO sessions(key, agent_id, native_id, title, project_path, project_name,
           git_branch, created_at, updated_at, message_count, tokens_used, model, source,
           archived, file_path, file_size, file_mtime, unknown_lines, host, spawned)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,0,?18,?19)
         ON CONFLICT(key) DO UPDATE SET
           title=excluded.title, project_path=excluded.project_path,
           project_name=excluded.project_name, git_branch=excluded.git_branch,
           created_at=excluded.created_at, updated_at=excluded.updated_at,
           message_count=excluded.message_count, tokens_used=excluded.tokens_used,
           model=excluded.model, source=excluded.source, archived=excluded.archived,
           file_path=excluded.file_path, file_size=excluded.file_size,
           file_mtime=excluded.file_mtime, host=excluded.host, spawned=excluded.spawned",
        params![
            m.key,
            m.agent.as_str(),
            m.id,
            m.title,
            m.project_path,
            m.project_name,
            m.git_branch,
            m.created_at,
            m.updated_at,
            m.message_count,
            m.tokens_used,
            m.model,
            m.source,
            m.archived as i64,
            m.file_path,
            m.size_bytes,
            file_mtime,
            m.host,
            m.spawned as i64,
        ],
    )?;
    replace_usage(tx, m, usage)
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// 检索词按能走哪个索引分组(issue #79)。trigram 的 FTS 表对不到 3 个字符的词 MATCH 不出东西:
/// 三字及以上的走它;恰好两个中日韩字符的走正文的两字组表(`messages_cjk`,`bigrams` 为假时——
/// 标题、记忆没有这张表,或它眼下用不了——归进 `short`);剩下的单字、`js` 这类两个字符的词只能
/// 逐条 LIKE。有能走索引的词时由它取候选、按它的 bm25 排,其余的词在候选里过滤;一个都没有才
/// 整条退回按时间的 LIKE 扫描
#[derive(Default)]
struct Terms<'a> {
    trigram: Vec<&'a str>,
    bigram: Vec<&'a str>,
    short: Vec<&'a str>,
}

impl<'a> Terms<'a> {
    fn split(segs: &[&'a str], bigrams: bool) -> Self {
        let mut terms = Terms::default();
        for &seg in segs {
            if seg.chars().count() >= 3 {
                terms.trigram.push(seg);
            } else if bigrams && cjk_pairs(seg).next() == Some(seg) {
                // 整个词就是一对相连的中日韩字符:两字组表里的一个词
                terms.bigram.push(seg);
            } else {
                terms.short.push(seg);
            }
        }
        terms
    }

    /// 一个能走索引的词都没有:整条退回 LIKE 扫描
    fn unindexed(&self) -> bool {
        self.trigram.is_empty() && self.bigram.is_empty()
    }
}

/// 两字组表收的字符:汉字(含扩展区、兼容区)、假名、谚文——词与词之间不空格,两个字就是一个常用词。
/// 只认字母类(假名区里的 `・` 是标点,unicode61 也拿它当分隔)
fn is_cjk(c: char) -> bool {
    matches!(
        u32::from(c),
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
            | 0x20000..=0x323AF
    ) && c.is_alphabetic()
}

/// 文本里每一对相连的中日韩字符,相互重叠(`部署脚本` → 部署、署脚、脚本),切的是原文。两字组表
/// 怎么切只有这一处:写入(`cjk_bigrams`)、删行前的判断(`CjkRows::forget`)与查询分组(两字词
/// 恰好是一对)都从它取
fn cjk_pairs(text: &str) -> impl Iterator<Item = &str> {
    // 上一个字符是中日韩字符时,它在原文里的起点
    let mut prev: Option<usize> = None;
    text.char_indices().filter_map(move |(i, c)| {
        if !is_cjk(c) {
            prev = None;
            return None;
        }
        let pair = prev.map(|p| &text[p..i + c.len_utf8()]);
        prev = Some(i);
        pair
    })
}

/// 两字组表里一行的文本:`cjk_pairs` 用空格隔开(分词器按空格切出的一个词就是一个两字组),别的
/// 字符都丢掉。没有两个相连的中日韩字符给 None:这一行不进两字组表
fn cjk_bigrams(text: &str) -> Option<String> {
    let mut out = String::new();
    for pair in cjk_pairs(text) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(pair);
    }
    (!out.is_empty()).then_some(out)
}

/// 两字组表一条消息的增删,`replace_units` 与 `Store::backfill_cjk` 共用。表不存内容,删一行只认
/// rowid;同一个 rowid 再插一次 SQLite 不报错,旧词却留在索引里——所以写之前,这个 rowid 要么从没
/// 进过表,要么先 `forget` 过
struct CjkRows<'c> {
    del: rusqlite::CachedStatement<'c>,
    ins: rusqlite::CachedStatement<'c>,
}

impl<'c> CjkRows<'c> {
    fn new(conn: &'c Connection) -> rusqlite::Result<Self> {
        Ok(Self {
            del: conn.prepare_cached("DELETE FROM messages_cjk WHERE rowid = ?1")?,
            ins: conn.prepare_cached("INSERT INTO messages_cjk(rowid, text) VALUES (?1, ?2)")?,
        })
    }

    /// 删掉一条消息的两字组。`text` 是它入库时的正文:没有一对相连中日韩字符的从没进过表,不删——
    /// 先看一眼比删一个不在表里的 rowid 便宜好几倍
    fn forget(&mut self, id: i64, text: &str) -> rusqlite::Result<()> {
        if cjk_pairs(text).next().is_some() {
            self.del.execute(params![id])?;
        }
        Ok(())
    }

    /// 写入一条消息的两字组(没有两字组的不写)
    fn put(&mut self, id: i64, text: &str) -> rusqlite::Result<()> {
        if let Some(bigrams) = cjk_bigrams(text) {
            self.ins.execute(params![id, bigrams])?;
        }
        Ok(())
    }
}

/// 两字组表能不能用:库里记的切法版本与这个二进制的一样(老库在新版 GUI 开过之前没有这张表、也
/// 没有版本记录;只读的 MCP / CLI 不建表),也补齐了(补齐之前表里只有之后写入的行)。不能用时
/// 两字词照旧逐条 LIKE
fn cjk_index_ready(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM schema_meta WHERE key = 'cjk_format' AND value = ?1)
            AND NOT EXISTS(SELECT 1 FROM schema_meta WHERE key = 'cjk_backfill')",
    )?
    .query_row(params![CJK_FORMAT], |r| r.get(0))
}

/// FTS5 的 MATCH 表达式:每个词项加引号(内部引号翻倍)、AND 连接。各 FTS 表共用,
/// 转义规则只此一处
fn fts_match_expr(segs: &[&str]) -> String {
    segs.iter()
        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// 逐条 LIKE 的条件与参数,写成接在 WHERE 后面的 ` AND …`(与 `memory_filter` 等筛选片段同形;
/// 没有词给空串):每个词对每一列各一个 `LIKE ? ESCAPE '\'`,列之间 OR、词之间 AND。有能走索引的
/// 词时它在候选里过滤剩下的短词,一个都没有时它就是整条查询的条件(接在 `WHERE 1 = 1` 后面)。
/// 正文、标题、记忆三处共用
fn like_filter(cols: &[&str], terms: &[&str]) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let per_term = cols
        .iter()
        .map(|c| format!("{c} LIKE ? ESCAPE '\\'"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let per_term = if cols.len() > 1 {
        format!("({per_term})")
    } else {
        per_term
    };
    let sql = terms.iter().map(|_| format!(" AND {per_term}")).collect();
    let args = terms
        .iter()
        .flat_map(|t| std::iter::repeat_n(format!("%{}%", escape_like(t)), cols.len()))
        .map(|pat| Box::new(pat) as Box<dyn rusqlite::ToSql>)
        .collect();
    (sql, args)
}

/// 按项目汇总会话(`insights` 的两份项目表):一条 (项目, agent) 分组的查询,在 Rust 里并成每个项目
/// 一项——数量、最近活动、各 agent 几条(多到少,平局按名字)。`wheres` 是对 `sessions s` 的谓词
fn project_activity(
    conn: &rusqlite::Connection,
    wheres: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<crate::models::ProjectActivity>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT s.project_path, MAX(s.project_name), s.agent_id, COUNT(*), MAX(s.updated_at)
         FROM sessions s WHERE {wheres}
         GROUP BY s.project_path, s.agent_id"
    ))?;
    let rows = stmt.query_map(args, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<i64>>(4)?.unwrap_or(0),
        ))
    })?;
    let mut by_path: HashMap<String, crate::models::ProjectActivity> = HashMap::new();
    for row in rows {
        let (path, name, agent, n, last) = row?;
        let entry = by_path
            .entry(path.clone())
            .or_insert_with(|| crate::models::ProjectActivity {
                path,
                ..Default::default()
            });
        if entry.name.is_empty() {
            entry.name = name;
        }
        entry.sessions += n;
        entry.last_active = entry.last_active.max(last);
        entry.agents.push((agent, n));
    }
    let mut out: Vec<_> = by_path.into_values().collect();
    for p in &mut out {
        p.agents
            .sort_by(|(a_name, a), (b_name, b)| b.cmp(a).then_with(|| a_name.cmp(b_name)));
    }
    out.sort_by(|a, b| {
        b.last_active
            .cmp(&a.last_active)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(out)
}

/// 会话数与提问数只算用户自己开的会话:agent 派出去的子会话(子代理、工作流里的一步)
/// 不算一场会话,它开头那句"用户消息"是派活的 agent 写的,也不算提问(会话内部的
/// sidechain 本来就不算);token 照常全算,那是模型实际花掉的(2026-10-12)。Insights 与
/// 年度总结共用
const OWN_SESSION: &str = "s.spawned = 0";
/// 同一会话在几台 host 上的镜像按什么认成一份(窗口函数的 PARTITION BY,见 `create_stat_sessions`)
const SAME_SESSION: &str =
    "agent_id, native_id, created_at, CASE WHEN created_at > 0 THEN '' ELSE key END";
/// 在统计用的私有连接上建两张临时表(Insights 与年度总结共用):
/// - `stat_sessions`:统计数的那批会话——还在索引里的(`live = 1`),加上转录没了、数字还留着、
///   路径仍在启用的位置底下的(gone_sessions 里 counted 的,`live = 0`;`with_gone` 为假时不加,
///   给没有那张表的老库用);
/// - `canonical_sessions`:其中还在索引里的那些的 key。
///
/// 同一会话在多台 host 上各有一份镜像时(两个远程 host 指向同一台机器,或本地与远程都有)只留
/// 一份——按 (agent, native_id, created_at) 认同一会话(native_id 单独不够:Hermes 的 id 是小整数,
/// 两台机器的 1 号会话不是同一个;created_at 出自文件内容,同 id 同起点即同一会话;没有
/// created_at 的不合并),还在索引里的优先,再取更新时间最新的那份(最完整),平局按 host 名
/// (本地 '' 最小)。scanner 层有意保留全部副本(不变量 8⑦:各机续跑会分叉),只是统计口径不能把
/// 一份对话数两遍(2026-09-14,0.4.0 遗留)。算一次放临时表:内联成子查询的话每条语句会各排一遍序。
/// **归档了的也算**(用户 2026-12-25 定:数的是真用过的;归档只管列表里看不看得见)
fn create_stat_sessions(conn: &Connection, with_gone: bool) -> Result<()> {
    const COLUMNS: &str = "key, agent_id, native_id, host, project_path, project_name, model,
                           created_at, updated_at, spawned";
    let (gone, own_from) = if with_gone {
        (
            format!(
                " UNION ALL SELECT {COLUMNS}, 0 FROM gone_sessions g
                  WHERE g.counted = 1 AND NOT EXISTS (SELECT 1 FROM sessions t WHERE t.key = g.key)"
            ),
            "(SELECT f.own_from FROM usage_floors f WHERE f.session_key = key)",
        )
    } else {
        (String::new(), "NULL")
    };
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE stat_sessions AS
         SELECT key, agent_id, project_path, project_name, model, created_at, updated_at,
                spawned, live, {own_from} AS own_from
         FROM (
             SELECT *, ROW_NUMBER() OVER (
                 PARTITION BY {SAME_SESSION}
                 ORDER BY live DESC, updated_at DESC, host) AS rn
             FROM (SELECT {COLUMNS}, 1 AS live FROM sessions{gone})) WHERE rn = 1;
         CREATE INDEX temp.stat_sessions_key ON stat_sessions(key);
         CREATE TEMP TABLE canonical_sessions AS SELECT key FROM stat_sessions WHERE live = 1;"
    ))?;
    Ok(())
}

/// 在同一个连接上建临时表 `stat_prompts`(session_key, slot, n):`stat_sessions` 里每个用户自己
/// 开的会话、每一格(15 分钟,`models::USAGE_SLOT_MS`;0 = 没有时间)里的主线提问数。还在索引里
/// 的现数 messages(分支不算它那条线之前、从原会话复制来的,见 usage_floors),转录没了的用出库
/// 时留下的 gone_prompts。messages 整表只扫这一遍
fn create_stat_prompts(conn: &Connection) -> Result<()> {
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE stat_prompts AS
         SELECT m.session_key AS session_key, {slot} AS slot, COUNT(*) AS n
         FROM messages m JOIN stat_sessions s ON s.key = m.session_key
         WHERE {OWN_PROMPT} AND s.live = 1 AND {OWN_SESSION}
         GROUP BY 1, 2
         UNION ALL
         SELECT p.session_key, p.slot, p.n
         FROM gone_prompts p JOIN stat_sessions s ON s.key = p.session_key
         WHERE s.live = 0 AND {OWN_SESSION}",
        slot = slot_of("m.ts")
    ))?;
    Ok(())
}

/// (current, longest) 连续活跃天数。`daily` 须按日期升序(insights 的
/// SQL 保证)。current 从 today 往回数;今天尚无活动时允许从昨天起算
/// (GitHub 惯例:一天没结束不清零),更早断档即为 0。
pub(crate) fn compute_streaks(
    daily: &[(chrono::NaiveDate, i64)],
    today: chrono::NaiveDate,
) -> (i64, i64) {
    let mut longest = 0i64;
    let mut run = 0i64;
    let mut prev: Option<chrono::NaiveDate> = None;
    for &(d, _) in daily {
        run = match prev {
            Some(p) if (d - p).num_days() == 1 => run + 1,
            _ => 1,
        };
        longest = longest.max(run);
        prev = Some(d);
    }
    let current = match prev {
        Some(last) if (today - last).num_days() <= 1 => run,
        _ => 0,
    };
    (current, longest)
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 放回识别里"同一份文件"的唯一定义:文件本身的大小与修改时间(废纸篓的移入与放回都是
/// 改名,两样都不变)。删除前(`cleanup::trash_sessions`)与重新出现时(scanner
/// `path_tombstoned`)都用它——
/// 不拿索引里的 file_size / file_mtime:那是 adapter 的变更戳,有的把边车、同根文件数
/// 算了进去,文件没动它也会变。不是普通文件给 None
pub fn put_back_fingerprint(path: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some((
        meta.len() as i64,
        crate::adapters::parse_utils::mtime_ms(&meta),
    ))
}

/// `--db` 给了就用它,否则取 GUI 那份。调用点一律**惰性**求值:
/// `default_db_path` 首次调用会把旧 vibex 库拷过来,`--help` 不该触发它
pub fn path_or_default(db: Option<&Path>) -> PathBuf {
    db.map(Path::to_path_buf).unwrap_or_else(default_db_path)
}

/// 索引库路径:macOS 为 ~/Library/Application Support/wake,Linux 为
/// ~/.local/share/wake,Windows 为 %LOCALAPPDATA%\wake
/// (从旧 vibex 路径一次性迁移,保留收藏等 user_data)。
pub fn default_db_path() -> PathBuf {
    let db = default_db_file();
    if !db.exists() {
        let old = data_dir().join("vibex");
        if old.join("vibex-rs.db").exists() {
            if let Some(dir) = db.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            for suffix in ["", "-wal", "-shm"] {
                let src = old.join(format!("vibex-rs.db{suffix}"));
                if src.exists() {
                    let _ = std::fs::copy(&src, db.with_file_name(format!("wake.db{suffix}")));
                }
            }
        }
    }
    db
}

/// 默认位置上还没有索引。只看不写,不像 `default_db_path` 会顺手把旧 vibex 库拷过来
pub fn no_default_index() -> bool {
    matches!(default_db_file().try_exists(), Ok(false))
}

fn default_db_file() -> PathBuf {
    data_dir().join("wake").join("wake.db")
}

/// Windows 取 data_local_dir 而非 data_dir:后者是漫游 %APPDATA%,而本库
/// 开 WAL——WAL 要 -shm 共享内存映射,重定向到网络盘的漫游目录上根本打不开
/// (域环境 Folder Redirection 是标配),Wake 会在启动即致命退出;何况这是
/// 可随时重建的索引,几百 MB 跟着登录/注销来回同步纯属浪费(2026-08-25 review)
fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let data = dirs::data_local_dir();
    #[cfg(not(target_os = "windows"))]
    let data = dirs::data_dir();
    data.unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_bigrams_cover_every_pair_and_drop_everything_else() {
        assert_eq!(cjk_bigrams("部署脚本").as_deref(), Some("部署 署脚 脚本"));
        // 中日韩字符之外的都断开:单个的字不成对
        assert_eq!(cjk_bigrams("用 docker 部署").as_deref(), Some("部署"));
        assert_eq!(cjk_bigrams("ログ設定").as_deref(), Some("ログ グ設 設定"));
        assert_eq!(cjk_bigrams("로그인").as_deref(), Some("로그 그인"));
        // `・` 在假名区里但是标点
        assert_eq!(cjk_bigrams("コー・ヒー").as_deref(), Some("コー ヒー"));
        assert_eq!(cjk_bigrams("a 字 b"), None);
        assert_eq!(cjk_bigrams("plain text"), None);
    }

    #[test]
    fn a_counts_only_index_never_holds_what_was_said() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wake.db");
        let store = Store::create_counts_only(&path).unwrap();
        let meta = SessionMeta {
            host: String::new(),
            key: "claude-code:1".into(),
            id: "1".into(),
            agent: AgentId::ClaudeCode,
            title: "Title".into(),
            project_path: "/tmp/demo".into(),
            project_name: "demo".into(),
            file_path: "/tmp/demo/1.jsonl".into(),
            created_at: 1,
            updated_at: 2,
            message_count: 1,
            size_bytes: 1,
            git_branch: None,
            model: None,
            tokens_used: None,
            archived: false,
            source: None,
            spawned: false,
            favorite: false,
            pinned: false,
        };
        let unit = IndexUnit {
            seq: 0,
            sidechain_id: Some("side".into()),
            role: Role::User,
            timestamp: Some(7),
            text: "zanzibar".into(),
        };
        store
            .write_session_guarded(&meta, 1, &[unit], &[], &[], &|_| 0, None, None)
            .unwrap();
        let row: (String, i64, String, String) = store
            .read
            .lock()
            .unwrap()
            .query_row(
                "SELECT role, ts, sidechain_id, text FROM messages",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(row, ("user".into(), 7, "side".into(), String::new()));
        // 标题也不存:quick 那条路同样
        store.write_meta_only(&[(meta, 1)]).unwrap();
        let titles: (String, i64) = store
            .read
            .lock()
            .unwrap()
            .query_row(
                "SELECT (SELECT title FROM sessions), (SELECT COUNT(*) FROM titles_fts)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(titles, (String::new(), 0));
        // 已有的库不能换成这一种
        assert!(Store::create_counts_only(&path).is_err());
    }

    #[test]
    fn terms_go_to_the_index_that_can_answer_them() {
        let t = Terms::split(&["docker", "部署", "js", "锁", "ログ", "a部"], true);
        assert_eq!(t.trigram, ["docker"]);
        assert_eq!(t.bigram, ["部署", "ログ"]);
        assert_eq!(t.short, ["js", "锁", "a部"]);
        // 没有两字组表(标题、记忆,或还没补齐)时两字词只能 LIKE
        let t = Terms::split(&["部署", "js"], false);
        assert!(t.unindexed());
        assert_eq!(t.short, ["部署", "js"]);
    }
}
