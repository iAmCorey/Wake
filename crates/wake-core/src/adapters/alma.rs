//! Alma(yetone 的桌面 AI agent 应用,闭源免费,macOS / Windows / Linux;issue #93)。2026-12-14
//! 在用户本机装的 0.4.2687 上跑真实会话核过格式(普通对话、重新生成、编辑提问、从消息分出新线程、
//! Codex 派子代理、发图片、重启后接着聊),另对照了包内 `alma-server/lib/server.mjs`。
//!
//! 会话全在 Electron userData 下的 `chat_threads.db`:macOS `~/Library/Application Support/alma`,
//! Windows `%APPDATA%\alma`,Linux `~/.config/alma`(后两者照 Alma 文档写的设置目录推,未经真机);
//! Settings → Data 换过位置的用 Session locations。同一个库里还有 providers(API key)、secrets、
//! MCP 的 OAuth token、邮箱账号、屏幕活动的 OCR——只读 chat_threads / chat_messages / workspaces /
//! usage_records 四张表,也不做远程同步(`remote::NOT_SYNCED`)。Alma 的版本号是构建号、更新很勤,
//! 后加的列一律先探(`AlmaSchema`),缺了给默认值。
//!
//! - 线程 `chat_threads`:`title` 没起名时是 "New Chat";`model` 是 `<提供方>:<模型>`
//!   (`codex-acp:gpt-6.3-astra`),显示冒号后面那段;`metadata` JSON 里的 `activePath` 是当前
//!   显示那一支的消息 id——编辑与重新生成在消息树上分叉,同一个 `slot_id` 下是同一位置的几个版本;
//!   没有 `activePath` 就按时间全列(Alma 自己也这么退)。`is_incognito` 的不列;删掉的线程整条
//!   挪进 `thread_trash`,本来就不在这张表里。
//! - 消息 `chat_messages`:id 是 `<线程>--<消息>`,`message` 是 AI SDK 的 UIMessage
//!   (`{id, role, parts}`:text / reasoning / `tool-<名字>` / `dynamic-tool` / file / step-start…);
//!   `parent_tool_call_id` 非空的是 Alma 自己的 Task 子代理的消息,不在主线上(没有真实样本,先不拆
//!   成子会话)。
//! - token:当前显示那一支上各条消息在 `usage_records` 里的 `total_tokens` 之和(Devin 同口径,
//!   重新生成换下来的那一版不算);分支复制过来的消息没有用量行,不会算两遍。
//! - 从消息分出的线程(`metadata.branchOf` / `parent_thread_id`):原线程到分叉点的消息被复制成
//!   新消息(新 id、新时间),复制的那几条 metadata 里带着指回原线程的 `slotId`——原线程还在时开头
//!   这一段折成一条,原线程在 Alma 里删了就照原样列出(那段话只剩这一份)。分支挂在原线程下面,删
//!   原线程不带上它(`child_outlives_parent`)。
//! - agent 自己开的线程标 spawned(Insights 不算):后台转交的任务与处理收到的消息
//!   (`metadata.personalRun`,记了父线程就挂上去)、定时任务(标题以 "⏰ Cron:" 开头——Alma 自己
//!   导出线程时也按这个前缀认)。
//! - 项目 = 工作区路径;Alma 每次对话单建的目录(`is_session`,在 `~/Documents/Alma/<日期>/` 下)、
//!   临时工作区、远程工作区、Alma 数据目录里的内置 Default 都不算项目。
//! - 图片是 `file` part:`url` 指向本机 Alma 服务 `http://localhost:<端口>/api/gallery/cache/<名>` 的读
//!   `<数据目录>/gallery_cache/<名>`,`data:` 的直接解,别的留 `[image]` 占位。
//!
//! 没有续会话的命令;macOS 上 Open In 用 `alma://thread/<id>` 深链(services/terminal)。用 ACP 跑
//! Codex 时 Codex 自己也写一份 rollout,一个线程还会对应好几份(重启、分支后新开):Alma 塞进每轮的
//! 上下文里写着线程 id,Codex 解析时据此记下它是哪个 Alma 线程的副本(`ParsedSession::copy_of`,
//! 认法在 `parse_utils::shell_context`,只认 ACP 起的 rollout、不算 Codex 派出的子线程),那个线程
//! 在索引里、或在 Wake 里隐藏了时,扫描把副本藏到它后面(不变量 9)。
use super::parse_utils::*;
use super::sqlite_ro::{
    db_cache_stamp, has_table, open_sqlite_ro, split_virtual_path, strip_virtual_path,
    table_columns, virtual_path, SqliteRo,
};
use super::AgentAdapter;
use crate::models::*;
use anyhow::{anyhow, Result};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 会话与正文的唯一来源,在 Alma 的数据目录里
const DB_NAME: &str = "chat_threads.db";
/// 用户发的图片缓存在数据目录的这个子目录里,消息里的 url 指向本机服务的这条路由
const GALLERY_DIR: &str = "gallery_cache";
const GALLERY_ROUTE: &str = "/api/gallery/cache/";
/// 定时任务每次运行开的线程,标题以它开头(Alma 的 ThreadArchiver 也按 `'⏰ Cron:%'` 认)
const CRON_TITLE: &str = "⏰ Cron:";
/// 还没起名的线程的标题
const PLACEHOLDER_TITLE: &str = "New Chat";

pub struct AlmaAdapter {
    db: PathBuf,
    /// 枚举查询要聚合全部消息,按库(含 -wal)戳缓存一轮扫描内的重复调用;Arc——列会话、父子关系、
    /// 删除计划都来取,不整份复制
    rows_cache: MtimeCache<Arc<Vec<AlmaRow>>>,
}

#[derive(Clone)]
struct AlmaRow {
    id: String,
    title: String,
    /// `<提供方>:<模型>` 原样
    model: String,
    created_ms: i64,
    updated_ms: i64,
    /// 已按工作区种类裁决过:不算项目的给空
    project: String,
    parent: Option<String>,
    meta: ThreadMeta,
    /// 分支 / 后台运行的原线程(`source`)还在 Alma 的线程表里。分支开头复制来的那段只在它在时折叠:
    /// 原线程删了(挪进 thread_trash),那段话就只剩分支里这一份
    source_present: bool,
    /// 下面三项只在枚举时算(单线程取行时给 0):最晚的消息更新时间、正文字节数,以及 usage_records
    /// 里这个线程的行数与 token 合计。枚举只出有消息的线程
    messages_updated_ms: i64,
    content_len: i64,
    usage: (i64, i64),
}

/// 线程 metadata 里用得上的几样
#[derive(Clone, Default)]
struct ThreadMeta {
    active_path: Vec<String>,
    branch_of: Option<String>,
    /// `personalRun.kind`(dispatch、inbound……):agent 自己开的线程
    run_kind: Option<String>,
}

impl ThreadMeta {
    fn parse(raw: &str) -> Self {
        let Ok(v) = serde_json::from_str::<Value>(raw) else {
            return Self::default();
        };
        Self {
            active_path: v
                .get("activePath")
                .and_then(Value::as_array)
                .map(|ids| {
                    ids.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default(),
            branch_of: optional_string(v.get("branchOf")),
            run_kind: v
                .get("personalRun")
                .filter(|r| r.is_object())
                .map(|run| optional_string(run.get("kind")).unwrap_or_else(|| "run".to_string())),
        }
    }
}

impl AlmaRow {
    /// agent 自己开的线程的来由:定时任务写 cron,后台运行写它的种类;用户自己开的给 None
    fn origin(&self) -> Option<String> {
        if self.title.starts_with(CRON_TITLE) {
            Some("cron".to_string())
        } else {
            self.meta.run_kind.clone()
        }
    }

    /// 分支(`branchOf`)或后台运行(`parent_thread_id`)的原线程
    fn source(&self) -> Option<&str> {
        self.meta.branch_of.as_deref().or(self.parent.as_deref())
    }

    /// 列表的变更戳:最晚的一次写入,加上解析要用、却动不了这个时间的几样——切换显示的版本、改名、
    /// 分支与后台运行的标记只改线程行的 metadata / title(Alma 写 metadata 时还跳过 updated_at),
    /// 用量另记在 usage_records、可能比消息晚写或被改正,原线程删掉不碰分支这一行。这几样并进
    /// size(`sidecar_fingerprint`)
    fn stamp(&self) -> (i64, i64) {
        let path = self.meta.active_path.join(",");
        let usage = format!("{}:{}", self.usage.0, self.usage.1);
        let fingerprint = sidecar_fingerprint(&[
            &self.title,
            &path,
            &self.project,
            &self.model,
            self.parent.as_deref().unwrap_or_default(),
            self.meta.branch_of.as_deref().unwrap_or_default(),
            self.meta.run_kind.as_deref().unwrap_or_default(),
            if self.source_present { "1" } else { "0" },
            &usage,
        ]);
        (
            self.updated_ms.max(self.messages_updated_ms),
            self.content_len + fingerprint,
        )
    }
}

/// 后来加的列各自在不在(老库照样能读)
#[derive(Clone, Copy)]
struct AlmaSchema {
    incognito: bool,
    parent: bool,
    workspaces: bool,
    ws_session: bool,
    ws_temporary: bool,
    ws_remote: bool,
    sub_messages: bool,
    usage: bool,
    /// usage_records 里按类别分开的那几列与模型、时间各自在不在(`USAGE_DETAIL` 的顺序;后加
    /// 的列,老库可能只有其中几列——在的照用,不因为缺一列就连模型和时间一起不要)
    usage_detail: [bool; 6],
}

/// usage_records 里一次调用的明细列与它缺席时的取值:模型、时间、输入(含缓存读写)、输出、
/// 缓存写入、缓存读取——`query_usage` 按这个顺序读
const USAGE_DETAIL: [(&str, &str); 6] = [
    ("model", "''"),
    ("timestamp", "''"),
    ("input_tokens", "0"),
    ("output_tokens", "0"),
    ("cache_write_input_tokens", "0"),
    ("cached_input_tokens", "0"),
];

impl AlmaSchema {
    fn probe(conn: &Connection) -> Self {
        let threads = table_columns(conn, "chat_threads");
        let messages = table_columns(conn, "chat_messages");
        let workspaces = table_columns(conn, "workspaces");
        let usage = table_columns(conn, "usage_records");
        let has_workspaces = threads.contains("workspace_id") && workspaces.contains("path");
        Self {
            incognito: threads.contains("is_incognito"),
            parent: threads.contains("parent_thread_id"),
            workspaces: has_workspaces,
            ws_session: has_workspaces && workspaces.contains("is_session"),
            ws_temporary: has_workspaces && workspaces.contains("is_temporary"),
            ws_remote: has_workspaces && workspaces.contains("remote_host_id"),
            sub_messages: messages.contains("parent_tool_call_id"),
            usage: ["thread_id", "message_id", "total_tokens"]
                .iter()
                .all(|col| usage.contains(*col)),
            usage_detail: USAGE_DETAIL.map(|(col, _)| usage.contains(col)),
        }
    }
}

struct MessageRow {
    /// `<线程>--<消息>`,usage_records 按它记
    id: String,
    message: String,
    metadata: String,
    timestamp_ms: i64,
}

impl AlmaAdapter {
    pub fn new() -> Self {
        Self::with_db(super::electron_user_data("alma").join(DB_NAME))
    }

    fn with_db(db: PathBuf) -> Self {
        Self {
            db,
            rows_cache: MtimeCache::new(),
        }
    }

    /// Alma 的数据目录(库所在的目录):内置 Default 工作区与图片缓存都在里面
    fn data_dir(&self) -> &Path {
        self.db.parent().unwrap_or(Path::new(""))
    }

    fn open(&self) -> Option<SqliteRo> {
        open_sqlite_ro(&self.db, "alma")
    }

    /// 线程清单,按库(含 -wal)戳缓存。库不在 = 确定没有会话,不交回缓存里的旧清单(挪走、卸载
    /// 之后旧线程会一直列着,还一直藏着它们的 Codex 副本);库在、这一刻读不出交回**上一次读到的**,
    /// 从没读成功过才是 None(空清单会让 scanner 把整家会话当"磁盘已删"清掉)
    fn rows(&self) -> Option<Arc<Vec<AlmaRow>>> {
        if !self.db.is_file() {
            return Some(Arc::default());
        }
        self.rows_cache.get_or_stale(db_cache_stamp(&self.db), || {
            let ro = self.open()?;
            // 刚建好、还没有线程表的库:确定没有会话(读不出才是 None)
            if !has_table(&ro.conn, "chat_threads").ok()? {
                return Some(Arc::new(Vec::new()));
            }
            query_rows(&ro.conn, AlmaSchema::probe(&ro.conn), None, self.data_dir())
                .ok()
                .map(Arc::new)
        })
    }

    fn parse(&self, r: &SessionFileRef, decode_images: bool) -> Result<(SessionMeta, Decoded)> {
        if Path::new(strip_virtual_path(&r.file_path)) != self.db.as_path() {
            return Err(anyhow!("alma database is outside adapter roots"));
        }
        let _budget = transcript_image_decode_budget(decode_images);
        let ro = self.open().ok_or_else(|| anyhow!("cannot open alma db"))?;
        let schema = AlmaSchema::probe(&ro.conn);
        let row = query_rows(&ro.conn, schema, Some(&r.native_id), self.data_dir())?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("alma thread {} not in db", r.native_id))?;
        let messages = query_messages(&ro.conn, schema, &r.native_id)?;
        let usage = if schema.usage {
            query_usage(&ro.conn, schema, &r.native_id)?
        } else {
            HashMap::new()
        };
        let gallery = self.data_dir().join(GALLERY_DIR);
        let decoded = decode(&row, messages, usage, &gallery, decode_images);
        let meta = build_meta(r, &row, &decoded);
        Ok((meta, decoded))
    }
}

/// 工作区路径能不能当项目:Alma 每次对话单建的目录、临时与远程的工作区、Alma 数据目录里的
/// 内置 Default 都不算
fn project_of(
    path: Option<String>,
    is_session: bool,
    is_temporary: bool,
    remote: Option<String>,
    data_dir: &Path,
) -> String {
    let Some(path) = path.filter(|p| !p.trim().is_empty()) else {
        return String::new();
    };
    if is_session
        || is_temporary
        || remote.is_some_and(|host| !host.is_empty())
        || (!data_dir.as_os_str().is_empty() && Path::new(&path).starts_with(data_dir))
    {
        return String::new();
    }
    canonical_project_path(&path)
}

/// 枚举 / 单线程取行。单线程时按主键取、不聚合消息(那两项给 0)
fn query_rows(
    conn: &Connection,
    schema: AlmaSchema,
    id: Option<&str>,
    data_dir: &Path,
) -> rusqlite::Result<Vec<AlmaRow>> {
    let visible = if schema.incognito {
        "COALESCE(t.is_incognito, 0) = 0"
    } else {
        "1"
    };
    let parent = if schema.parent {
        "t.parent_thread_id"
    } else {
        "NULL"
    };
    let (join, path) = if schema.workspaces {
        ("LEFT JOIN workspaces w ON w.id = t.workspace_id", "w.path")
    } else {
        ("", "NULL")
    };
    let flag = |present: bool, col: &str| {
        if present {
            format!("COALESCE(w.{col}, 0)")
        } else {
            "0".to_string()
        }
    };
    let is_session = flag(schema.ws_session, "is_session");
    let is_temporary = flag(schema.ws_temporary, "is_temporary");
    let remote = if schema.ws_remote {
        "w.remote_host_id"
    } else {
        "NULL"
    };
    // 枚举时一次扫完消息表聚合(内连接:没有消息的线程不出);octet_length 只读记录头,LENGTH
    // 要把正文整份读出来数字符。用量表另聚一份(左连接,只进变更戳)。单线程时直接 `t.id = ?1`
    // 走主键——写成 `?1 IS NULL OR …` 会让 SQLite 放弃主键、每解析一条线程都扫一遍全表
    let (aggregate_join, aggregates, only) = if id.is_some() {
        (String::new(), "NULL, 0, 0, 0".to_string(), "AND t.id = ?1")
    } else {
        let (usage_join, usage) = if schema.usage {
            (
                "LEFT JOIN (SELECT thread_id, COUNT(*) AS n, SUM(COALESCE(total_tokens, 0)) AS tokens
                            FROM usage_records GROUP BY thread_id) u ON u.thread_id = t.id",
                "COALESCE(u.n, 0), COALESCE(u.tokens, 0)",
            )
        } else {
            ("", "0, 0")
        };
        (
            format!(
                "JOIN (SELECT thread_id, MAX(updated_at) AS updated, SUM(octet_length(message)) AS len
                       FROM chat_messages GROUP BY thread_id) a ON a.thread_id = t.id {usage_join}"
            ),
            format!("a.updated, COALESCE(a.len, 0), {usage}"),
            "",
        )
    };
    let sql = format!(
        "SELECT t.id, COALESCE(t.title, ''), COALESCE(t.model, ''), COALESCE(t.created_at, ''),
                COALESCE(t.updated_at, ''), COALESCE(t.metadata, '{{}}'), {parent}, {path},
                {is_session}, {is_temporary}, {remote}, {aggregates}
         FROM chat_threads t {join} {aggregate_join}
         WHERE {visible} {only}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt
        .query_map(rusqlite::params_from_iter(id), |r| {
            let metadata: String = r.get(5)?;
            let messages_updated: Option<String> = r.get(11)?;
            Ok(AlmaRow {
                id: r.get(0)?,
                title: r.get(1)?,
                model: r.get(2)?,
                created_ms: sqlite_dt_ms(&r.get::<_, String>(3)?),
                updated_ms: sqlite_dt_ms(&r.get::<_, String>(4)?),
                meta: ThreadMeta::parse(&metadata),
                parent: r.get::<_, Option<String>>(6)?.filter(|p| !p.is_empty()),
                project: project_of(
                    r.get(7)?,
                    r.get::<_, i64>(8)? != 0,
                    r.get::<_, i64>(9)? != 0,
                    r.get(10)?,
                    data_dir,
                ),
                source_present: false,
                messages_updated_ms: messages_updated.as_deref().map(sqlite_dt_ms).unwrap_or(0),
                content_len: r.get(12)?,
                usage: (r.get(13)?, r.get(14)?),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // 原线程还在不在,按主键逐条查(有原线程的只是分支与后台运行)。不看无痕:分支是用户自己分出来的
    // 普通线程,原线程在就照常折叠
    let mut exists = conn.prepare("SELECT 1 FROM chat_threads WHERE id = ?1")?;
    for row in &mut rows {
        row.source_present = match row.source() {
            Some(source) => exists.exists([source])?,
            None => false,
        };
    }
    Ok(rows)
}

/// 一个线程的主线消息;Alma 自己的 Task 子代理的消息(`parent_tool_call_id` 非空)不在主线上
fn query_messages(
    conn: &Connection,
    schema: AlmaSchema,
    thread: &str,
) -> rusqlite::Result<Vec<MessageRow>> {
    let main_only = if schema.sub_messages {
        "AND COALESCE(parent_tool_call_id, '') = ''"
    } else {
        ""
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT id, COALESCE(message, ''), COALESCE(metadata, '{{}}'), COALESCE(timestamp, created_at, '')
         FROM chat_messages WHERE thread_id = ?1 {main_only} ORDER BY timestamp, rowid"
    ))?;
    let rows = stmt.query_map([thread], |r| {
        Ok(MessageRow {
            id: r.get(0)?,
            message: r.get(1)?,
            metadata: r.get(2)?,
            timestamp_ms: sqlite_dt_ms(&r.get::<_, String>(3)?),
        })
    })?;
    rows.collect()
}

/// 每条消息的模型调用用量(一条回复可能有几行,一行一次调用)。合计是 `total_tokens`;按类别
/// 分开的几列、那次调用的模型与时间哪几列在就用哪几列(input 里含着缓存读写),都不在就只有合计
fn query_usage(
    conn: &Connection,
    schema: AlmaSchema,
    thread: &str,
) -> rusqlite::Result<HashMap<String, Vec<UsageEvent>>> {
    let detail = USAGE_DETAIL
        .iter()
        .zip(schema.usage_detail)
        .map(|((col, absent), present)| match present {
            true => format!("COALESCE({col}, {absent})"),
            false => absent.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT message_id, COALESCE(total_tokens, 0), {detail} FROM usage_records
         WHERE thread_id = ?1 ORDER BY rowid"
    ))?;
    let rows = stmt.query_map([thread], |r| {
        let total: i64 = r.get(1)?;
        let kinds = TokenKinds::input_inclusive(r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?);
        let event = UsageEvent::new(
            Some(sqlite_dt_ms(&r.get::<_, String>(3)?)),
            display_model(&r.get::<_, String>(2)?).as_deref(),
            kinds.fit(total),
        );
        Ok((r.get::<_, String>(0)?, event))
    })?;
    let mut usage: HashMap<String, Vec<UsageEvent>> = HashMap::new();
    for row in rows {
        let (message, event) = row?;
        usage.entry(message).or_default().push(event);
    }
    Ok(usage)
}

/// 当前显示的那一支:按 `activePath` 的顺序取;没有(老线程)或一条都对不上就按时间全列——
/// Alma 自己也这么退
fn visible_messages(rows: Vec<MessageRow>, path: &[String]) -> Vec<MessageRow> {
    let position: HashMap<&str, usize> = path
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let (mut picked, rest): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|m| position.contains_key(m.id.as_str()));
    if picked.is_empty() {
        return rest;
    }
    picked.sort_by_key(|m| position[m.id.as_str()]);
    picked
}

struct Decoded {
    messages: Vec<TranscriptMessage>,
    /// 当前显示那一支上、分支自己的消息记的每次模型调用
    usage: Vec<UsageEvent>,
    /// 解不开的消息、词汇表外的 role 与 part:格式漂移的金丝雀
    unknown: u32,
}

/// `<提供方>:<模型>` 显示冒号后面那段
fn display_model(model: &str) -> Option<String> {
    let model = model.split_once(':').map_or(model, |(_, name)| name).trim();
    (!model.is_empty()).then(|| model.to_string())
}

fn decode(
    row: &AlmaRow,
    rows: Vec<MessageRow>,
    mut usage: HashMap<String, Vec<UsageEvent>>,
    gallery: &Path,
    decode_images: bool,
) -> Decoded {
    let model = display_model(&row.model);
    let mut messages: Vec<TranscriptMessage> = Vec::new();
    let mut calls_made: Vec<UsageEvent> = Vec::new();
    let mut unknown = 0u32;
    // 分支开头复制来的那一段:metadata 带着指回原线程的 slotId,第一条不带的是分支自己的话。
    // 原线程已经删了就不折,那段话只剩这一份
    let mut copying = row.source_present;
    let mut copied = 0;
    for m in visible_messages(rows, &row.meta.active_path) {
        if copying {
            let metadata: Value = serde_json::from_str(&m.metadata).unwrap_or(Value::Null);
            copying = metadata.get("slotId").is_some();
            copied = messages.len();
        }
        if !copying {
            for mut call in usage.remove(&m.id).unwrap_or_default() {
                // 用量行没记时间的,算在它那条消息的时间上
                call.timestamp = call.timestamp.or(Some(m.timestamp_ms).filter(|ts| *ts > 0));
                calls_made.push(call);
            }
        }
        let Ok(v) = serde_json::from_str::<Value>(&m.message) else {
            unknown += 1;
            continue;
        };
        let role = match v.get("role").and_then(Value::as_str) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            Some("system") => Role::System,
            _ => {
                unknown += 1;
                continue;
            }
        };
        let mut content = ParsedContent::default();
        let mut thinking: Vec<&str> = Vec::new();
        let mut calls: Vec<ToolCallView> = Vec::new();
        for part in v
            .get("parts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match part_type(part) {
                "text" => content.push_text(text_at(part, "text").unwrap_or_default()),
                "reasoning" => thinking.extend(text_at(part, "text")),
                "file" => push_file(part, gallery, decode_images, &mut content),
                kind if kind == "dynamic-tool" || kind.starts_with("tool-") => {
                    calls.push(tool_call(part, kind))
                }
                kind if is_skipped(kind) => {}
                _ => unknown += 1,
            }
        }
        if content.text.is_empty()
            && content.images.is_empty()
            && calls.is_empty()
            && thinking.is_empty()
        {
            continue;
        }
        let mut msg = match role {
            Role::System => meta_msg(&content.text, m.timestamp_ms),
            role => text_msg(role, &content.text, m.timestamp_ms),
        };
        attach_images(&mut msg, content.images);
        if !thinking.is_empty() {
            msg.thinking = Some(clip(&thinking.join("\n\n"), MAX_TOOL_IO).0);
        }
        msg.tool_calls = calls;
        if role == Role::Assistant {
            msg.model = model.clone();
        }
        messages.push(msg);
    }
    // 新线程还没说话:整个都是复制来的
    if copying {
        copied = messages.len();
    }
    collapse_inherited(&mut messages, copied, "thread");
    assign_seq(&mut messages);
    Decoded {
        messages,
        usage: calls_made,
        unknown,
    }
}

fn part_type(part: &Value) -> &str {
    part.get("type").and_then(Value::as_str).unwrap_or_default()
}

/// 不进转录、也不算格式漂移的 part:回合分隔、引用来源,以及 AI SDK 留给应用自定义的
/// `data-*`(界面状态)
fn is_skipped(kind: &str) -> bool {
    matches!(kind, "step-start" | "source-url" | "source-document") || kind.starts_with("data-")
}

/// `tool-<名字>`(静态工具)与 `dynamic-tool`(MCP 等运行时才知道的工具):名字取 `toolName`——
/// ACP 来的工具名带空格("Start subagent list_directory"),type 里那份不可靠
fn tool_call(part: &Value, kind: &str) -> ToolCallView {
    let name = text_at(part, "toolName")
        .or_else(|| kind.strip_prefix("tool-"))
        .unwrap_or_default();
    let id = text_at(part, "toolCallId").unwrap_or_default().to_string();
    let input = part.get("input").cloned().unwrap_or(Value::Null);
    let is_error = part.get("state").and_then(Value::as_str) == Some("output-error");
    let output = if is_error {
        part.get("errorText")
    } else {
        part.get("output")
    }
    .filter(|out| !out.is_null())
    // MCP 式的 `{content: [{type: "text", …}]}` 也读成文字(各家工具结果的同一个读法)
    .map(|out| tool_result_parts(out, false).text)
    .filter(|out| !out.is_empty());
    tool_call_view(id, name, &input, output, is_error)
}

/// `file` part:图片先找本机服务的图片缓存,别的(`data:` 等)交给通用的图片块解码,扫描不解码时
/// 留 `[image]`(两种解析的消息条数才一样);别的文件只留名字
fn push_file(part: &Value, gallery: &Path, decode_images: bool, content: &mut ParsedContent) {
    if !is_image_part(part) {
        let name = text_at(part, "filename").unwrap_or("file");
        content.push_text(&format!("[file: {name}]"));
        return;
    }
    if decode_images {
        if let Some(image) = gallery_image(part, gallery) {
            content.push_image(image);
            return;
        }
    }
    content.append(content_parts(part, decode_images));
}

/// url 指向本机 Alma 服务的图片缓存路由时,按文件名读 `gallery_cache` 里那份;读之前
/// `image_from_session_file` 还会确认解开链接后仍在缓存目录里
fn gallery_image(part: &Value, gallery: &Path) -> Option<ImageAttachment> {
    let name = gallery_name(text_at(part, "url")?)?;
    image_from_session_file(gallery, &gallery.join(name))
}

/// `http://localhost:<端口>/api/gallery/cache/<名>`(127.0.0.1、[::1] 也算)里的文件名。别的主机、
/// 路由不在路径开头的不认——同名的网上图片不能换成本机缓存里那张;只认单段文件名
fn gallery_name(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let (authority, path) = rest.split_at(rest.find('/')?);
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split_once(']')?.0,
        None => authority.split(':').next()?,
    };
    if !(host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1") {
        return None;
    }
    let name = path.strip_prefix(GALLERY_ROUTE)?.split(['?', '#']).next()?;
    (!name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])).then_some(name)
}

/// 图片挂上消息;`text_msg` 会修剪、截断正文,偏移随之收进正文长度以内
fn attach_images(msg: &mut TranscriptMessage, mut images: Vec<ImageAttachment>) {
    for image in &mut images {
        image.text_offset = image.text_offset.min(msg.text.len());
    }
    msg.images = images;
}

fn build_meta(r: &SessionFileRef, row: &AlmaRow, decoded: &Decoded) -> SessionMeta {
    let messages = &decoded.messages;
    let placeholder = row.title.trim() == PLACEHOLDER_TITLE;
    let latest = messages
        .iter()
        .filter_map(|m| m.timestamp)
        .max()
        .unwrap_or(0);
    let updated = row.updated_ms.max(latest);
    SessionMeta {
        key: format!("alma:{}", row.id),
        host: String::new(),
        id: row.id.clone(),
        agent: AgentId::Alma,
        title: session_title(&row.title, placeholder, messages),
        project_path: row.project.clone(),
        project_name: project_name_of(&row.project),
        file_path: r.file_path.clone(),
        created_at: if row.created_ms > 0 {
            row.created_ms
        } else {
            r.mtime_ms
        },
        updated_at: if updated > 0 { updated } else { r.mtime_ms },
        message_count: messages
            .iter()
            .filter(|m| m.kind == MessageKind::Text)
            .count() as i64,
        size_bytes: r.size,
        git_branch: None,
        model: display_model(&row.model),
        tokens_used: usage_total(&decoded.usage),
        archived: false,
        // 定时任务与后台运行是 agent 自己开的,在列表里挂个来由
        spawned: row.origin().is_some(),
        source: row.origin(),
        favorite: false,
        pinned: false,
    }
}

impl AgentAdapter for AlmaAdapter {
    fn agent(&self) -> AgentId {
        AgentId::Alma
    }

    fn list_session_files(&self) -> Result<Vec<SessionFileRef>> {
        let Some(rows) = self.rows() else {
            anyhow::bail!("{} exists but could not be read", self.db.display());
        };
        Ok(rows
            .iter()
            .map(|row| {
                let (mtime_ms, size) = row.stamp();
                SessionFileRef {
                    agent: AgentId::Alma,
                    file_path: virtual_path(&self.db, &row.id),
                    native_id: row.id.clone(),
                    mtime_ms,
                    size,
                }
            })
            .collect())
    }

    fn parse_session(&self, r: &SessionFileRef) -> Result<ParsedSession> {
        let (meta, decoded) = self.parse(r, false)?;
        Ok(
            ParsedSession::derive(meta, &decoded.messages, decoded.unknown)
                .with_usage(decoded.usage),
        )
    }

    fn parse_transcript(&self, r: &SessionFileRef) -> Result<ParsedTranscript> {
        let (meta, decoded) = self.parse(r, true)?;
        Ok(ParsedTranscript {
            meta,
            mainline: decoded.messages,
            sidechains: Vec::new(),
            unknown_line_count: decoded.unknown,
        })
    }

    fn manages_parent_links(&self) -> bool {
        true
    }

    /// 关系记在子线程自己那一行(`parent_thread_id`)
    fn parent_links_in_child(&self) -> bool {
        true
    }

    /// 扫描收尾才问:用这一轮枚举读到的那一份,别因为 Alma 在扫描期间写过库就把整个枚举查询再跑一遍
    fn parent_links(&self) -> Option<Vec<(String, String)>> {
        if !self.db.is_file() {
            return Some(Vec::new());
        }
        let rows = self.rows_cache.latest().or_else(|| self.rows())?;
        Some(super::link_keys(
            AgentId::Alma,
            rows.iter()
                .filter_map(|row| Some((row.id.as_str(), row.parent.as_deref()?))),
        ))
    }

    /// 从消息分出来的线程是自己完整的一段对话,删原线程不带上它;后台运行随父线程走
    fn child_outlives_parent(&self, child_path: &str) -> bool {
        let Some((_, id)) = split_virtual_path(child_path) else {
            return false;
        };
        // 扫描读过就用那一份;这个进程还没扫过(删除比扫描先到)才现读
        self.rows_cache
            .latest()
            .or_else(|| self.rows())
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.id == id)
                    .map(|row| row.meta.branch_of.is_some())
            })
            .unwrap_or(false)
    }

    fn data_roots(&self) -> Vec<PathBuf> {
        vec![self.db.clone()]
    }

    fn with_custom_root(&self, dir: PathBuf) -> Box<dyn AgentAdapter> {
        // 只按路径形状整形、不看存不存在:选中库文件本身,或它所在的数据目录
        let db = if dir.file_name().is_some_and(|n| n == DB_NAME) {
            dir
        } else {
            dir.join(DB_NAME)
        };
        Box::new(Self::with_db(db))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_model_drops_the_provider() {
        assert_eq!(
            display_model("codex-acp:gpt-6.3-astra").as_deref(),
            Some("gpt-6.3-astra")
        );
        assert_eq!(
            display_model("magpie:auto/deepseek-v4.1-flash").as_deref(),
            Some("auto/deepseek-v4.1-flash")
        );
        assert_eq!(display_model("plain").as_deref(), Some("plain"));
        assert_eq!(display_model(""), None);
    }

    #[test]
    fn alma_owned_workspaces_are_not_projects() {
        let data = Path::new("/Users/x/Library/Application Support/alma");
        let project = |path: &str, session: bool, temp: bool, remote: Option<&str>| {
            project_of(
                Some(path.to_string()),
                session,
                temp,
                remote.map(String::from),
                data,
            )
        };
        assert_eq!(
            project("/Users/x/code/app", false, false, None),
            "/Users/x/code/app"
        );
        assert_eq!(
            project(
                "/Users/x/Documents/Alma/2026-12-14/chat-1",
                true,
                false,
                None
            ),
            ""
        );
        assert_eq!(project("/tmp/alma-temp-1", false, true, None), "");
        assert_eq!(project("/srv/app", false, false, Some("devbox")), "");
        assert_eq!(
            project("/Users/x/code/app", false, false, Some("")),
            "/Users/x/code/app"
        );
        assert_eq!(
            project(
                "/Users/x/Library/Application Support/alma/workspaces/default",
                false,
                false,
                None
            ),
            ""
        );
    }

    #[test]
    fn gallery_urls_must_point_at_the_local_cache() {
        let local = "http://localhost:23001/api/gallery/cache/upload-1.png";
        assert_eq!(gallery_name(local), Some("upload-1.png"));
        assert_eq!(
            gallery_name("http://127.0.0.1:23001/api/gallery/cache/a.png?v=2"),
            Some("a.png")
        );
        assert_eq!(
            gallery_name("http://[::1]:23001/api/gallery/cache/a.png#x"),
            Some("a.png")
        );
        // 别的主机(含长得像 localhost 的)、路由不在路径开头的不认
        for url in [
            "https://example.com/api/gallery/cache/upload-1.png",
            "http://localhost.example.com/api/gallery/cache/a.png",
            "http://localhost@example.com/api/gallery/cache/a.png",
            "http://localhost:23001/proxy/api/gallery/cache/a.png",
            "data:image/png;base64,AAAA",
        ] {
            assert_eq!(gallery_name(url), None, "{url}");
        }
        // 跳出缓存目录的不认
        for name in ["../secret.png", "a/b.png", "a\\b.png", ".hidden", ""] {
            let url = format!("http://localhost:23001/api/gallery/cache/{name}");
            assert_eq!(gallery_name(&url), None, "{url}");
        }
    }
}
