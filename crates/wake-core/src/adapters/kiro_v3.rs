use super::parse_utils::*;
use super::AgentAdapter;
use crate::models::*;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

/// Kiro v3 引擎的会话(Kiro CLI 3.x 交互模式的默认引擎,Kiro IDE 也写这一份):
/// `~/.kiro/sessions/<工作区哈希>/<会话 id>/` 一目录一会话——
/// - `session.json`:标题、`workspacePaths`、`createdAt` / `lastModifiedAt`、`modelId`
/// - `messages.jsonl`:每行 `{id, timestamp(ISO), payload:{type, …}}`。type 有 user、assistant
///   (`operationType` 分 Say 正文 / Reasoning 思考 / Summary 压缩摘要)、tool_call 与 tool_result
///   (按 `toolCallId` 配对,一次调用各一行)、sub_agent_start / sub_agent_complete(派子代理,
///   不另记 tool_call),其余是回合边界、用量、授权之类的流水
/// - `sub-executions/<subSessionId>.jsonl`:子代理的转录,行格式同上;开头没有派活那句话,
///   它在父会话的 sub_agent_start 里
/// - `tool-outputs/`、`snapshots/`、`fitted-images/`:超长工具输出全文、文件快照,不读
///
/// 会话 id 就是目录名(多数是 `sess_<uuid>`;从 v2 迁来的是裸 uuid 或 `cli_<uuid>_<后缀>`),
/// 也就是 `kiro-cli chat --resume-id` 认的那个。v2 引擎的 `sessions/cli` 归 kiro.rs;迁移后
/// 两边都留着、id 相同的会话由 scanner 的同家同 ID 去重让这边胜出(kiro.rs 的 dedup_rank)
pub struct KiroV3Adapter {
    /// `~/.kiro/sessions`:下面一层是工作区哈希目录,再下一层是会话目录
    root: PathBuf,
    /// `~/.kiro`;直接选了 sessions 或某个工作区目录的自定义根没有
    home: Option<PathBuf>,
}

const SESSION_FILE: &str = "session.json";
const MESSAGES_FILE: &str = "messages.jsonl";
const SUB_DIR: &str = "sub-executions";
/// v2 引擎的会话目录(`sessions/cli`),归 kiro.rs
const V2_DIR: &str = "cli";
/// 还没起标题的新会话在 session.json 里的标题
const PLACEHOLDER_TITLE: &str = "New Session";
/// sub_agent_start 没记工具名时(早期版本)用 Kiro 派子代理的那个工具名
const SUB_AGENT_TOOL: &str = "invoke_sub_agent";

impl KiroV3Adapter {
    pub fn new() -> Self {
        let home = super::home_dir().unwrap_or_default().join(".kiro");
        Self {
            root: home.join("sessions"),
            home: Some(home),
        }
    }

    /// `~/.kiro`、`~/.kiro/sessions` 与单个工作区目录都认(枚举见 `session_dirs`)
    fn from_custom_dir(dir: PathBuf) -> Self {
        if dir.join("sessions").is_dir() {
            Self {
                root: dir.join("sessions"),
                home: Some(dir),
            }
        } else {
            Self {
                root: dir,
                home: None,
            }
        }
    }

    /// 入库(`indexing`)与看正文共用。入库不解图片,session.json 读不出就报错(见 `read_sidecar`);
    /// 看正文(详情页、导出、MCP)时它读不出只是缺标题与项目,消息和 seq 不靠它,正文照给。父会话的
    /// 转录不在此列:读不出时子会话少了开头那句,seq 与索引错一位,两边都报错
    fn parse(&self, r: &SessionFileRef, indexing: bool) -> Result<(SessionMeta, Parsed)> {
        let decode_images = !indexing;
        let sidecar = |dir: &Path| match read_sidecar(dir) {
            Err(_) if !indexing => Ok(Sidecar::default()),
            read => read,
        };
        let path = Path::new(&r.file_path);
        if let Some(dir) = sub_parent_dir(path) {
            let (parsed, start) = parse_sub_session(dir, path, &r.native_id, decode_images)?;
            // 子代理没有自己的 session.json:项目与模型跟父会话,时间看它自己的消息
            let parent = sidecar(dir)?;
            let side = Sidecar {
                cwd: parent.cwd,
                model: parent.model,
                ..Sidecar::default()
            };
            let title = start.map(|s| s.explanation).unwrap_or_default();
            let mut meta = build_meta(r, &side, &title, false, &parsed.messages);
            meta.spawned = true;
            return Ok((meta, parsed));
        }
        let dir = path.parent().unwrap_or(path);
        let side = sidecar(dir)?;
        let mut parsed = parse_rows(path, Some(dir), decode_images)?;
        assign_seq(&mut parsed.messages);
        let placeholder = side.title == PLACEHOLDER_TITLE;
        let meta = build_meta(r, &side, &side.title, placeholder, &parsed.messages);
        Ok((meta, parsed))
    }
}

/// 路径末段(不是 UTF-8 的给 None:Kiro 的目录名与文件名都是 ASCII)
fn name_of(path: &Path) -> Option<&str> {
    path.file_name()?.to_str()
}

/// 会话目录:里面有 session.json(读不出报错)。没开口就关掉的会话只有它、没有 messages.jsonl,
/// session_ref 会拒
fn is_session_dir(dir: &Path) -> Result<bool> {
    Ok(stamp_of(&dir.join(SESSION_FILE))?.is_some())
}

/// `file_stamp`,读不出的错误带上路径
fn stamp_of(file: &Path) -> Result<Option<(i64, i64)>> {
    file_stamp(file).map_err(|e| unreadable(file, e))
}

/// 会话文件的引用(`file_ref` 与枚举共用):要存在、非空、所在会话有 session.json。哪一次读不出就带着
/// 那次的错误回去——先当没有、再回头分辨读不读得出的话,两次之间恢复了就既没列出也没报错,会话被
/// 当成磁盘上已删
fn session_ref(path: &Path) -> Result<Option<SessionFileRef>> {
    let sub_dir = sub_parent_dir(path);
    let (file, dir, native_id) = match (sub_dir, name_of(path)) {
        // 子代理的转录:文件名就是子会话 id
        (Some(dir), _) => {
            let id = path.file_stem().and_then(|stem| stem.to_str());
            (path.to_path_buf(), dir, id.filter(|id| is_safe_id(id)))
        }
        (None, Some(name @ (MESSAGES_FILE | SESSION_FILE))) => {
            let Some(dir) = path.parent() else {
                return Ok(None);
            };
            // session.json 单独改了(改标题、换模型)也要重新解析:换成同会话的转录,
            // 它的戳并进引用——全量扫描按引用判脏
            let file = match name {
                SESSION_FILE => path.with_file_name(MESSAGES_FILE),
                _ => path.to_path_buf(),
            };
            (file, dir, name_of(dir))
        }
        _ => return Ok(None),
    };
    let Some(native_id) = native_id else {
        return Ok(None);
    };
    let Some(sidecar) = stamp_of(&dir.join(SESSION_FILE))? else {
        return Ok(None);
    };
    let Some((mut mtime_ms, mut size)) = stamp_of(&file)?.filter(|(_, size)| *size > 0) else {
        return Ok(None);
    };
    if sub_dir.is_none() {
        mtime_ms = mtime_ms.max(sidecar.0);
        size += sidecar.1;
    }
    Ok(Some(SessionFileRef {
        agent: AgentId::Kiro,
        native_id: native_id.to_string(),
        file_path: file.to_string_lossy().into_owned(),
        mtime_ms,
        size,
    }))
}

/// 子会话 id 拼进路径前先过一道:只收 uuid 那样的字母、数字、`-`、`_`(id 来自转录内容与
/// MCP 的参数,不能带着 `../` 走出会话目录)
fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// 读不出的错误带上是哪条路径
fn unreadable(path: &Path, e: io::Error) -> anyhow::Error {
    anyhow!("{}: {e}", path.display())
}

/// 目录里的全部路径。目录不在(含列的时候刚消失)是没有;列不出、某一项读不出(权限、断开的网络盘)
/// 是这一刻读不出,报错——枚举会话那一步交上去,scanner 冻结这一家这一轮,当成空则整批会话会被当成
/// 磁盘上已删(droid.rs `transcripts` 同一规矩)
fn entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let listed: io::Result<Vec<PathBuf>> = match fs::read_dir(dir) {
        Ok(entries) => entries.map(|entry| Ok(entry?.path())).collect(),
        Err(e) if is_absent(&e) => Ok(Vec::new()),
        Err(e) => Err(e),
    };
    listed.map_err(|e| unreadable(dir, e))
}

/// 根下的全部会话目录:`<根>/<工作区哈希>/<会话>/`;自定义根直接选了某个工作区目录时是
/// `<根>/<会话>/`。v2 的 `cli/` 里只有文件,不进去。按路径排序。根不在是没有会话,哪一层读不出
/// 就整个报错(见 `entries`)
fn session_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for path in entries(root)? {
        if name_of(&path) == Some(V2_DIR) {
            continue;
        }
        if is_session_dir(&path)? {
            dirs.push(path);
            continue;
        }
        // 散落的文件(.DS_Store 一类)不是目录,列出来是空
        for child in entries(&path)? {
            if is_session_dir(&child)? {
                dirs.push(child);
            }
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// 根下(两层,同 `session_dirs`)认不认得出一个会话目录,找到即停。只用来判形状,读不出的跳过:
/// 一个工作区读不出就不认领的话,整个自定义位置会退给 v2 实例,它把每个 messages.jsonl 都认成同一条
/// 会话(Codex review 2026-12-22)
fn has_session_dir(root: &Path) -> bool {
    let list = |dir: &Path| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|entry| entry.path())
    };
    let is_session = |dir: &Path| is_session_dir(dir).unwrap_or(false);
    list(root)
        .filter(|path| name_of(path) != Some(V2_DIR))
        .any(|path| is_session(&path) || list(&path).any(|child| is_session(&child)))
}

/// 子代理转录 `<会话>/sub-executions/<子会话 id>.jsonl` 所在的会话目录。纯路径计算
/// (`parent_in_path` 的约定),是不是真的会话目录由调用方再看
fn sub_parent_dir(path: &Path) -> Option<&Path> {
    let sub = path.parent()?;
    if path.extension()? != "jsonl" || name_of(sub)? != SUB_DIR {
        return None;
    }
    sub.parent()
}

/// 子代理所在会话的原生 id(`AgentAdapter::parent_in_path`)
fn sub_parent_id(path: &Path) -> Option<String> {
    Some(name_of(sub_parent_dir(path)?)?.to_string())
}

fn sub_file(session_dir: &Path, sub_id: &str) -> PathBuf {
    session_dir.join(SUB_DIR).join(format!("{sub_id}.jsonl"))
}

/// 会话目录里派出去的子代理的转录,按路径排序;没派过就空,列不出报错(见 `entries`)
fn sub_files(session_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = entries(&session_dir.join(SUB_DIR))?;
    files.retain(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
    files.sort();
    Ok(files)
}

/// session.json 边车
#[derive(Default)]
struct Sidecar {
    title: String,
    cwd: String,
    created_ms: i64,
    updated_ms: i64,
    model: Option<String>,
}

/// 读不出(I/O)报错,让这次解析失败、下一轮再来——当成没有,标题与项目就空着入库,文件不再变便一直
/// 空着。不在、写坏了当成没有(droid.rs `read_settings` 同一规矩):主会话的引用算着它的戳,重写后会
/// 重新解析
fn read_sidecar(session_dir: &Path) -> io::Result<Sidecar> {
    let mut side = Sidecar::default();
    let raw = match fs::read_to_string(session_dir.join(SESSION_FILE)) {
        Ok(raw) => raw,
        Err(e) if is_absent(&e) || e.kind() == io::ErrorKind::InvalidData => return Ok(side),
        Err(e) => return Err(e),
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Ok(side);
    };
    side.title = text_at(&v, "title").unwrap_or_default().to_string();
    // workspacePaths 是会话开在哪个目录;rootPaths 是早先的写法,迁来的会话可能只有它
    side.cwd = ["workspacePaths", "rootPaths"]
        .iter()
        .find_map(|key| v.get(*key)?.as_array()?.iter().find_map(Value::as_str))
        .unwrap_or_default()
        .to_string();
    side.created_ms = text_at(&v, "createdAt").map(iso_ms).unwrap_or(0);
    side.updated_ms = text_at(&v, "lastModifiedAt").map(iso_ms).unwrap_or(0);
    side.model = text_at(&v, "modelId").map(String::from);
    Ok(side)
}

/// 一次派子代理(sub_agent_start):转录里画成一次工具调用,侧链按它挂
struct SubAgentCall {
    sub_id: String,
    call_id: String,
    name: String,
    explanation: String,
}

struct Parsed {
    messages: Vec<TranscriptMessage>,
    unknown: u32,
    sub_agents: Vec<SubAgentCall>,
}

/// 流水重放:一次模型回复(思考、正文、它发起的工具调用)并成一条助手消息;用户的话、压缩摘要、
/// 注入的上下文各自一条
#[derive(Default)]
struct Replay {
    messages: Vec<TranscriptMessage>,
    /// 已收进 messages 的工具调用:调用 id → (消息下标, 调用下标)
    tool_index: HashMap<String, (usize, usize)>,
    /// 有没有正在累积的助手消息
    open: bool,
    text: String,
    thinking: String,
    tools: Vec<ToolCallView>,
    images: Vec<ImageAttachment>,
    ts: i64,
}

impl Replay {
    fn flush(&mut self) {
        if !std::mem::take(&mut self.open) {
            return;
        }
        let text = std::mem::take(&mut self.text);
        let thinking = std::mem::take(&mut self.thinking);
        let tools = std::mem::take(&mut self.tools);
        let images = std::mem::take(&mut self.images);
        if text.trim().is_empty()
            && thinking.trim().is_empty()
            && tools.is_empty()
            && images.is_empty()
        {
            return;
        }
        let mut message = text_msg(Role::Assistant, &text, self.ts);
        if !thinking.trim().is_empty() {
            message.thinking = Some(clip(thinking.trim(), MAX_TOOL_IO).0);
        }
        message.images = images;
        let at = self.messages.len();
        for (ix, tool) in tools.into_iter().enumerate() {
            self.tool_index.insert(tool.id.clone(), (at, ix));
            message.tool_calls.push(tool);
        }
        self.messages.push(message);
    }

    /// 进入(或接着)助手消息
    fn open_assistant(&mut self, ts: i64) {
        if !self.open {
            self.open = true;
            self.ts = ts;
        }
    }

    /// 自成一条的消息(用户的话、摘要、注入的上下文):先收掉正在累积的助手消息
    fn push(&mut self, message: TranscriptMessage) {
        self.flush();
        self.messages.push(message);
    }

    /// 结果回填到发起它的调用上:输出、失败标记,图片挂到那条消息正文末尾。调用可能还在
    /// 正在累积的消息里,也可能已经收进 messages;对不上的不收
    fn fill_tool(
        &mut self,
        id: &str,
        output: Option<String>,
        is_error: bool,
        images: Vec<ImageAttachment>,
    ) {
        if let Some(tool) = self.tools.iter_mut().find(|tool| tool.id == id) {
            apply_output(tool, output, is_error);
            for mut image in images {
                image.text_offset = self.text.len();
                self.images.push(image);
            }
            return;
        }
        if let Some(&(mi, ti)) = self.tool_index.get(id) {
            let message = &mut self.messages[mi];
            apply_output(&mut message.tool_calls[ti], output, is_error);
            append_images_to_message_end(message, images);
        }
    }
}

fn apply_output(tool: &mut ToolCallView, output: Option<String>, is_error: bool) {
    if let Some(output) = output.filter(|o| !o.trim().is_empty()) {
        tool.output = Some(clip(&output, MAX_TOOL_IO).0);
    }
    tool.is_error |= is_error;
}

fn push_paragraph(buf: &mut String, text: &str) {
    if !buf.is_empty() {
        buf.push_str("\n\n");
    }
    buf.push_str(text);
}

/// 思考的原文多半加密在 reasoningSignature 里,content 只剩 "..." 这样的占位
fn is_reasoning_placeholder(text: &str) -> bool {
    let filler = |c: char| matches!(c, '.' | '…') || c.is_whitespace();
    text.chars().all(filler)
}

/// 转录的一份 jsonl(主会话的 messages.jsonl 或子代理的转录)→ 消息。`session_dir` 是所在的
/// 会话目录,派出去的子代理有转录时调用指向它(`child_id`)。seq 由调用方在消息定型后回填
fn parse_rows(path: &Path, session_dir: Option<&Path>, decode_images: bool) -> Result<Parsed> {
    let _image_budget = transcript_image_decode_budget(decode_images);
    let file = fs::File::open(path)?;
    let reader = BufReader::with_capacity(1 << 20, file);
    let mut rp = Replay::default();
    let mut unknown = 0u32;
    let mut sub_agents: Vec<SubAgentCall> = Vec::new();

    for row in jsonl_values(reader) {
        let Some(row) = row? else {
            unknown += 1;
            continue;
        };
        let ts = row.get("timestamp").map(to_epoch_ms).unwrap_or(0);
        let Some(p) = row.get("payload") else {
            unknown += 1;
            continue;
        };
        match text_at(p, "type").unwrap_or_default() {
            "user" => {
                let mut parsed =
                    content_parts(p.get("content").unwrap_or(&Value::Null), decode_images);
                if let Some(images) = p.get("images") {
                    parsed.append(content_parts(images, decode_images));
                }
                if parsed.text.is_empty() && parsed.images.is_empty() {
                    continue;
                }
                let mut message = text_msg(Role::User, &parsed.text, ts);
                message.images = parsed.images;
                rp.push(message);
            }
            "assistant" => {
                let content = text_at(p, "content").unwrap_or_default();
                match text_at(p, "operationType").unwrap_or_default() {
                    "Reasoning" => {
                        if is_reasoning_placeholder(content) {
                            continue;
                        }
                        // 思考开头的是下一次回复:上一次的正文或工具调用已经有了就另起一条
                        if !rp.text.is_empty() || !rp.tools.is_empty() {
                            rp.flush();
                        }
                        rp.open_assistant(ts);
                        push_paragraph(&mut rp.thinking, content);
                    }
                    // 上下文压缩后留下的摘要
                    "Summary" => {
                        if content.is_empty() {
                            continue;
                        }
                        let mut message = text_msg(Role::User, content, ts);
                        message.kind = MessageKind::CompactSummary;
                        rp.push(message);
                    }
                    // Say,以及不认识的 operationType:当正文
                    _ => {
                        if content.is_empty() {
                            continue;
                        }
                        // 工具调用之后的正文是拿到结果后的下一次回复
                        if !rp.tools.is_empty() {
                            rp.flush();
                        }
                        rp.open_assistant(ts);
                        push_paragraph(&mut rp.text, content);
                    }
                }
            }
            "tool_call" => {
                let id = text_at(p, "toolCallId").unwrap_or_default();
                let name = text_at(p, "toolName").unwrap_or_default();
                let args = p.get("args").unwrap_or(&Value::Null);
                // status 是写这一行时的状态:pending / approved / completed,被拒或跑挂了才是错
                let failed = matches!(text_at(p, "status"), Some("failed" | "denied"));
                rp.open_assistant(ts);
                rp.tools
                    .push(tool_call_view(id.to_string(), name, args, None, failed));
            }
            "tool_result" => {
                let id = text_at(p, "toolCallId").unwrap_or_default();
                let mut parsed =
                    tool_result_parts(p.get("content").unwrap_or(&Value::Null), decode_images);
                // 截图类结果的图片单放在 images 里;不解码时它的占位不写进输出
                if let Some(images) = p.get("images") {
                    parsed
                        .images
                        .extend(content_parts(images, decode_images).images);
                }
                let failed = p.get("success").and_then(Value::as_bool) == Some(false);
                rp.fill_tool(id, Some(parsed.text), failed, parsed.images);
            }
            "sub_agent_start" => {
                let sub_id = text_at(p, "subSessionId").unwrap_or_default().to_string();
                // 行 id 是 `invoke_subagent_<调用 id>-sub-agent-start`;新版另记 modelToolUseId
                let row_id = text_at(&row, "id").unwrap_or_default();
                let call_id = text_at(p, "modelToolUseId")
                    .or_else(|| {
                        row_id
                            .strip_prefix("invoke_subagent_")?
                            .strip_suffix("-sub-agent-start")
                    })
                    .filter(|id| !id.is_empty())
                    .unwrap_or(sub_id.as_str())
                    .to_string();
                let name = text_at(p, "subAgentName").unwrap_or_default().to_string();
                let explanation = text_at(p, "explanation").unwrap_or_default().to_string();
                let input = p
                    .get("toolArgs")
                    .filter(|args| args.is_object())
                    .cloned()
                    .unwrap_or_else(|| {
                        json!({
                            "name": name,
                            "explanation": explanation,
                            "prompt": text_at(p, "prompt").unwrap_or_default(),
                        })
                    });
                let tool = text_at(p, "toolName").unwrap_or(SUB_AGENT_TOOL);
                let mut view = tool_call_view(call_id.clone(), tool, &input, None, false);
                if is_safe_id(&sub_id)
                    && session_dir.is_some_and(|dir| sub_file(dir, &sub_id).is_file())
                {
                    view.child_id = Some(sub_id.clone());
                }
                rp.open_assistant(ts);
                rp.tools.push(view);
                sub_agents.push(SubAgentCall {
                    sub_id,
                    call_id,
                    name,
                    explanation,
                });
            }
            "sub_agent_complete" => {
                let sub_id = text_at(p, "subSessionId").unwrap_or_default();
                let Some(call) = sub_agents.iter().find(|call| call.sub_id == sub_id) else {
                    continue;
                };
                let failed = text_at(p, "status") != Some("success");
                let output = text_at(p, "response")
                    .or_else(|| text_at(p, "errorMessage"))
                    .map(String::from);
                rp.fill_tool(&call.call_id, output, failed, Vec::new());
            }
            // 给模型看的上下文(`<session_context>` 一类):不是对话,收成 Meta
            "agent_note" => {
                if let Some(content) = text_at(p, "content") {
                    rp.push(meta_msg(content, ts));
                }
            }
            // 系统提示、回合边界、用量、授权、上下文占用、steering 引用、压缩标记
            "session_start"
            | "session_metadata"
            | "session_event"
            | "turn_start"
            | "turn_end"
            | "usage_summary"
            | "pending_interaction"
            | "interaction_resolved"
            | "steering_inclusion"
            | "tombstone" => {}
            _ => unknown += 1,
        }
    }
    rp.flush();
    Ok(Parsed {
        messages: rp.messages,
        unknown,
        sub_agents,
    })
}

/// 子代理是怎么派出去的:父会话里那一行 sub_agent_start
struct SubAgentStart {
    prompt: String,
    explanation: String,
    ts: i64,
}

/// 在父会话的 messages.jsonl 里找派出这个子代理的那一行。只解析含这个 id 的行:父会话的
/// 转录可能有好几 MB。父会话的转录不在按没找到,读不出报错(同 `read_sidecar`)
fn find_sub_agent_start(session_dir: &Path, sub_id: &str) -> io::Result<Option<SubAgentStart>> {
    let file = match fs::File::open(session_dir.join(MESSAGES_FILE)) {
        Ok(file) => file,
        Err(e) if is_absent(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    for row in jsonl_rows_containing::<Value, _>(BufReader::new(file), sub_id) {
        let Some(row) = row? else {
            continue;
        };
        let p = row.get("payload").unwrap_or(&Value::Null);
        if text_at(p, "type") == Some("sub_agent_start")
            && text_at(p, "subSessionId") == Some(sub_id)
        {
            return Ok(Some(SubAgentStart {
                prompt: text_at(p, "prompt").unwrap_or_default().to_string(),
                explanation: text_at(p, "explanation").unwrap_or_default().to_string(),
                ts: row.get("timestamp").map(to_epoch_ms).unwrap_or(0),
            }));
        }
    }
    Ok(None)
}

/// 子代理的转录,开头补上派活那句话(它只记在父会话里),seq 已回填
fn parse_sub_session(
    session_dir: &Path,
    path: &Path,
    sub_id: &str,
    decode_images: bool,
) -> Result<(Parsed, Option<SubAgentStart>)> {
    let mut parsed = parse_rows(path, Some(session_dir), decode_images)?;
    // 报错写明是父会话的转录:子会话自己的文件是好的
    let start = find_sub_agent_start(session_dir, sub_id)
        .map_err(|e| unreadable(&session_dir.join(MESSAGES_FILE), e))?;
    if let Some(start) = start.as_ref().filter(|s| !s.prompt.is_empty()) {
        parsed
            .messages
            .insert(0, text_msg(Role::User, &start.prompt, start.ts));
    }
    assign_seq(&mut parsed.messages);
    Ok((parsed, start))
}

/// 主会话派出去的子代理(转录在的)作侧链;子代理自己再派的不往下挂
fn sidechains(path: &Path, calls: &[SubAgentCall]) -> Vec<SidechainInfo> {
    let Some(dir) = path.parent().filter(|_| sub_parent_dir(path).is_none()) else {
        return Vec::new();
    };
    calls
        .iter()
        .filter(|call| is_safe_id(&call.sub_id) && sub_file(dir, &call.sub_id).is_file())
        .map(|call| SidechainInfo {
            id: call.sub_id.clone(),
            agent_type: Some(call.name.clone()).filter(|n| !n.is_empty()),
            description: Some(call.explanation.clone()).filter(|d| !d.is_empty()),
            tool_use_id: Some(call.call_id.clone()),
            session_id: Some(call.sub_id.clone()),
        })
        .collect()
}

fn build_meta(
    r: &SessionFileRef,
    side: &Sidecar,
    title: &str,
    placeholder: bool,
    messages: &[TranscriptMessage],
) -> SessionMeta {
    let stamps = || messages.iter().filter_map(|m| m.timestamp);
    let first = stamps().min().unwrap_or(0);
    let last = stamps().max().unwrap_or(0);
    SessionMeta {
        key: session_key(AgentId::Kiro, "", &r.native_id),
        host: String::new(),
        id: r.native_id.clone(),
        agent: AgentId::Kiro,
        title: session_title(title, placeholder, messages),
        project_path: side.cwd.clone(),
        project_name: project_name_of(&side.cwd),
        file_path: r.file_path.clone(),
        created_at: [side.created_ms, first, r.mtime_ms]
            .into_iter()
            .find(|t| *t > 0)
            .unwrap_or(0),
        updated_at: match side.updated_ms.max(last) {
            t if t > 0 => t,
            _ => r.mtime_ms,
        },
        message_count: messages
            .iter()
            .filter(|m| m.kind == MessageKind::Text)
            .count() as i64,
        size_bytes: r.size,
        git_branch: None,
        model: side.model.clone(),
        tokens_used: None,
        archived: false,
        source: None,
        spawned: false,
        favorite: false,
        pinned: false,
    }
}

impl AgentAdapter for KiroV3Adapter {
    fn agent(&self) -> AgentId {
        AgentId::Kiro
    }

    fn list_session_files(&self) -> Result<Vec<SessionFileRef>> {
        let mut refs = Vec::new();
        for dir in session_dirs(&self.root)? {
            refs.extend(session_ref(&dir.join(MESSAGES_FILE))?);
            for file in sub_files(&dir)? {
                refs.extend(session_ref(&file)?);
            }
        }
        Ok(refs)
    }

    fn file_ref(&self, path: &Path) -> Option<SessionFileRef> {
        session_ref(path).ok().flatten()
    }

    fn parse_session(&self, r: &SessionFileRef) -> Result<ParsedSession> {
        let (meta, parsed) = self.parse(r, true)?;
        Ok(ParsedSession::derive(
            meta,
            &parsed.messages,
            parsed.unknown,
        ))
    }

    fn parse_transcript(&self, r: &SessionFileRef) -> Result<ParsedTranscript> {
        let (meta, parsed) = self.parse(r, false)?;
        Ok(ParsedTranscript {
            meta,
            sidechains: sidechains(Path::new(&r.file_path), &parsed.sub_agents),
            mainline: parsed.messages,
            unknown_line_count: parsed.unknown,
        })
    }

    fn load_sidechain(
        &self,
        r: &SessionFileRef,
        sidechain_id: &str,
    ) -> Result<Vec<TranscriptMessage>> {
        let path = Path::new(&r.file_path);
        let dir = match path.parent() {
            Some(dir) if sub_parent_dir(path).is_none() && is_safe_id(sidechain_id) => dir,
            _ => return Ok(Vec::new()),
        };
        let file = sub_file(dir, sidechain_id);
        if !file.is_file() {
            return Ok(Vec::new());
        }
        Ok(parse_sub_session(dir, &file, sidechain_id, true)?
            .0
            .messages)
    }

    /// 子代理挂到派它的会话下面(它的转录就在会话目录的 sub-executions/ 里)
    fn parent_in_path(&self) -> Option<super::ParentInPath> {
        Some(sub_parent_id)
    }

    fn session_paths(&self, meta: &SessionMeta) -> Vec<String> {
        let path = Path::new(&meta.file_path);
        if sub_parent_dir(path).is_some() {
            return vec![meta.file_path.clone()];
        }
        // 会话是整个会话目录(session.json、子代理、工具输出、快照),整目录进废纸篓
        match path.parent() {
            Some(dir)
                if name_of(path) == Some(MESSAGES_FILE) && is_session_dir(dir).unwrap_or(false) =>
            {
                vec![dir.to_string_lossy().into_owned()]
            }
            _ => vec![meta.file_path.clone()],
        }
    }

    fn cleanup_paths(&self, meta: &SessionMeta) -> Option<Vec<String>> {
        Some(self.session_paths(meta))
    }

    /// v2 的形态(`cli` 目录本身,或里面有 `cli` / `sessions/cli`)照旧交给 kiro.rs 的实例:远程
    /// 挂载点 `.kiro/sessions/cli` 在同步落盘前就要按形状判给它。两代都有的 `~/.kiro` 因此也归 v2,
    /// 只有 v3 会话目录的才归这里(读不出的目录跳过,见 `has_session_dir`)
    fn claims_custom_root(&self, dir: &Path) -> bool {
        if name_of(dir) == Some(V2_DIR)
            || dir.join(V2_DIR).is_dir()
            || dir.join("sessions").join(V2_DIR).is_dir()
        {
            return false;
        }
        has_session_dir(&Self::from_custom_dir(dir.to_path_buf()).root)
    }

    fn with_custom_root(&self, dir: PathBuf) -> Box<dyn AgentAdapter> {
        Box::new(Self::from_custom_dir(dir))
    }

    fn data_roots(&self) -> Vec<PathBuf> {
        vec![self.root.clone()]
    }

    fn homes(&self) -> Vec<PathBuf> {
        self.home.iter().cloned().collect()
    }
}
