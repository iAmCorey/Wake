use super::parse_utils::*;
use super::pi_format::{PiRender, PiRenderOptions};
use super::AgentAdapter;
use crate::models::*;
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Finch(桌面 agent):`~/.finch/pi/sessions/<有损编码的 cwd>/<timestamp>_<uuid>.jsonl`。
/// 首行 `{v,kind:"header",id,createdAt,cwd,parentSessionId?}` 给权威 id / 工作目录 / 创建
/// 时间 / 父会话;之后是 pi 引擎的事件日志——一行一个事件**或一个事件数组**,只有
/// `{kind:"entry"}` 是提交进转录的条目(message / custom / compaction),
/// `kind:"value"|"list"|"usage"` 是运行时状态(流式帧、分支 tip、操作状态),不进对话。
/// message 的形状就是 pi-ai 的 `{role,content:[text|thinking|toolCall|image]}` 与独立的
/// `role:toolResult`(按 toolCallId 回填),渲染核心与 Pi / Oh My Pi / OpenClaw 共用
/// (`pi_format`),Finch 落 thinking,所以开 `thinking_blocks`。
///
/// 转录是一棵**树**:`pi.branch.tip`(key main)给出当前分支的叶,顺着 parentId 走回根
/// 才是这条对话该展示的那一支——重新生成的旧回合、编辑提问前的原话都还留在文件里,
/// 按文件顺序全收会重复列、还会把 FTS 与 Insights 的提问数算两遍。父在子提交之前,
/// 所以文件顺序是树的一个拓扑序:两遍读(先只取 id/parentId 定出链上的条目,再顺序全
/// 解析、跳过链外的)既保住顺序也不用把整棵树搬进内存——单文件实测到过 55 MB。
///
/// 会话内 fork(header 的 parentSessionId + `finch.session_fork_committed` 条目)开头
/// 原样复制了父会话到截点为止的条目,截点之前折成一条(与 dsh / Claude 分支同一处理);
/// fork 是用户自己分出去的分支,不随父会话删(`child_outlives_parent`)。
pub struct FinchAdapter {
    /// 恒为 `AgentId::Finch`;与 Pi / Omp 一样留字段,构造点只有一个
    agent: AgentId,
    root: PathBuf,
    /// `~/.finch`(skills / 配置在这里,不在 pi 层);直接选中 sessions 目录的自定义根没有
    home: Option<PathBuf>,
    /// 各会话首行里的父子关系,按文件戳缓存:`parent_links` 每批监听都要问一遍全部会话,
    /// 没变的文件不重新打开
    links: StampCache<HeaderLink>,
}

/// 首行里与父子关系有关的两样。首行读得出却不是 header(老格式)是空的,当作没有父
#[derive(Default)]
struct HeaderLink {
    id: Option<String>,
    parent_id: Option<String>,
}

fn header_link(path: &Path) -> std::io::Result<HeaderLink> {
    Ok(header_of(path)?
        .map(|header| HeaderLink {
            id: header.id,
            parent_id: header.parent_id,
        })
        .unwrap_or_default())
}

impl FinchAdapter {
    pub fn new() -> Self {
        let home = super::home_dir().unwrap_or_default().join(".finch");
        Self {
            agent: AgentId::Finch,
            root: home.join("pi").join("sessions"),
            home: Some(home),
            links: StampCache::default(),
        }
    }
}

/// 文件名 stem `<timestamp>_<uuid>` → uuid;无 `_` 时整个 stem 兜底
fn native_id_of(stem: &str) -> String {
    stem.rsplit_once('_')
        .map(|(_, id)| id)
        .unwrap_or(stem)
        .to_string()
}

/// 首行 header 里与列表有关的那几样。`parent_links` / `child_outlives_parent` 只读它,
/// 不整份解析——父子关系每批监听都要对一次账
struct FinchHeader {
    id: Option<String>,
    cwd: String,
    created_at: i64,
    parent_id: Option<String>,
}

impl FinchHeader {
    fn parse(v: &Value) -> Option<Self> {
        if v.get("kind").and_then(Value::as_str) != Some("header") {
            return None;
        }
        Some(Self {
            id: v.get("id").and_then(Value::as_str).map(String::from),
            cwd: v
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            created_at: v.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
            parent_id: v
                .get("parentSessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from),
        })
    }
}

fn header_of(path: &Path) -> std::io::Result<Option<FinchHeader>> {
    let file = fs::File::open(path)?;
    let mut line = String::new();
    BufReader::new(file).read_line(&mut line)?;
    Ok(serde_json::from_str::<Value>(&line)
        .ok()
        .as_ref()
        .and_then(FinchHeader::parse))
}

/// 一行事件 → 逐个交给 `f`:单对象与事件数组都认
fn each_event(v: &Value, mut f: impl FnMut(&Value)) {
    match v {
        Value::Array(items) => items.iter().for_each(&mut f),
        other => f(other),
    }
}

/// 第一遍:只取不解析正文也要知道的东西——header、条目树的 parentId、分支 tip、
/// 标题事件、fork 截点。`parents` 给链回溯,也是"这条 id 确实是个条目"的判据
struct FinchIndex {
    header: FinchHeader,
    parents: HashMap<String, Option<String>>,
    tip: Option<String>,
    title: Option<String>,
    /// `finch.session_fork_committed` 的 entryId:截点之前是从父会话复制来的
    fork_entry: Option<String>,
    last_ts: i64,
    unknown_lines: u32,
}

fn index_finch(path: &Path) -> Result<FinchIndex> {
    let file = fs::File::open(path)?;
    let reader = BufReader::with_capacity(1 << 20, file);
    let mut header = None;
    let mut parents = HashMap::new();
    let mut tip = None;
    let mut title = None;
    let mut fork_entry = None;
    let mut last_ts = 0i64;
    let mut unknown_lines = 0u32;

    for row in jsonl_values(reader) {
        let Some(row) = row? else {
            unknown_lines += 1;
            continue;
        };
        each_event(&row, |ev| match ev.get("kind").and_then(Value::as_str) {
            Some("header") => {
                if header.is_none() {
                    header = FinchHeader::parse(ev);
                }
            }
            Some("entry") => {
                let Some(id) = ev.get("id").and_then(Value::as_str) else {
                    unknown_lines += 1;
                    return;
                };
                let parent = ev.get("parentId").and_then(Value::as_str).map(String::from);
                parents.insert(id.to_string(), parent);
                last_ts = last_ts.max(ev.get("timestamp").and_then(Value::as_i64).unwrap_or(0));
                match ev.get("type").and_then(Value::as_str) {
                    Some("message") => {}
                    // 压缩摘要照常进对话(CompactSummary),它也在树上
                    Some("compaction") => {}
                    Some("custom") => match ev.get("customType").and_then(Value::as_str) {
                        Some("finch.session_info") => {
                            if let Some(name) = ev.pointer("/data/name").and_then(Value::as_str) {
                                if !name.trim().is_empty() {
                                    title = Some(name.trim().to_string());
                                }
                            }
                        }
                        Some("finch.session_fork_committed") => {
                            fork_entry = ev
                                .pointer("/data/entryId")
                                .and_then(Value::as_str)
                                .map(String::from);
                        }
                        _ => unknown_lines += 1,
                    },
                    _ => unknown_lines += 1,
                }
            }
            // 分支 tip:后写的为准;中途 set null 是运行开始的占位,保留最后一次非空
            Some("value") => {
                if ev.get("namespace").and_then(Value::as_str) == Some("pi.branch.tip")
                    && ev.get("key").and_then(Value::as_str) == Some("main")
                    && ev.get("op").and_then(Value::as_str) == Some("set")
                {
                    if let Some(tip_id) = ev.get("value").and_then(Value::as_str) {
                        tip = Some(tip_id.to_string());
                    }
                }
                // 重命名:比 finch.session_info 更晚写的为准(两者都落盘,顺序即先后)
                if ev.get("namespace").and_then(Value::as_str) == Some("pi.session.name")
                    && ev.get("op").and_then(Value::as_str) == Some("set")
                {
                    if let Some(name) = ev.get("value").and_then(Value::as_str) {
                        if !name.trim().is_empty() {
                            title = Some(name.trim().to_string());
                        }
                    }
                }
            }
            // 运行时状态:流式帧(pi.pending.*)、操作状态、用量增量——已知且不进对话
            Some("list") | Some("usage") => {}
            _ => unknown_lines += 1,
        });
    }

    let header = header.unwrap_or(FinchHeader {
        id: None,
        cwd: String::new(),
        created_at: 0,
        parent_id: None,
    });
    Ok(FinchIndex {
        header,
        parents,
        tip,
        title,
        fork_entry,
        last_ts,
        unknown_lines,
    })
}

impl FinchIndex {
    /// 当前分支(叶 → 根)上的条目 id 集合。拿不到 tip 或 tip 不在树里(旧格式、tip 被清)
    /// 时给 None,调用方退回文件顺序——宁可多列几条旧回合,也别把整段对话吞掉
    fn active_chain(&self) -> Option<HashSet<String>> {
        let mut chain = HashSet::new();
        let mut cur = self.tip.clone()?;
        if !self.parents.contains_key(&cur) {
            return None;
        }
        // parents 里每个条目至多一个父,环只可能是坏数据;见过就走不动了
        while chain.insert(cur.clone()) {
            match self.parents.get(&cur).and_then(Option::as_ref) {
                Some(parent) if self.parents.contains_key(parent) => cur = parent.clone(),
                _ => break,
            }
        }
        Some(chain)
    }
}

struct FinchParse {
    messages: Vec<TranscriptMessage>,
    model: Option<String>,
    tokens_used: Option<i64>,
    usage: Vec<UsageEvent>,
}

fn parse_finch(path: &Path, decode_images: bool) -> Result<(FinchIndex, FinchParse)> {
    let _image_budget = transcript_image_decode_budget(decode_images);
    let index = index_finch(path)?;
    let chain = index.active_chain();
    let file = fs::File::open(path)?;
    let reader = BufReader::with_capacity(1 << 20, file);

    let mut render = PiRender::new(
        PiRenderOptions {
            thinking_blocks: true,
            ..Default::default()
        },
        decode_images,
    );
    // fork 截点:此刻已渲染的消息条数(全是复制来的父会话历史),之后折成一条
    let mut fork_cut: Option<usize> = None;
    // 复制来的那段已经算在父会话的用量里(同 dsh:用量只算分支自己的)
    let mut fork_tokens: Option<i64> = None;
    let mut fork_calls = 0;

    for row in jsonl_values(reader) {
        let Some(row) = row? else {
            continue; // 第一遍已计过未知行
        };
        each_event(&row, |ev| {
            let Some(kind) = ev.get("kind").and_then(Value::as_str) else {
                return;
            };
            if kind != "entry" {
                return;
            }
            let Some(id) = ev.get("id").and_then(Value::as_str) else {
                return;
            };
            if chain.as_ref().is_some_and(|chain| !chain.contains(id)) {
                return;
            }
            let ts = ev.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
            match ev.get("type").and_then(Value::as_str) {
                Some("message") => {
                    if let Some(msg) = ev.get("message") {
                        render.push(msg, ts);
                    }
                }
                Some("compaction") => {
                    let summary = ev
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !summary.is_empty() {
                        let mut m = text_msg(Role::System, summary, ts);
                        m.kind = MessageKind::CompactSummary;
                        render.messages.push(m);
                    }
                }
                _ => {}
            }
            // 截点条目本身也属于复制来的那段(position "at"):它之后的才是分支自己的话
            if index.header.parent_id.is_some() && Some(id) == index.fork_entry.as_deref() {
                fork_cut = Some(render.messages.len());
                fork_tokens = render.tokens_used;
                fork_calls = render.usage.len();
            }
        });
    }

    if let Some(cut) = fork_cut {
        collapse_inherited(&mut render.messages, cut, "session");
    }
    // FTS 的 seq 与详情页序号一致(跨文件不变量 1):消息序列定型后统一回填
    assign_seq(&mut render.messages);

    let tokens_used = match (render.tokens_used, fork_tokens) {
        (Some(all), Some(inherited)) => Some((all - inherited).max(0)),
        (tokens, _) => tokens,
    };

    Ok((
        index,
        FinchParse {
            messages: render.messages,
            model: render.model,
            tokens_used,
            usage: render.usage.split_off(fork_calls),
        },
    ))
}

fn build_meta(
    agent: AgentId,
    r: &SessionFileRef,
    index: &FinchIndex,
    p: &FinchParse,
) -> SessionMeta {
    let native = index
        .header
        .id
        .clone()
        .unwrap_or_else(|| r.native_id.clone());
    let title = session_title(index.title.as_deref().unwrap_or(""), false, &p.messages);
    SessionMeta {
        key: format!("{}:{native}", agent.as_str()),
        host: String::new(),
        id: native,
        agent,
        title,
        project_path: index.header.cwd.clone(),
        project_name: project_name_of(&index.header.cwd),
        file_path: r.file_path.clone(),
        created_at: if index.header.created_at > 0 {
            index.header.created_at
        } else {
            r.mtime_ms
        },
        updated_at: if index.last_ts > 0 {
            index.last_ts
        } else {
            r.mtime_ms
        },
        message_count: p
            .messages
            .iter()
            .filter(|m| m.kind == MessageKind::Text)
            .count() as i64,
        size_bytes: r.size,
        git_branch: None,
        model: p.model.clone(),
        tokens_used: p.tokens_used,
        archived: false,
        source: None,
        spawned: false,
        favorite: false,
        pinned: false,
    }
}

/// 本家所有会话文件的 header 里的父会话边。读不出(权限、坏盘)给 None —— 让 scanner
/// 保留库里已有的关系;单个文件这一轮被删(absent)不算读不出(`StampCache` 给空的)
fn header_edges(adapter: &FinchAdapter) -> Option<Vec<(String, String)>> {
    let refs = match adapter.list_session_files() {
        Ok(refs) => refs,
        Err(_) => return None,
    };
    let listed: HashSet<&Path> = refs.iter().map(|r| Path::new(&r.file_path)).collect();
    adapter.links.retain(|path| listed.contains(path));
    let mut ids = Vec::new();
    for r in &refs {
        let stamp = Some((r.mtime_ms, r.size));
        let link = adapter
            .links
            .get(Path::new(&r.file_path), stamp, header_link)
            .ok()?;
        if let Some(parent) = &link.parent_id {
            // 子会话 id 与解析时同源:header 的 id 为准,缺了才回退文件名
            let child = link.id.clone().unwrap_or_else(|| r.native_id.clone());
            ids.push((child, parent.clone()));
        }
    }
    // parent_links 报的是会话 key(与库里 sessions.key 同一写法),不是原生 id
    Some(super::link_keys(
        adapter.agent,
        ids.iter()
            .map(|(child, parent)| (child.as_str(), parent.as_str())),
    ))
}

impl AgentAdapter for FinchAdapter {
    fn agent(&self) -> AgentId {
        self.agent
    }

    fn list_session_files(&self) -> Result<Vec<SessionFileRef>> {
        Ok(list_jsonl_refs(&self.root, self.agent, native_id_of))
    }

    fn file_ref(&self, path: &Path) -> Option<SessionFileRef> {
        let mut r = default_file_ref(self.agent, path)?;
        r.native_id = native_id_of(&r.native_id);
        Some(r)
    }

    fn parse_session(&self, r: &SessionFileRef) -> Result<ParsedSession> {
        let (index, parsed) = parse_finch(Path::new(&r.file_path), false)?;
        let meta = build_meta(self.agent, r, &index, &parsed);
        Ok(
            ParsedSession::derive(meta, &parsed.messages, index.unknown_lines)
                .with_usage(parsed.usage),
        )
    }

    fn parse_transcript(&self, r: &SessionFileRef) -> Result<ParsedTranscript> {
        let (index, parsed) = parse_finch(Path::new(&r.file_path), true)?;
        Ok(ParsedTranscript {
            meta: build_meta(self.agent, r, &index, &parsed),
            mainline: parsed.messages,
            sidechains: Vec::new(),
            unknown_line_count: index.unknown_lines,
        })
    }

    fn cleanup_paths(&self, meta: &SessionMeta) -> Option<Vec<String>> {
        Some(self.session_paths(meta))
    }

    /// fork 出来的分支是新会话文件、父会话 id 写在它自己的首行里(`parent_links_in_child`)
    fn manages_parent_links(&self) -> bool {
        true
    }

    fn parent_links(&self) -> Option<Vec<(String, String)>> {
        header_edges(self)
    }

    fn parent_links_in_child(&self) -> bool {
        true
    }

    /// 分支是用户自己分出去、自己完整的一段对话:删父会话不带上它,父没了就回到顶层
    fn child_outlives_parent(&self, child_path: &str) -> bool {
        header_of(Path::new(child_path))
            .ok()
            .flatten()
            .is_some_and(|header| header.parent_id.is_some())
    }

    fn with_custom_root(&self, dir: PathBuf) -> Box<dyn AgentAdapter> {
        // 选中 `~/.finch` 家目录(里面有 pi/sessions)、`~/.finch/pi` 或 sessions 目录本身都认。
        // home 只在结构能证明时给:skills 挂在 `~/.finch/skills`,凭名字往外摸父目录不行
        let nested = dir.join("pi").join("sessions");
        let (root, home) = if nested.is_dir() {
            (nested, Some(dir.clone()))
        } else if dir.join("sessions").is_dir() {
            // `~/.finch/pi`:上一层是不是 Finch 家目录文件系统证明不了,不给 home
            (dir.join("sessions"), None)
        } else {
            (dir, None)
        };
        Box::new(Self {
            agent: self.agent,
            root,
            home,
            links: StampCache::default(),
        })
    }

    fn data_roots(&self) -> Vec<PathBuf> {
        vec![self.root.clone()]
    }

    fn homes(&self) -> Vec<PathBuf> {
        self.home.iter().cloned().collect()
    }
}
