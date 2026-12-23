//! 工具调用归类(2026-12-17,阅读区工具段改版):各家 agent 的工具名不同——Bash / shell /
//! exec_command、Edit / Write / apply_patch、Read / view、Grep / Glob / search、WebSearch /
//! WebFetch、Task / spawn_agent……——全在这一张表里认成几类,阅读区按类写概括("Read a file,
//! edited 2 files, ran a command")、挑图标、算增减行数。**只有这一处**:别处要认工具名就来问它。
//!
//! 不认识的不猜:归 `Other`,显示原名。MCP 工具去掉 `mcp__` 前缀,写成 "server · tool"。增减
//! 行数从工具输入算(old/new、patch 文本、整份写入的内容),算不出给 None,不写 0。

use serde_json::Value;

/// 工具调用的类别。阅读区按它挑动词、图标与概括的说法
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolKind {
    /// 跑命令(Bash、shell、exec_command、run_terminal_cmd……)
    Run,
    /// 读文件
    Read,
    /// 在代码里搜(Grep、Glob、codebase_search……)
    Search,
    /// 改文件(Edit、Write、apply_patch……)
    Edit,
    /// 网页搜索
    WebSearch,
    /// 打开网页
    Fetch,
    /// 派子代理(Task、Agent、spawn_agent)
    Agent,
    /// 更新待办 / 计划
    Plan,
    /// MCP 工具
    Mcp,
    /// 不认识的工具
    Other,
}

/// 一次工具调用归类后的样子
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInfo {
    pub kind: ToolKind,
    /// 显示名:MCP 是 "server · tool",不认识的是原名;认得的类别为空(阅读区按类别写动词)
    pub name: String,
    /// 动作的对象:文件路径(相对项目目录)、命令、搜索词、网址、子代理的任务……可能为空
    pub object: String,
    /// 改到的文件(Edit 类;apply_patch 一次可以改几个)
    pub files: Vec<String>,
    /// 增减行数(Edit 类;算不出为 None)
    pub added: Option<u32>,
    pub removed: Option<u32>,
    /// Run 类的完整命令(详情里写 `$ 命令`)
    pub command: Option<String>,
}

/// 差异里的一行
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Added(String),
    Removed(String),
    /// apply_patch 一次改几个文件时的文件名行
    File(String),
}

/// 归类。`input` 是工具输入原文(多半是 JSON;Codex 的 apply_patch / exec 是纯文本),
/// `preview` 是适配器给的一行预览,`project_root` 用来把路径写成相对的
pub fn classify(name: &str, input: Option<&str>, preview: &str, project_root: &str) -> ToolInfo {
    let parsed: Option<Value> = input.and_then(|raw| serde_json::from_str(raw).ok());
    let obj = parsed.as_ref().and_then(Value::as_object);
    let field = |keys: &[&str]| -> Option<String> {
        let obj = obj?;
        keys.iter().find_map(|k| match obj.get(*k) {
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
            Some(Value::Array(parts))
                if parts.iter().all(Value::is_string) && !parts.is_empty() =>
            {
                Some(
                    parts
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            }
            _ => None,
        })
    };
    let rel = |path: String| relative_path(&path, project_root);
    let mut info = ToolInfo {
        kind: ToolKind::Other,
        name: String::new(),
        object: String::new(),
        files: Vec::new(),
        added: None,
        removed: None,
        command: None,
    };

    // Claude Code / Codex 写 `mcp__server__tool`,Cursor 写 `mcp_server_tool`(server 里不带下划线)
    let mcp = name
        .strip_prefix("mcp__")
        .map(|rest| rest.split_once("__").unwrap_or(("", rest)))
        .or_else(|| {
            name.strip_prefix("mcp_")
                .and_then(|rest| rest.split_once('_'))
        });
    if let Some((server, tool)) = mcp {
        info.kind = ToolKind::Mcp;
        info.name = if server.is_empty() {
            tool.to_string()
        } else {
            format!("{server} · {tool}")
        };
        info.object = one_line(preview);
        return info;
    }

    let key = name.to_ascii_lowercase().replace('-', "_");
    match key.as_str() {
        "bash"
        | "shell"
        | "local_shell"
        | "exec_command"
        | "run_terminal_cmd"
        | "run_shell_command"
        | "execute_command"
        | "run_command"
        | "run_in_terminal"
        | "terminal"
        | "container.exec"
        | "shell_command"
        | "run_terminal_command_v2" => {
            info.kind = ToolKind::Run;
            let command = field(&["command", "cmd", "commandLine", "command_line"])
                .map(|c| strip_shell_wrapper(&c))
                .unwrap_or_else(|| one_line(preview));
            info.object = one_line(&command);
            info.command = Some(command);
        }
        // Codex 的代码模式:输入是一段 JS,命令在 `exec_command({cmd: …})` 里;认不出就整段
        "exec" => {
            info.kind = ToolKind::Run;
            let raw = input.unwrap_or(preview);
            let command = codex_exec_command(raw).unwrap_or_else(|| raw.trim().to_string());
            info.object = one_line(&command);
            info.command = Some(command);
        }
        "read" | "read_file" | "read_file_v2" | "view" | "view_file" | "readfile"
        | "read_many_files" | "notebookread" | "notebook_read" | "open_file" => {
            info.kind = ToolKind::Read;
            info.object = field(&[
                "file_path",
                "filePath",
                "path",
                "target_file",
                "absolute_path",
                "notebook_path",
                "paths",
            ])
            .map(rel)
            .unwrap_or_else(|| one_line(preview));
        }
        "grep"
        | "glob"
        | "search"
        | "codebase_search"
        | "grep_search"
        | "file_search"
        | "search_files"
        | "search_file_content"
        | "glob_file_search"
        | "semantic_search"
        | "find"
        | "ls"
        | "list"
        | "list_dir"
        | "list_directory"
        | "list_files"
        | "find_files"
        | "list_dir_v2"
        | "ripgrep_raw_search" => {
            info.kind = ToolKind::Search;
            info.object = field(&[
                "pattern",
                "query",
                "regex",
                "glob_pattern",
                "search_term",
                "target_directory",
                "path",
            ])
            .map(|o| one_line(&o))
            .unwrap_or_else(|| one_line(preview));
        }
        "edit"
        | "multiedit"
        | "multi_edit"
        | "write"
        | "write_file"
        | "create_file"
        | "write_to_file"
        | "edit_file"
        | "search_replace"
        | "str_replace"
        | "str_replace_editor"
        | "str_replace_based_edit_tool"
        | "replace"
        | "replace_in_file"
        | "apply_diff"
        | "insert_edit_into_file"
        | "replace_string_in_file"
        | "notebookedit"
        | "notebook_edit"
        | "apply_patch"
        | "patch"
        | "strreplace"
        | "edit_file_v2"
        | "edit_file_v2_search_replace"
        | "edit_file_v2_write" => {
            info.kind = ToolKind::Edit;
            if let Some(patch) = patch_text(&key, input, obj) {
                let (files, added, removed) = patch_stats(&patch);
                info.files = files.iter().map(|f| rel(f.clone())).collect();
                info.added = Some(added);
                info.removed = Some(removed);
            } else {
                let path = field(&[
                    "file_path",
                    "filePath",
                    "path",
                    "target_file",
                    "notebook_path",
                ]);
                info.files = path.into_iter().map(rel).collect();
                if let Some(lines) = edit_diff(&key, obj) {
                    let added = lines
                        .iter()
                        .filter(|l| matches!(l, DiffLine::Added(_)))
                        .count();
                    let removed = lines
                        .iter()
                        .filter(|l| matches!(l, DiffLine::Removed(_)))
                        .count();
                    info.added = Some(added as u32);
                    // 整份写入不知道原来有什么:只给加了几行
                    info.removed = (!is_whole_write(&key)).then_some(removed as u32);
                }
            }
            info.object = match info.files.as_slice() {
                [] => one_line(preview),
                [only] => only.clone(),
                [first, rest @ ..] => format!("{first} +{}", rest.len()),
            };
        }
        "websearch" | "web_search" | "google_web_search" | "web_search_call" | "search_web" => {
            info.kind = ToolKind::WebSearch;
            info.object = field(&["query", "search_term", "q"])
                .map(|o| one_line(&o))
                .unwrap_or_else(|| one_line(preview));
        }
        "webfetch" | "web_fetch" | "fetch" | "fetch_webpage" | "read_url" | "open_url" => {
            info.kind = ToolKind::Fetch;
            info.object = field(&["url", "urls", "uri"])
                .map(|o| one_line(&o))
                .unwrap_or_else(|| one_line(preview));
        }
        "task" | "task_v2" | "agent" | "spawn_agent" | "subagent" | "launch_agent" | "new_task" => {
            info.kind = ToolKind::Agent;
            info.object = field(&[
                "description",
                "task_name",
                "subagent_type",
                "prompt",
                "message",
            ])
            .map(|o| one_line(&o))
            .unwrap_or_else(|| one_line(preview));
        }
        "todowrite"
        | "todo_write"
        | "update_plan"
        | "todoread"
        | "todo_read"
        | "update_todos"
        | "manage_todo_list"
        | "update_current_step" => {
            info.kind = ToolKind::Plan;
        }
        _ => {
            info.name = name.to_string();
            info.object = one_line(preview);
        }
    }
    info
}

/// 改文件那一次的差异行:Edit 类按 old/new 逐行比,整份写入的是全部新增,patch 按文本解析。
/// 认不出(Cursor 的 edit_file 只给一段示意)给 None
pub fn diff_lines(name: &str, input: Option<&str>) -> Option<Vec<DiffLine>> {
    let key = name.to_ascii_lowercase().replace('-', "_");
    let parsed: Option<Value> = input.and_then(|raw| serde_json::from_str(raw).ok());
    let obj = parsed.as_ref().and_then(Value::as_object);
    if let Some(patch) = patch_text(&key, input, obj) {
        return Some(parse_patch(&patch));
    }
    edit_diff(&key, obj)
}

/// 补丁类工具(apply_patch 等)的补丁原文,详情的复制钮给它——展示用的差异行去掉了 `@@`
/// 与补丁边界、换了减号,不能拿回去再用(Codex review 2026-12-20)。不是补丁类给 None
pub fn patch_source(name: &str, input: Option<&str>) -> Option<String> {
    let key = name.to_ascii_lowercase().replace('-', "_");
    let parsed: Option<Value> = input.and_then(|raw| serde_json::from_str(raw).ok());
    patch_text(&key, input, parsed.as_ref().and_then(Value::as_object))
}

/// 改文件那一次是不是没改成:有的适配器(Codex 的 apply_patch)不标 is_error,只在输出里写
/// 失败原因。认执行器的退出码(非 0)与 apply_patch 的几种失败句式;认不出当成功
pub fn edit_failed(output: &str) -> bool {
    if exit_code(output).is_some_and(|code| code != 0) {
        return true;
    }
    let lower = output.trim_start().to_ascii_lowercase();
    [
        "apply_patch verification failed",
        "failed to find expected lines",
        "failed to apply",
        "failed to read file",
        "invalid patch",
        "invalid hunk",
        "patch rejected",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Run 类的输出里认退出码:执行器自己写的那一行状态——`Exit code 1`(前面可带 `Error: `)、
/// `exit code: 1`、`Process exited with code 1`、`exit status 1`。只认行首的;带 `Output:` 一行
/// 的(Codex 的状态块在它上面)只看它上面那几行,命令自己打印的 "expected exit code: 1" 不算
/// (Codex review 2026-12-20)。认不出给 None
pub fn exit_code(output: &str) -> Option<i32> {
    const MARKERS: [&str; 5] = [
        "exit code:",
        "exit code",
        "process exited with code",
        "exit status:",
        "exit status",
    ];
    output
        .lines()
        .take_while(|line| line.trim() != "Output:")
        .find_map(|line| {
            let lower = line.trim_start().to_ascii_lowercase();
            let lower = lower
                .strip_prefix("error:")
                .map_or(lower.as_str(), str::trim_start);
            MARKERS.iter().find_map(|marker| {
                let rest = lower.strip_prefix(marker)?.trim_start();
                let digits: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '-')
                    .collect();
                digits.parse().ok()
            })
        })
}

fn is_whole_write(key: &str) -> bool {
    matches!(
        key,
        "write" | "write_file" | "create_file" | "write_to_file" | "edit_file_v2_write"
    )
}

/// apply_patch 的补丁原文:Codex 的自定义工具直接给文本,函数形态包在 `input` / `patch` 字段里
fn patch_text(
    key: &str,
    input: Option<&str>,
    obj: Option<&serde_json::Map<String, Value>>,
) -> Option<String> {
    if !matches!(
        key,
        "apply_patch" | "patch" | "apply_diff" | "replace_in_file"
    ) {
        return None;
    }
    let from_field = obj.and_then(|o| {
        ["input", "patch", "diff"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str).map(str::to_string))
    });
    let text = from_field.or_else(|| input.map(str::to_string))?;
    (text.contains("*** Begin Patch") || text.contains("\n+") || text.contains("\n-"))
        .then_some(text)
}

/// 补丁里改到的文件与增减行数
fn patch_stats(patch: &str) -> (Vec<String>, u32, u32) {
    let mut files = Vec::new();
    let (mut added, mut removed) = (0, 0);
    for line in parse_patch(patch) {
        match line {
            DiffLine::File(f) => files.push(f),
            DiffLine::Added(_) => added += 1,
            DiffLine::Removed(_) => removed += 1,
            DiffLine::Same(_) => {}
        }
    }
    (files, added, removed)
}

/// Codex `*** Begin Patch` 与 unified diff 两种都认:文件头写成 File 行,`+` / `-` / 空格
/// 开头的是差异行,`@@`、`---`、`+++` 与 `*** End Patch` 一类的框架行不显示
fn parse_patch(patch: &str) -> Vec<DiffLine> {
    /// 读到哪儿:文件头之间(`--- ` / `+++ ` 是头)、带行数的 unified 块里(数到头就出块)、
    /// 不带行数的块里(apply_patch 的 `@@` 与文件段,到下一个 `***` 标记为止)
    enum Hunk {
        Headers,
        Counted { old: u32, new: u32 },
        Open,
    }
    let mut hunk = Hunk::Headers;
    let mut out = Vec::new();
    for line in patch.lines() {
        if let Some(path) = ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|p| line.strip_prefix(p))
        {
            out.push(DiffLine::File(path.trim().to_string()));
            hunk = Hunk::Open;
            continue;
        }
        // `***` 打头的只会是 apply_patch 的标记(内容行都带 +、-、空格前缀)
        if line.starts_with("***") {
            continue;
        }
        if line.starts_with("diff --git") {
            hunk = Hunk::Headers;
            continue;
        }
        if line.starts_with("@@") {
            hunk = hunk_counts(line).map_or(Hunk::Open, |(old, new)| Hunk::Counted { old, new });
            continue;
        }
        if let Hunk::Headers = hunk {
            // 块外才认文件头:块里的 `--- x` 是删掉一行 `-- x`(SQL / Lua 注释),`+++ x` 是加了
            // 一行 `++ x`(Codex review 2026-12-20)
            if let Some(path) = line.strip_prefix("+++ ") {
                let path = path.trim().trim_start_matches("b/");
                if path != "/dev/null" {
                    out.push(DiffLine::File(path.to_string()));
                }
            }
            continue;
        }
        let (old_step, new_step) = if let Some(text) = line.strip_prefix('+') {
            out.push(DiffLine::Added(text.to_string()));
            (0, 1)
        } else if let Some(text) = line.strip_prefix('-') {
            out.push(DiffLine::Removed(text.to_string()));
            (1, 0)
        } else if let Some(text) = line.strip_prefix(' ') {
            out.push(DiffLine::Same(text.to_string()));
            (1, 1)
        } else {
            (0, 0)
        };
        if let Hunk::Counted { old, new } = &mut hunk {
            *old = old.saturating_sub(old_step);
            *new = new.saturating_sub(new_step);
            if *old == 0 && *new == 0 {
                hunk = Hunk::Headers;
            }
        }
    }
    out
}

/// unified 块头 `@@ -a,b +c,d @@` 里两边的行数(省掉 `,b` 是 1);apply_patch 的 `@@` 后面
/// 跟的是上下文(`@@ fn parse`),没有行数,给 None
fn hunk_counts(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.strip_prefix("@@")?.split_whitespace();
    let count = |part: Option<&str>, sign: char| -> Option<u32> {
        let range = part?.strip_prefix(sign)?;
        match range.split_once(',') {
            Some((start, len)) => {
                start.parse::<u32>().ok()?;
                len.parse().ok()
            }
            None => range.parse::<u32>().ok().map(|_| 1),
        }
    };
    Some((count(parts.next(), '-')?, count(parts.next(), '+')?))
}

/// Edit / MultiEdit / Write 一类的差异:old → new 逐行比(MultiEdit 逐段接起来),整份写入的
/// 是全部新增
fn edit_diff(key: &str, obj: Option<&serde_json::Map<String, Value>>) -> Option<Vec<DiffLine>> {
    let obj = obj?;
    let s = |k: &str| obj.get(k).and_then(Value::as_str);
    if is_whole_write(key) {
        let content = s("content")
            .or_else(|| s("contents"))
            .or_else(|| s("file_text"))?;
        return Some(
            content
                .lines()
                .map(|l| DiffLine::Added(l.to_string()))
                .collect(),
        );
    }
    if let Some(Value::Array(edits)) = obj.get("edits") {
        let mut out = Vec::new();
        for edit in edits {
            let old = edit
                .get("old_string")
                .or_else(|| edit.get("oldString"))?
                .as_str()?;
            let new = edit
                .get("new_string")
                .or_else(|| edit.get("newString"))?
                .as_str()?;
            out.extend(line_diff(old, new));
        }
        return Some(out);
    }
    let old = s("old_string")
        .or_else(|| s("oldString"))
        .or_else(|| s("old_str"))?;
    let new = s("new_string")
        .or_else(|| s("newString"))
        .or_else(|| s("new_str"))?;
    Some(line_diff(old, new))
}

/// 两段文字逐行比:先剥掉共同的头尾,中间按最长公共子序列排;太长(中间超过 400 行)就不对齐,
/// 整段删、整段加
pub fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut out: Vec<DiffLine> = a[..head]
        .iter()
        .map(|l| DiffLine::Same(l.to_string()))
        .collect();
    if am.len() > 400 || bm.len() > 400 {
        out.extend(am.iter().map(|l| DiffLine::Removed(l.to_string())));
        out.extend(bm.iter().map(|l| DiffLine::Added(l.to_string())));
    } else {
        // lcs[i][j] = am[i..] 与 bm[j..] 的最长公共子序列长度
        let mut lcs = vec![vec![0u16; bm.len() + 1]; am.len() + 1];
        for i in (0..am.len()).rev() {
            for j in (0..bm.len()).rev() {
                lcs[i][j] = if am[i] == bm[j] {
                    lcs[i + 1][j + 1] + 1
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < am.len() || j < bm.len() {
            if i < am.len() && j < bm.len() && am[i] == bm[j] {
                out.push(DiffLine::Same(am[i].to_string()));
                i += 1;
                j += 1;
            } else if i < am.len() && (j == bm.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
                // 同样长时先删后加(与 git diff 的习惯一致)
                out.push(DiffLine::Removed(am[i].to_string()));
                i += 1;
            } else {
                out.push(DiffLine::Added(bm[j].to_string()));
                j += 1;
            }
        }
    }
    out.extend(
        a[a.len() - tail..]
            .iter()
            .map(|l| DiffLine::Same(l.to_string())),
    );
    out
}

/// `bash -lc "…"` / `["bash", "-lc", "…"]` 一类外壳剥掉,留真正的命令
fn strip_shell_wrapper(command: &str) -> String {
    let trimmed = command.trim();
    for prefix in [
        "bash -lc ",
        "bash -c ",
        "zsh -lc ",
        "zsh -c ",
        "sh -c ",
        "/bin/bash -lc ",
        "/bin/zsh -lc ",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = rest.trim();
            let unquoted = rest
                .strip_prefix('"')
                .and_then(|r| r.strip_suffix('"'))
                .or_else(|| rest.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
                .unwrap_or(rest);
            return unquoted.to_string();
        }
    }
    trimmed.to_string()
}

/// Codex 代码模式的一段 JS 里第一个 `exec_command({cmd: …})` 的命令(反引号或引号包着)。
/// 按 JS 字符串字面量读:`\"` 之类的转义还原,不当结尾——`echo \"hi\"` 原来只取到 `echo \`
/// (Codex review 2026-12-20)。没收尾、或模板串里有 `${…}` 插值,认不准,给 None(调用方用整段)
fn codex_exec_command(js: &str) -> Option<String> {
    let at = js.find("exec_command(")?;
    let rest = &js[at..];
    let cmd = rest.find("cmd")?;
    let rest = rest[cmd + 3..].trim_start().strip_prefix(':')?.trim_start();
    let quote = rest
        .chars()
        .next()
        .filter(|c| matches!(c, '`' | '"' | '\''))?;
    let mut out = String::new();
    let mut chars = rest[quote.len_utf8()..].chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                // `\"`、`\'`、`` \` ``、`\\`、`\$` 都是那个字本身
                other => out.push(other),
            },
            '$' if quote == '`' && chars.clone().next() == Some('{') => return None,
            c if c == quote => return Some(out),
            c => out.push(c),
        }
    }
    None
}

/// 项目目录下的路径写成相对的
fn relative_path(path: &str, root: &str) -> String {
    let root = root.trim_end_matches('/');
    if !root.is_empty() {
        if let Some(rest) = path.strip_prefix(root).and_then(|r| r.strip_prefix('/')) {
            return rest.to_string();
        }
    }
    path.to_string()
}

fn one_line(text: &str) -> String {
    crate::text::one_line(text, 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str) -> ToolKind {
        classify(name, None, "", "").kind
    }

    #[test]
    fn tool_names_from_each_agent_map_to_one_kind() {
        for name in [
            "Bash",
            "shell",
            "exec_command",
            "run_terminal_cmd",
            "run_shell_command",
        ] {
            assert_eq!(kind(name), ToolKind::Run, "{name}");
        }
        for name in [
            "Edit",
            "MultiEdit",
            "Write",
            "apply_patch",
            "edit_file",
            "search_replace",
            "replace",
        ] {
            assert_eq!(kind(name), ToolKind::Edit, "{name}");
        }
        for name in ["Read", "read_file", "view"] {
            assert_eq!(kind(name), ToolKind::Read, "{name}");
        }
        for name in [
            "Grep",
            "Glob",
            "codebase_search",
            "grep_search",
            "search_file_content",
        ] {
            assert_eq!(kind(name), ToolKind::Search, "{name}");
        }
        assert_eq!(kind("WebSearch"), ToolKind::WebSearch);
        assert_eq!(kind("WebFetch"), ToolKind::Fetch);
        for name in ["Task", "Agent", "spawn_agent"] {
            assert_eq!(kind(name), ToolKind::Agent, "{name}");
        }
        assert_eq!(kind("TodoWrite"), ToolKind::Plan);
        // Cursor 的名字(IDE 库里的与 CLI 的)
        for (name, expected) in [
            ("StrReplace", ToolKind::Edit),
            ("edit_file_v2", ToolKind::Edit),
            ("read_file_v2", ToolKind::Read),
            ("run_terminal_command_v2", ToolKind::Run),
            ("ripgrep_raw_search", ToolKind::Search),
            ("task_v2", ToolKind::Agent),
        ] {
            assert_eq!(kind(name), expected, "{name}");
        }
        assert_eq!(kind("update_plan"), ToolKind::Plan);
    }

    #[test]
    fn unknown_tools_keep_their_name_and_mcp_tools_lose_the_prefix() {
        let other = classify("AskUserQuestion", None, "which one?", "");
        assert_eq!(other.kind, ToolKind::Other);
        assert_eq!(other.name, "AskUserQuestion");
        assert_eq!(other.object, "which one?");
        let mcp = classify("mcp__wake__wake_search", None, "", "");
        assert_eq!(mcp.kind, ToolKind::Mcp);
        assert_eq!(mcp.name, "wake · wake_search");
        let cursor = classify("mcp_chrome-devtools_take_screenshot", None, "", "");
        assert_eq!(cursor.kind, ToolKind::Mcp);
        assert_eq!(cursor.name, "chrome-devtools · take_screenshot");
    }

    #[test]
    fn objects_are_paths_relative_to_the_project_and_bare_commands() {
        let read = classify(
            "Read",
            Some(r#"{"file_path": "/Users/me/acme/src/server.ts"}"#),
            "",
            "/Users/me/acme",
        );
        assert_eq!(read.object, "src/server.ts");
        let codex = classify(
            "shell",
            Some(r#"{"command": ["bash", "-lc", "npm test -- probes"]}"#),
            "",
            "",
        );
        assert_eq!(codex.object, "npm test -- probes");
        let exec = classify(
            "exec",
            Some("text(await tools.exec_command({cmd:`git status --short`}))"),
            "",
            "",
        );
        assert_eq!(
            (exec.kind, exec.object.as_str()),
            (ToolKind::Run, "git status --short")
        );
        // 转义的引号不是结尾
        let quoted = classify(
            "exec",
            Some(r#"text(await tools.exec_command({cmd:"echo \"hi\" && rg 'a\\b'"}))"#),
            "",
            "",
        );
        assert_eq!(quoted.command.as_deref(), Some(r#"echo "hi" && rg 'a\b'"#));
        // 模板串里有插值、或没收尾:认不准,整段给出来
        let js = "text(await tools.exec_command({cmd:`ls ${dir}`}))";
        assert_eq!(
            classify("exec", Some(js), "", "").command.as_deref(),
            Some(js)
        );
    }

    /// 块里以 `--` / `++` 打头的内容行不是文件头;unified 块数到头后才回到文件头
    #[test]
    fn patch_lines_inside_hunks_are_never_headers() {
        let apply = "*** Begin Patch\n*** Update File: q.sql\n@@\n--- old comment\n+++ new\n select 1;\n*** End Patch";
        assert_eq!(
            parse_patch(apply),
            vec![
                DiffLine::File("q.sql".into()),
                DiffLine::Removed("-- old comment".into()),
                DiffLine::Added("++ new".into()),
                DiffLine::Same("select 1;".into()),
            ]
        );
        let unified = "--- a/a.lua\n+++ b/a.lua\n@@ -1,2 +1,1 @@\n--- note\n keep\n--- a/b.rs\n+++ b/b.rs\n@@ -3 +3 @@\n-x\n+y\n";
        assert_eq!(
            parse_patch(unified),
            vec![
                DiffLine::File("a.lua".into()),
                DiffLine::Removed("-- note".into()),
                DiffLine::Same("keep".into()),
                DiffLine::File("b.rs".into()),
                DiffLine::Removed("x".into()),
                DiffLine::Added("y".into()),
            ]
        );
    }

    #[test]
    fn line_counts_come_from_the_input_or_stay_unknown() {
        let edit = classify(
            "Edit",
            Some(
                r#"{"file_path": "/p/a.ts", "old_string": "a\nb\nc", "new_string": "a\nB\nb2\nc"}"#,
            ),
            "",
            "/p",
        );
        assert_eq!((edit.added, edit.removed), (Some(2), Some(1)));
        assert_eq!(edit.object, "a.ts");
        // 整份写入:只知道加了几行,不写 −0
        let write = classify(
            "Write",
            Some(r#"{"file_path": "/p/n.ts", "content": "x\ny"}"#),
            "",
            "/p",
        );
        assert_eq!((write.added, write.removed), (Some(2), None));
        // Cursor 的 edit_file 只给示意:算不出
        let sketch = classify(
            "edit_file",
            Some(r#"{"target_file": "a.ts", "code_edit": "// ... existing code ...\nfoo()"}"#),
            "",
            "",
        );
        assert_eq!((sketch.added, sketch.removed), (None, None));
        let patch = "*** Begin Patch\n*** Update File: /p/src/a.rs\n@@\n-old\n+new\n+more\n*** Add File: /p/b.rs\n+x\n*** End Patch";
        let applied = classify("apply_patch", Some(patch), "", "/p");
        assert_eq!(
            applied.files,
            vec!["src/a.rs".to_string(), "b.rs".to_string()]
        );
        assert_eq!((applied.added, applied.removed), (Some(3), Some(1)));
        assert_eq!(applied.object, "src/a.rs +1");
    }

    #[test]
    fn line_diff_keeps_common_lines_and_orders_changes() {
        let lines = line_diff("a\nb\nc", "a\nx\nc");
        assert_eq!(
            lines,
            vec![
                DiffLine::Same("a".into()),
                DiffLine::Removed("b".into()),
                DiffLine::Added("x".into()),
                DiffLine::Same("c".into()),
            ]
        );
    }

    #[test]
    fn exit_codes_are_read_from_command_output() {
        assert_eq!(exit_code("boom\nExit code 1"), Some(1));
        assert_eq!(exit_code("Process exited with code 2"), Some(2));
        assert_eq!(exit_code("all good"), None);
        assert_eq!(
            exit_code("Error: Exit code 127\nzsh: command not found"),
            Some(127)
        );
        assert_eq!(
            exit_code("Exit code: 0\nWall time: 0.1 seconds\nOutput:\nok"),
            Some(0)
        );
        // 命令自己的输出里提到退出码,不当成状态
        assert_eq!(
            exit_code("Process exited with code 0\nOutput:\nexpected exit code: 1"),
            Some(0)
        );
        assert_eq!(exit_code("test failed: expected exit code 1, got 0"), None);
    }

    #[test]
    fn failed_edits_are_read_from_output() {
        assert!(edit_failed(
            "apply_patch verification failed: Failed to find expected lines in src/a.rs"
        ));
        assert!(edit_failed(
            "Exit code: 1\nWall time: 0 seconds\nOutput:\nboom"
        ));
        assert!(!edit_failed(
            "Success. Updated the following files:\nM src/a.rs"
        ));
        assert!(!edit_failed("The file src/a.rs has been updated."));
    }

    /// 复制给补丁原文:`@@`、补丁边界、ASCII 减号都留着
    #[test]
    fn patch_source_is_the_raw_patch() {
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@ fn f\n-old\n+new\n*** End Patch";
        let input = serde_json::json!({ "input": patch }).to_string();
        assert_eq!(
            patch_source("apply_patch", Some(&input)).as_deref(),
            Some(patch)
        );
        assert_eq!(
            patch_source("Edit", Some(r#"{"old_string":"a","new_string":"b"}"#)),
            None
        );
    }
}
