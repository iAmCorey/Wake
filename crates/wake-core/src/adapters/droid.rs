use super::parse_utils::*;
use super::AgentAdapter;
use crate::models::*;
use anyhow::Result;
use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Droid(Factory 的 coding agent,issue #89):命令行与桌面端都把会话写在
/// `<家目录>/.factory/sessions/<工作目录转义>/<会话 id>.jsonl`,旁边一份 `<id>.settings.json`(模型、
/// 累计 token、归档时间、标签;droid 改它时还留一份 `.bak`)。目录名是工作目录里所有非字母数字
/// 字符换成 `-`(Claude Code 同一种有损编码),工作目录取首行;老版本把会话直接放在 sessions 根下,
/// `/btw` 旁问在 `btw/` 里,会话附件在根下以会话 id 命名的目录里。`FACTORY_HOME_OVERRIDE` 挪的是
/// 整个家目录(Entire 的集成照它找),`FACTORY_SESSIONS_HOME` 只挪会话:droid 1.34.0 在
/// `<FACTORY_SESSIONS_HOME,没设退 FACTORY_HOME_OVERRIDE、再退家目录>/.factory/sessions` 找会话
/// (两个都没写进文档)。
///
/// 每行一条记录:首行 `session_start`(标题、工作目录;改名时 droid 就地重写这一行),之后是
/// `message`(`{id, timestamp, message: {role, content}}`,content 是 Anthropic 形的内容块:text /
/// thinking / tool_use / tool_result / image / document)、`compaction_state`(压缩摘要),以及
/// `KNOWN_SKIP` 里那几种。谁说的照 droid 自己的判法(`Flags::said`):用户角色里 `visibility` 不是
/// `llm_only`、不是改名消息才算提问;只给模型看的上下文(工具清单、skill 清单写在 `<system-reminder>`
/// 里)、hook 的运行记录、系统提示都收成隐藏的系统内容。
///
/// 父子关系都写在子会话的首行(`Links`):Task 派出去的子代理记 `callingSessionId` /
/// `callingToolUseId`,Missions 的 worker 记 `decompSessionType: "worker"` 与所属 mission,fork
/// (`droid --fork`)与 `/btw` 旁问记 `parent`。fork 把源会话到分叉点为止的记录原样复制过来,
/// `forkedAtMessageId` 是复制来的最后一条,到它为止折成一条,时间与来源从它之后算;源会话的转录
/// 不在这个位置里了(删了,或这里只有 fork)就不折——这份是那段对话仅存的一份(Claude 分支同一规矩)。
///
/// 格式来源:droid 1.34.0 程序里的 schema 与 fork 的代码、kooky 的 Droid 扫描、Entire 与 SpecStory
/// 的解析器;本机跑出过一个会话(没有订阅,只有提问、hook 记录、系统提示与一次换模型服务商的转写),
/// 助手回复与工具调用的形状**未经真机验证**,fixture 合成。
pub struct DroidAdapter {
    /// sessions 目录
    root: PathBuf,
    /// `.factory` 目录(skill 在它下面);直接选中 sessions 或某个项目目录的自定义根没有
    home: Option<PathBuf>,
    /// 首行里的父子关系:写下就不变(改名只改标题),读成功一次就一直用到文件不在——父子关系每批
    /// 监听都要把全部会话问一遍
    links: Mutex<HashMap<PathBuf, Arc<Links>>>,
    /// 有没有对话,按转录的戳缓存:列表、监听、MCP 翻页都要问
    conversations: StampCache<bool>,
}

impl DroidAdapter {
    pub fn new() -> Self {
        let default = super::home_dir().unwrap_or_default().join(".factory");
        // 与其他 env 覆盖一致:探到会话才采信(Dock 启动与 shell 启动看到的环境常常不同)。
        // 设置与 skill 跟着家目录走,会话另可由 FACTORY_SESSIONS_HOME 挪走
        let factory = |var: &str| {
            super::env_dir(var)
                .map(|dir| dir.join(".factory"))
                .filter(|home| project_tree_has_session(&home.join("sessions"), AgentId::Droid))
        };
        let home = factory("FACTORY_HOME_OVERRIDE").unwrap_or(default);
        let sessions = factory("FACTORY_SESSIONS_HOME").unwrap_or_else(|| home.clone());
        Self::at(sessions.join("sessions"), Some(home))
    }

    fn at(root: PathBuf, home: Option<PathBuf>) -> Self {
        Self {
            root,
            home,
            links: Mutex::default(),
            conversations: StampCache::default(),
        }
    }

    /// 监听报来的路径对应哪份转录:sessions 根下一两层的 `.jsonl`;settings 的事件换成同会话的转录,
    /// `.bak` 备份与附件不算
    fn transcript_of(&self, path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?.to_str()?;
        let transcript = match name.strip_suffix(".settings.json") {
            Some(id) => path.with_file_name(format!("{id}.jsonl")),
            None => path.to_path_buf(),
        };
        let depth = transcript
            .strip_prefix(&self.root)
            .ok()?
            .components()
            .count();
        ((1..=2).contains(&depth) && is_transcript(&transcript)).then_some(transcript)
    }

    /// 转录的引用:有对话才算会话;settings 的戳并进去——它单独变了(换模型、token、归档)全量扫描
    /// 也认得出。fork 折不折复制来的那段跟着源会话在不在变,文件却没动,也并进去(折着的多算 1)。
    /// `all` 见 `folds_inherited`
    fn session_ref(&self, transcript: &Path, all: Option<&[PathBuf]>) -> Option<SessionFileRef> {
        let mut r = default_file_ref(AgentId::Droid, transcript)?;
        let talked = self
            .conversations
            .get(transcript, Some((r.mtime_ms, r.size)), |p| {
                Ok(has_conversation(p))
            })
            .map_or(true, |talked| *talked);
        if !talked {
            return None;
        }
        fold_stamp(&mut r, &settings_path(transcript));
        if self.folds_inherited(transcript, all) {
            r.size += 1;
        }
        Some(r)
    }

    /// 首行里的父子关系(见 `links` 字段);首行还没写完(解不开)不记,下次再读
    fn links(&self, path: &Path) -> std::io::Result<Arc<Links>> {
        if let Some(links) = self.links.lock().unwrap().get(path) {
            return Ok(links.clone());
        }
        let head = match read_head(path) {
            Ok(head) => head,
            Err(e) if is_absent(&e) => return Ok(Arc::default()),
            Err(e) => return Err(e),
        };
        let Some(head) = head else {
            return Ok(Arc::default());
        };
        let links = Arc::new(head.links);
        self.links
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), links.clone());
        Ok(links)
    }

    /// fork 复制来的那段折不折:源会话的转录还在这个位置里才折——源会话没了(删了,或这个位置里只有
    /// fork),这份就是那段对话仅存的一份,照原样列出(Claude 分支、Alma 同一规矩)。`all` 是这一轮
    /// 已经列出的全部转录,没给就现列;列不出来按还在算(折着是常态,别因一次读不出就整段展开)
    fn folds_inherited(&self, transcript: &Path, all: Option<&[PathBuf]>) -> bool {
        let Ok(links) = self.links(transcript) else {
            return false;
        };
        if !links.forked {
            return false;
        }
        // 首行没记从哪分出来的:不知道源会话在不在,照常折
        let Some(source) = links.parent.as_deref() else {
            return true;
        };
        let listed;
        let all = match all {
            Some(all) => all,
            None => match transcripts(&self.root) {
                Ok(found) => {
                    listed = found;
                    &listed
                }
                Err(_) => return true,
            },
        };
        all.iter()
            .any(|t| t.file_stem() == Some(OsStr::new(source)))
    }

    /// 派活的工具调用 → 它派出去的子代理(子代理的首行记着派它的会话与那次调用)。按整棵树找:子代理
    /// 按自己的工作目录归档,未必和派它的会话在同一个文件夹
    fn link_children(&self, id: &str, messages: &mut [TranscriptMessage]) {
        if messages.iter().all(|m| m.tool_calls.is_empty()) {
            return;
        }
        let mut children = HashMap::new();
        for path in transcripts(&self.root).unwrap_or_default() {
            let (Some(child), Ok(links)) = (path.file_stem(), self.links(&path)) else {
                continue;
            };
            if let (Some(call), Some(parent)) = (&links.calling_tool, &links.parent) {
                if parent == id {
                    children.insert(call.clone(), child.to_string_lossy().into_owned());
                }
            }
        }
        for call in messages.iter_mut().flat_map(|m| m.tool_calls.iter_mut()) {
            if let Some(child) = children.get(&call.id) {
                call.child_id = Some(child.clone());
            }
        }
    }

    fn parse(
        &self,
        r: &SessionFileRef,
        decode_images: bool,
    ) -> Result<(SessionMeta, DroidParse, TokenKinds)> {
        let path = Path::new(&r.file_path);
        let fold = self.folds_inherited(path, None);
        let parsed = parse_droid_jsonl(path, decode_images, fold)?;
        let settings = read_settings(path)?;
        Ok((build_meta(r, &parsed, &settings), parsed, settings.tokens))
    }
}

/// 不是对话内容的记录(droid 1.34.0 会话文件记录联合里的其余几种):静默跳过、不计 unknown
const KNOWN_SKIP: &[&str] = &[
    "todo_state",
    "agent_turn_outcome",
    "message_reaction",
    "deferred_tools_loaded",
    "attention_request",
    "queued_ask_user",
    "workstream_invite_summary",
];

fn is_transcript(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jsonl")
}

/// sessions 根下的转录:`<项目目录>/<id>.jsonl`、`btw/<id>.jsonl`、老版本直接放在根下的
/// `<id>.jsonl`。只看目录项的名字与类型,不 stat;附件目录(`<id>/attachments`)里没有 `.jsonl`。
/// 按路径排序。根不在是没有会话;列不出(权限、断开的网络盘)报错——当成空的,全量扫描会把这一家
/// 的会话当成已删、整批清掉,父子关系也会被解开。列的过程中消失的项目目录跳过
fn transcripts(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if is_absent(&e) => return Ok(found),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            let inner = match fs::read_dir(&path) {
                Ok(inner) => inner,
                Err(e) if is_absent(&e) => continue,
                Err(e) => return Err(e),
            };
            for inner in inner {
                let path = inner?.path();
                if is_transcript(&path) {
                    found.push(path);
                }
            }
        } else if is_transcript(&path) {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// droid 的会话 id 是 UUID(`8-4-4-4-12` 位十六进制)
fn is_session_id(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// 装着这个 sessions 目录的"会话家目录":droid 在 `<它>/.factory/sessions` 下找会话。根本身或它的
/// 上一层(选的是某个项目目录)叫 sessions、再上一层叫 `.factory` 才认
fn sessions_home(root: &Path) -> Option<&Path> {
    root.ancestors()
        .take(2)
        .find(|dir| {
            dir.file_name() == Some(OsStr::new("sessions"))
                && dir.parent().and_then(Path::file_name) == Some(OsStr::new(".factory"))
        })?
        .parent()?
        .parent()
}

fn settings_path(transcript: &Path) -> PathBuf {
    transcript.with_extension("settings.json")
}

/// 子会话首行里的父子关系
#[derive(Default)]
struct Links {
    /// 挂在哪个会话下:派它的会话(子代理)> 所属 mission(worker)> fork / 旁问的源会话
    parent: Option<String>,
    /// 派它的那次工具调用(子代理)
    calling_tool: Option<String>,
    /// agent 派出去的(子代理、mission 的 worker):不是用户开的,随父会话删
    spawned: bool,
    /// fork / 旁问:开头原样复制了源会话(`parent`)到分叉点为止的记录
    forked: bool,
}

#[derive(Default)]
struct Head {
    title: String,
    cwd: String,
    /// fork 复制过来的最后一条记录的 id
    forked_at: Option<String>,
    links: Links,
}

/// 首行 `session_start` 里用得上的字段。只反序列化这几个:子代理的首行带着整段任务说明
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct HeadRow {
    #[serde(rename = "type")]
    typ: String,
    title: Option<String>,
    session_title: Option<String>,
    cwd: Option<String>,
    last_cwd: Option<String>,
    parent: Option<String>,
    forked_at_message_id: Option<String>,
    calling_session_id: Option<String>,
    calling_tool_use_id: Option<String>,
    decomp_session_type: Option<String>,
    decomp_mission_id: Option<String>,
    /// 早年的写法把字段包在 `session` 里(SpecStory 的样例)
    session: Option<Box<HeadRow>>,
}

impl HeadRow {
    /// 修剪过、非空的字段,自己没有就看包在 `session` 里的
    fn field(&self, get: impl Fn(&HeadRow) -> &Option<String>) -> Option<String> {
        let own = |row: &HeadRow| {
            get(row)
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        own(self).or_else(|| self.session.as_deref().and_then(own))
    }

    fn into_head(self) -> Option<Head> {
        if self.typ != "session_start" {
            return None;
        }
        let calling = self.field(|r| &r.calling_session_id);
        let mission = (self.decomp_session_type.as_deref() == Some("worker"))
            .then(|| self.field(|r| &r.decomp_mission_id))
            .flatten();
        let spawned = calling.is_some() || mission.is_some();
        let forked_at = self.field(|r| &r.forked_at_message_id);
        Some(Head {
            // 老会话的改名写在 sessionTitle,它压过自动起的 title(kooky 同一判法)
            title: self
                .field(|r| &r.session_title)
                .or_else(|| self.field(|r| &r.title))
                .unwrap_or_default(),
            // 会话后来换过目录的,droid 续会话、fork 都用 lastCwd
            cwd: self
                .field(|r| &r.last_cwd)
                .or_else(|| self.field(|r| &r.cwd))
                .unwrap_or_default(),
            links: Links {
                parent: calling.or(mission).or_else(|| self.field(|r| &r.parent)),
                calling_tool: self.field(|r| &r.calling_tool_use_id),
                spawned,
                forked: forked_at.is_some(),
            },
            forked_at,
        })
    }
}

/// 首行;不是 `session_start`、还没写完(解不开)给 None
fn read_head(path: &Path) -> std::io::Result<Option<Head>> {
    let first = jsonl_rows::<HeadRow, _>(BufReader::new(fs::File::open(path)?))
        .next()
        .transpose()?
        .flatten();
    Ok(first.and_then(HeadRow::into_head))
}

/// message 记录内层里判断"谁说的"的几个标志(只反序列化这些)
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Flags {
    role: String,
    system_notice: Option<bool>,
    hook_event_name: Option<IgnoredAny>,
    session_rename: Option<IgnoredAny>,
    hidden_from_user_views: Option<bool>,
    is_user_visible: Option<bool>,
    visibility: Option<String>,
    /// 这句话从哪个入口来的(cli_tui、desktop、cli_exec、slack……)
    user_message_source: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Said {
    /// 人说的话
    Prompt,
    /// 助手回复
    Reply,
    /// 隐藏的系统内容
    Hidden,
    /// 表外的角色
    Other,
}

impl Flags {
    /// droid 自己的判法:用户角色里 `visibility` 不是 `llm_only`、不是改名消息才算提问;再除掉
    /// hook 的运行记录、系统提示(`systemNotice`,助手角色也有)、只给用户看的界面记录
    /// (`user_only`)与标了对用户隐藏的。列表判断有没有对话与解析共用它
    fn said(&self) -> Said {
        let notice = self.system_notice == Some(true);
        match self.role.as_str() {
            "assistant" if notice => Said::Hidden,
            "assistant" => Said::Reply,
            "user"
                if notice
                    || self.hook_event_name.is_some()
                    || self.session_rename.is_some()
                    || self.hidden_from_user_views == Some(true)
                    || self.is_user_visible == Some(false)
                    || matches!(self.visibility.as_deref(), Some("llm_only" | "user_only")) =>
            {
                Said::Hidden
            }
            "user" => Said::Prompt,
            _ => Said::Other,
        }
    }
}

/// 有没有对话:读到第一句人说的话或助手回复就停。只有首行(开了没说话)、或者只有 hook 记录与
/// 上下文的不列(droid 自己的会话列表也不列只有一行的);读不出来、有写到一半的行都按有算
fn has_conversation(path: &Path) -> bool {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Probe {
        #[serde(rename = "type")]
        typ: String,
        message: Option<Flags>,
    }
    let Ok(file) = fs::File::open(path) else {
        return true;
    };
    for row in jsonl_rows::<Probe, _>(BufReader::new(file)) {
        let Ok(Some(row)) = row else {
            return true;
        };
        if row.typ == "message"
            && row
                .message
                .is_some_and(|m| matches!(m.said(), Said::Prompt | Said::Reply))
        {
            return true;
        }
    }
    false
}

/// `<id>.settings.json` 里用得上的几样
#[derive(Default)]
struct Settings {
    model: Option<String>,
    /// 会话自己调用的累计,按类别分开(droid 不逐次记)
    tokens: TokenKinds,
    archived: bool,
}

/// 读不出(I/O)报错,让这次解析失败、下一轮再来;不在、写坏了当成没有——droid 每一轮都重写它,
/// 写坏的那份很快就被盖掉,文件戳一变引用跟着变
fn read_settings(transcript: &Path) -> std::io::Result<Settings> {
    let text = match fs::read_to_string(settings_path(transcript)) {
        Ok(text) => text,
        Err(e) if is_absent(&e) || e.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(Settings::default())
        }
        Err(e) => return Err(e),
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return Ok(Settings::default());
    };
    // 会话自己调用的累计(不含它派出去的子代理,那个是 inclusiveTokenUsage)。thinkingTokens 是
    // outputTokens 里的一部分、factoryCredits 是计费点数,都不加
    let usage = v.get("tokenUsage");
    let count = |key: &str| {
        usage
            .and_then(|u| u.get(key))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let tokens = TokenKinds::exclusive(
        count("inputTokens"),
        count("outputTokens"),
        count("cacheCreationTokens"),
        count("cacheReadTokens"),
    );
    Ok(Settings {
        // 自带 key 的模型 id 带 `custom:` 前缀
        model: text_at(&v, "model").map(|m| m.strip_prefix("custom:").unwrap_or(m).to_string()),
        tokens,
        archived: v.get("archivedAt").is_some_and(|at| !at.is_null()),
    })
}

/// 会话从哪个入口来的(第一句提问的 `userMessageSource`),挂个短名。命令行与桌面端都标出来
/// (Codex 同样给命令行挂 CLI),两边一眼分得清
fn surface_label(source: &str) -> String {
    match source {
        "cli_tui" => "CLI",
        "cli_exec" => "exec",
        "cli_acp" => "ACP",
        "desktop" => "Desktop",
        "web" => "Web",
        "ios" => "iOS",
        "slack" => "Slack",
        "jira" => "Jira",
        "linear" => "Linear",
        "microsoft-teams" => "Microsoft Teams",
        "google-chat" => "Google Chat",
        "imessage" => "iMessage",
        "sessions_api" | "api" => "API",
        "sdk" => "SDK",
        other => other,
    }
    .to_string()
}

/// droid 自己把这几种入口算作自动化(定时任务、readiness、wiki 生成):不是人开的会话
fn automated(source: &str) -> bool {
    matches!(
        source,
        "automation"
            | "readiness-remediation"
            | "readiness-evaluation"
            | "wiki-generation"
            | "wiki-ci-setup"
    )
}

#[derive(Default)]
struct DroidParse {
    head: Head,
    messages: Vec<TranscriptMessage>,
    /// 第一句提问的入口
    surface: Option<String>,
    created_at: i64,
    updated_at: i64,
    unknown_lines: u32,
}

/// 用户角色的记录与助手写的系统提示:工具结果回填;人说的话照常一条(垫在前面的 `<system-reminder>`
/// 切成一条隐藏内容),其余整条收成隐藏的系统内容
fn user_record(
    out: &mut DroidParse,
    tools: &HashMap<String, (usize, usize)>,
    flags: &Flags,
    content: &Value,
    ts: i64,
    decode_images: bool,
) {
    for block in content.as_array().into_iter().flatten() {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            fill_tool_result(&mut out.messages, tools, block, decode_images);
        }
    }
    let prompt = flags.said() == Said::Prompt;
    // tool_result 块不算正文(content_parts 不收它们);隐藏内容里的图片不解,解了也看不到
    let body = content_parts(content, decode_images && prompt);
    if body.text.trim().is_empty() && body.images.is_empty() {
        return;
    }
    if !prompt {
        out.messages.push(meta_msg(&body.text, ts));
        return;
    }
    if out.surface.is_none() {
        out.surface = flags
            .user_message_source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    let ParsedContent { text, images } = push_leading_context(body, ts, &mut out.messages);
    if text.trim().is_empty() && images.is_empty() {
        return;
    }
    let mut asked = text_msg(Role::User, &text, ts);
    asked.kind = user_kind(after_image_placeholders(&text));
    asked.images = images;
    out.messages.push(asked);
}

fn assistant_record(
    out: &mut DroidParse,
    tools: &mut HashMap<String, (usize, usize)>,
    open_call: &mut Option<String>,
    msg: &Value,
    content: &Value,
    ts: i64,
    decode_images: bool,
) {
    let body = content_parts(content, decode_images);
    let mut thinking = Vec::new();
    let mut calls = Vec::new();
    for block in content.as_array().into_iter().flatten() {
        match block.get("type").and_then(Value::as_str) {
            Some("thinking" | "reasoning") => {
                if let Some(text) = text_at(block, "thinking").or_else(|| text_at(block, "text")) {
                    thinking.push(text);
                }
            }
            Some("tool_use") => calls.push(tool_call_view(
                block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                block.get("name").and_then(Value::as_str).unwrap_or(""),
                &decoded_arguments(block.get("input").unwrap_or(&Value::Null)),
                None,
                false,
            )),
            _ => {}
        }
    }
    // OpenAI / Chat Completions 系的模型没有 thinking 块,只留了推理摘要
    if thinking.is_empty() {
        if let Some(text) = text_at(msg, "openaiReasoningSummary")
            .or_else(|| text_at(msg, "chatCompletionReasoningContent"))
        {
            thinking.push(text);
        }
    }
    let empty = body.text.trim().is_empty()
        && body.images.is_empty()
        && thinking.is_empty()
        && calls.is_empty();
    if !empty {
        // 同一次模型调用拆成几行写的(内层 message.id 相同)并进同一条;别的调用各起一条
        let call_id = text_at(msg, "id").map(str::to_string);
        if call_id.is_none() || *open_call != call_id {
            out.messages.push(text_msg(Role::Assistant, "", ts));
        }
        let ix = merge_into_last_assistant(&mut out.messages, ts, body, &thinking.join("\n\n"));
        let reply = &mut out.messages[ix];
        if let Some(model) = text_at(msg, "modelId").or_else(|| text_at(msg, "model")) {
            reply.model = Some(model.to_string());
        }
        for call in calls {
            if !call.id.is_empty() {
                tools.insert(call.id.clone(), (ix, reply.tool_calls.len()));
            }
            reply.tool_calls.push(call);
        }
        *open_call = call_id;
    }
    // 早年的写法把工具结果跟在助手记录里
    for block in content.as_array().into_iter().flatten() {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            fill_tool_result(&mut out.messages, tools, block, decode_images);
        }
    }
}

/// `fold_inherited`:fork 复制来的那段折成一条(源会话还在,见 `DroidAdapter::folds_inherited`)
fn parse_droid_jsonl(path: &Path, decode_images: bool, fold_inherited: bool) -> Result<DroidParse> {
    let _budget = transcript_image_decode_budget(decode_images);
    let reader = BufReader::with_capacity(1 << 20, fs::File::open(path)?);
    let mut out = DroidParse::default();
    let mut tools: HashMap<String, (usize, usize)> = HashMap::new();
    // 上一条助手回复是哪次模型调用写的(内层 message.id)
    let mut open_call: Option<String> = None;
    // fork 复制来的那段到哪条为止(消息下标)
    let mut cut = 0;
    let mut first = true;
    for row in jsonl_values(reader) {
        let Some(row) = row? else {
            out.unknown_lines += 1;
            continue;
        };
        let typ = row.get("type").and_then(Value::as_str).unwrap_or("");
        if std::mem::take(&mut first) && typ == "session_start" {
            if let Some(head) = HeadRow::deserialize(&row).ok().and_then(HeadRow::into_head) {
                out.head = head;
            }
            continue;
        }
        let ts = row.get("timestamp").map(to_epoch_ms).unwrap_or(0);
        let mut at_cut = false;
        match typ {
            "message" => {
                let Some(msg) = row.get("message") else {
                    out.unknown_lines += 1;
                    continue;
                };
                let flags = Flags::deserialize(msg).unwrap_or_default();
                let content = msg.get("content").unwrap_or(&Value::Null);
                match flags.said() {
                    Said::Reply => assistant_record(
                        &mut out,
                        &mut tools,
                        &mut open_call,
                        msg,
                        content,
                        ts,
                        decode_images,
                    ),
                    Said::Prompt | Said::Hidden => {
                        open_call = None;
                        user_record(&mut out, &tools, &flags, content, ts, decode_images);
                    }
                    Said::Other => {
                        out.unknown_lines += 1;
                        continue;
                    }
                }
                at_cut = fold_inherited
                    && out.head.forked_at.is_some()
                    && text_at(&row, "id") == out.head.forked_at.as_deref();
            }
            "compaction_state" => {
                open_call = None;
                // 1.34 写 summaryText;早年的写法是 summary.body
                let summary = text_at(&row, "summaryText")
                    .or_else(|| row.get("summary").and_then(|s| text_at(s, "body")));
                if let Some(summary) = summary {
                    let mut compacted = text_msg(Role::System, summary, ts);
                    // 换了模型服务商时 droid 把对话按纯文本重写一遍交给新模型(`USER: …`),不是
                    // 摘要,收成隐藏内容;另一种 llm_summary(老记录不写)才是压缩摘要
                    compacted.kind =
                        if text_at(&row, "summaryKind") == Some("provider_switch_serialization") {
                            MessageKind::Meta
                        } else {
                            MessageKind::CompactSummary
                        };
                    out.messages.push(compacted);
                }
            }
            _ if KNOWN_SKIP.contains(&typ) => continue,
            _ => {
                out.unknown_lines += 1;
                continue;
            }
        }
        if ts > 0 {
            if out.created_at == 0 || ts < out.created_at {
                out.created_at = ts;
            }
            out.updated_at = out.updated_at.max(ts);
        }
        // fork 复制来的到这条为止,之后才是会话自己的:创建、更新时间与来源从这里重新算(还没说话的
        // fork 两个时间一起退回文件时间,更新时间不会早于创建时间)
        if at_cut {
            cut = out.messages.len();
            out.created_at = 0;
            out.updated_at = 0;
            out.surface = None;
        }
    }
    collapse_inherited(&mut out.messages, cut, "session");
    assign_seq(&mut out.messages);
    Ok(out)
}

fn build_meta(r: &SessionFileRef, parsed: &DroidParse, settings: &Settings) -> SessionMeta {
    let surface = parsed.surface.as_deref();
    SessionMeta {
        key: session_key(AgentId::Droid, "", &r.native_id),
        host: String::new(),
        id: r.native_id.clone(),
        agent: AgentId::Droid,
        title: session_title(&parsed.head.title, false, &parsed.messages),
        project_path: parsed.head.cwd.clone(),
        project_name: project_name_of(&parsed.head.cwd),
        file_path: r.file_path.clone(),
        created_at: if parsed.created_at > 0 {
            parsed.created_at
        } else {
            r.mtime_ms
        },
        updated_at: if parsed.updated_at > 0 {
            parsed.updated_at
        } else {
            r.mtime_ms
        },
        message_count: parsed
            .messages
            .iter()
            .filter(|m| m.kind == MessageKind::Text)
            .count() as i64,
        size_bytes: r.size,
        git_branch: None,
        // settings 记的是眼下用的模型;没有就取最后一条回复的(fork 复制来的已经折掉了)
        model: settings
            .model
            .clone()
            .or_else(|| parsed.messages.iter().rev().find_map(|m| m.model.clone())),
        tokens_used: Some(settings.tokens.total()).filter(|tokens| *tokens > 0),
        archived: settings.archived,
        source: surface.map(surface_label),
        spawned: parsed.head.links.spawned || surface.is_some_and(automated),
        favorite: false,
        pinned: false,
    }
}

impl AgentAdapter for DroidAdapter {
    fn agent(&self) -> AgentId {
        AgentId::Droid
    }

    fn list_session_files(&self) -> Result<Vec<SessionFileRef>> {
        let all = transcripts(&self.root)?;
        // 缓存只留还在的文件(没说过话的也留着:父子关系照样要问它们)
        let present: HashSet<&Path> = all.iter().map(PathBuf::as_path).collect();
        self.links
            .lock()
            .unwrap()
            .retain(|path, _| present.contains(path.as_path()));
        self.conversations.retain(|path| present.contains(path));
        Ok(all
            .iter()
            .filter_map(|t| self.session_ref(t, Some(&all)))
            .collect())
    }

    fn file_ref(&self, path: &Path) -> Option<SessionFileRef> {
        self.session_ref(&self.transcript_of(path)?, None)
    }

    /// 出现或消失的文件还牵动哪些会话的引用:settings 不在了,同会话转录的引用里就少了它的戳;转录
    /// 出现或消失,从它分出去的 fork 要重比——源会话在不在决定折不折复制来的那段
    fn ref_dependents(&self, path: &Path) -> Vec<PathBuf> {
        let Some(transcript) = self.transcript_of(path) else {
            return Vec::new();
        };
        if transcript != path {
            return [transcript].into_iter().filter(|t| t.is_file()).collect();
        }
        let Some(id) = transcript.file_stem() else {
            return Vec::new();
        };
        transcripts(&self.root)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                t != path
                    && self.links(t).is_ok_and(|links| {
                        links.forked && links.parent.as_deref().map(OsStr::new) == Some(id)
                    })
            })
            .collect()
    }

    fn parse_session(&self, r: &SessionFileRef) -> Result<ParsedSession> {
        let (meta, parsed, tokens) = self.parse(r, false)?;
        Ok(ParsedSession::derive(meta, &parsed.messages, parsed.unknown_lines).with_total(tokens))
    }

    fn parse_transcript(&self, r: &SessionFileRef) -> Result<ParsedTranscript> {
        let (meta, mut parsed, _) = self.parse(r, true)?;
        self.link_children(&r.native_id, &mut parsed.messages);
        Ok(ParsedTranscript {
            meta,
            mainline: parsed.messages,
            sidechains: Vec::new(),
            unknown_line_count: parsed.unknown_lines,
        })
    }

    fn manages_parent_links(&self) -> bool {
        true
    }

    /// 目录或首行读不出来(I/O)就是这一刻不知道,库里的关系原样保留
    fn parent_links(&self) -> Option<Vec<(String, String)>> {
        let mut pairs = Vec::new();
        for path in transcripts(&self.root).ok()? {
            let links = self.links(&path).ok()?;
            if let (Some(child), Some(parent)) = (path.file_stem(), &links.parent) {
                pairs.push((child.to_string_lossy().into_owned(), parent.clone()));
            }
        }
        Some(super::link_keys(
            AgentId::Droid,
            pairs
                .iter()
                .map(|(child, parent)| (child.as_str(), parent.as_str())),
        ))
    }

    /// 关系写在子会话自己的首行:多 location 下按子会话的胜出文件认边
    fn parent_links_in_child(&self) -> bool {
        true
    }

    /// fork 与 `/btw` 旁问是用户自己的对话,删原会话不带上它们;子代理与 worker 随父会话走。首行
    /// 读不出来按留下算:拿不准是不是子代理,就别跟着父会话一起删
    fn child_outlives_parent(&self, child_path: &str) -> bool {
        self.links(Path::new(child_path))
            .map_or(true, |links| !links.spawned)
    }

    fn session_paths(&self, meta: &SessionMeta) -> Vec<String> {
        let transcript = Path::new(&meta.file_path);
        let mut paths = vec![meta.file_path.clone()];
        paths.extend(
            [
                settings_path(transcript),
                transcript.with_extension("settings.json.bak"),
            ]
            .into_iter()
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned()),
        );
        // 附件在 sessions 根下以会话 id 命名的目录里(`<id>/attachments`)。只认 UUID 形状的 id:
        // 根下还有 `btw/` 与各项目目录,哪个转录恰好与它们同名也不能把它们当附件删
        let attachments = self.root.join(&meta.id);
        if is_session_id(&meta.id) && attachments.is_dir() {
            paths.push(attachments.to_string_lossy().into_owned());
        }
        paths
    }

    fn cleanup_paths(&self, meta: &SessionMeta) -> Option<Vec<String>> {
        Some(self.session_paths(meta))
    }

    /// `.factory`、它所在的家目录(FACTORY_HOME_OVERRIDE 那种)、sessions 目录或某个项目目录都行
    fn with_custom_root(&self, dir: PathBuf) -> Box<dyn AgentAdapter> {
        let (root, home) = if dir.join("sessions").is_dir() {
            (dir.join("sessions"), Some(dir))
        } else if dir.join(".factory").join("sessions").is_dir() {
            let home = dir.join(".factory");
            (home.join("sessions"), Some(home))
        } else {
            (dir, None)
        };
        Box::new(Self::at(root, home))
    }

    fn data_roots(&self) -> Vec<PathBuf> {
        vec![self.root.clone()]
    }

    fn homes(&self) -> Vec<PathBuf> {
        self.home.iter().cloned().collect()
    }

    /// droid 只在 `<会话家目录>/.factory/sessions` 里找会话(见 `sessions_home`)。本实例的会话不在
    /// 真实家目录下时,恢复要用 `FACTORY_SESSIONS_HOME` 指过去——只挪会话,登录与设置照旧。真实家
    /// 目录按 `dirs::home_dir` 算(与 droid 自己的 os.homedir 一致),不走认 WAKE_HOME 的
    /// `home_dir()`。选的目录不叫 `.factory` 的给不出,照默认位置恢复
    fn resume_env(&self) -> Vec<super::EnvVar> {
        let default = dirs::home_dir();
        sessions_home(&self.root)
            .filter(|home| Some(*home) != default.as_deref())
            .and_then(Path::to_str)
            .map(|home| vec![("FACTORY_SESSIONS_HOME", home.to_string())])
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn head(v: Value) -> Head {
        HeadRow::deserialize(&v)
            .ok()
            .and_then(HeadRow::into_head)
            .unwrap_or_default()
    }

    #[test]
    fn heads_follow_droid_and_older_layouts() {
        let sub = head(json!({
            "type": "session_start", "id": "s", "title": "auto", "sessionTitle": "renamed",
            "cwd": "/tmp/old", "lastCwd": "/tmp/proj", "parent": null,
            "callingSessionId": "p", "callingToolUseId": "toolu_1"
        }));
        assert_eq!(sub.title, "renamed");
        assert_eq!(sub.cwd, "/tmp/proj");
        assert_eq!(sub.links.parent.as_deref(), Some("p"));
        assert_eq!(sub.links.calling_tool.as_deref(), Some("toolu_1"));
        assert!(sub.links.spawned);

        let worker = head(json!({
            "type": "session_start", "id": "w", "title": "worker: x",
            "decompSessionType": "worker", "decompMissionId": "m"
        }));
        assert_eq!(worker.links.parent.as_deref(), Some("m"));
        assert!(worker.links.spawned);
        // orchestrator 自己不挂
        let orchestrator = head(json!({
            "type": "session_start", "id": "m", "title": "t",
            "decompSessionType": "orchestrator", "decompMissionId": "m"
        }));
        assert_eq!(orchestrator.links.parent, None);

        let fork = head(json!({
            "type": "session_start", "id": "f", "title": "t", "parent": "s",
            "forkedAtMessageId": "m3"
        }));
        assert_eq!(fork.links.parent.as_deref(), Some("s"));
        assert_eq!(fork.forked_at.as_deref(), Some("m3"));
        assert!(!fork.links.spawned);

        let nested = head(json!({
            "type": "session_start",
            "session": {"id": "n", "title": "Implement feature", "cwd": "/tmp/n"}
        }));
        assert_eq!(nested.title, "Implement feature");
        assert_eq!(nested.cwd, "/tmp/n");

        assert_eq!(head(json!({"type": "message"})).title, "");
    }

    #[test]
    fn records_are_classified_by_droids_own_rules() {
        let said = |v: Value| Flags::deserialize(&v).unwrap().said();
        assert!(said(json!({"role": "user", "userMessageSource": "cli_tui"})) == Said::Prompt);
        assert!(said(json!({"role": "assistant", "content": []})) == Said::Reply);
        assert!(said(json!({"role": "tool"})) == Said::Other);
        for hidden in [
            json!({"role": "user", "visibility": "llm_only"}),
            json!({"role": "user", "visibility": "user_only", "hookEventName": "Stop"}),
            json!({"role": "user", "systemNotice": true, "visibility": "user_only"}),
            json!({"role": "assistant", "systemNotice": true}),
            json!({"role": "user", "sessionRename": {"title": "x"}}),
            json!({"role": "user", "hiddenFromUserViews": true}),
            json!({"role": "user", "isUserVisible": false}),
        ] {
            assert!(said(hidden.clone()) == Said::Hidden, "{hidden}");
        }
    }

    #[test]
    fn surfaces_get_short_labels_and_automations_are_not_people() {
        assert_eq!(surface_label("cli_tui"), "CLI");
        assert_eq!(surface_label("cli_exec"), "exec");
        assert_eq!(surface_label("desktop"), "Desktop");
        assert_eq!(surface_label("something-new"), "something-new");
        assert!(automated("automation"));
        assert!(automated("wiki-generation"));
        assert!(!automated("slack"));
        assert!(!automated("cli_tui"));
    }

    #[test]
    fn attachment_folders_need_a_session_shaped_name() {
        assert!(is_session_id("9e30b4c4-7680-4760-9821-4aa6af39a85c"));
        assert!(is_session_id("D0000001-AAAA-BBBB-CCCC-000000000001"));
        for name in [
            "btw",
            "",
            "-Users-tester-Github-wakefx",
            "9e30b4c4-7680-4760-9821-4aa6af39a85",
            "9e30b4c4_7680-4760-9821-4aa6af39a85c",
            "9e30b4c4-7680-4760-9821-4aa6af39a85g",
        ] {
            assert!(!is_session_id(name), "{name}");
        }
    }

    #[test]
    fn sessions_home_is_the_folder_holding_dot_factory() {
        let home = Path::new("/work/profile");
        let sessions = home.join(".factory").join("sessions");
        assert_eq!(sessions_home(&sessions), Some(home));
        // 选的是其中某个项目目录
        assert_eq!(sessions_home(&sessions.join("-work-proj")), Some(home));
        // 目录不叫 .factory:droid 的环境变量表达不了
        assert_eq!(sessions_home(Path::new("/backup/droid/sessions")), None);
        assert_eq!(
            sessions_home(Path::new("/backup/sessions/-work-proj/x")),
            None
        );
    }
}
