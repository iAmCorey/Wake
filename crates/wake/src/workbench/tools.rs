//! 对话里的工具段(2026-12-17 定稿,"参考 Claude" 那版;取代原来带框的 tool_cluster)。
//!
//! 收起:一行 13px 灰字的概括("Read a file, searched code, edited 2 files, ran a command",
//! 只有一项时直接写对象 "Edited src/server.ts"),有失败时跟红字 "· 1 failed",右边小箭头;
//! 没有框和底色,整行可点。展开:一张圆角 10、1px 边框的清单,一行 34 高(图标、动词、对象、
//! 右端增减行数或 exit 码、箭头),点行再展开详情(命令输出、带 +/− 的差异、读 / 搜的结果、
//! 其余工具的 Input / Output)。只有一项的簇点开直接到详情。
//!
//! 连续几条只有工具调用、中间没有正文的消息在渲染层并成一簇(`ToolIndex`):消息与 seq 都
//! 不动,搜索跳转与 My prompts 的计数不受影响。归类、对象、增减行数与差异在加载时(后台)按
//! 消息算好缓存,渲染只拼字。思考与隐藏的系统内容也用同一行样式(`fold_line`)

use super::*;
use std::collections::HashMap;
use wake_core::tool_kind::{self, DiffLine, ToolInfo, ToolKind};

/// 收起时详情最多露出的行数,下面 "Show all"
const DETAIL_LINES: usize = 20;
const ROW_HEIGHT: Zpx = Zpx(36.);
const ROW_TEXT: Zpx = FONT_PROCESS;
const MONO_TEXT: Zpx = Zpx(11.5);

/// 一簇里的一次工具调用
pub(super) struct ToolRow {
    /// 在 transcript 里的消息下标与这条消息里第几个调用
    pub(super) msg: usize,
    pub(super) call: usize,
    pub(super) info: ToolInfo,
    /// Run 类从输出里认出的退出码
    pub(super) exit: Option<i32>,
    pub(super) failed: bool,
    /// Edit 类的差异(加载时算好)
    pub(super) diff: Option<Vec<DiffLine>>,
}

/// 渲染层的一簇:簇头那一行画整簇,并进来的后续消息不占高度
pub(super) struct ToolRun {
    pub(super) rows: Vec<ToolRow>,
    /// 并进来的最后一条消息的下标(没有并就是簇头自己)
    pub(super) last: usize,
    pub(super) failed: usize,
    /// 概括:按出现顺序的类别与数量(读 / 改按不同文件数,其余按次数)
    parts: Vec<(ToolKind, usize)>,
}

/// 一段转录的工具簇索引。后台在挪走图片之前建好(要看消息有没有图片),随 DetailState 存着
#[derive(Default)]
pub(super) struct ToolIndex {
    /// 并进前面某一簇的消息 → 簇头下标
    absorbed: HashMap<usize, usize>,
    runs: HashMap<usize, ToolRun>,
}

impl ToolIndex {
    pub(super) fn build(messages: &[TranscriptMessage], project_root: &str) -> Self {
        let mut index = Self::default();
        let mut owner: Option<usize> = None;
        for (ix, m) in messages.iter().enumerate() {
            let assistant = matches!(m.role, MessageRole::Assistant);
            let tool_only = assistant
                && m.text.trim().is_empty()
                && m.thinking.is_none()
                && m.images.is_empty()
                && !m.tool_calls.is_empty();
            if !m.tool_calls.is_empty() {
                let rows = m
                    .tool_calls
                    .iter()
                    .enumerate()
                    .map(|(call_ix, call)| tool_row(ix, call_ix, call, project_root));
                match owner.filter(|_| tool_only) {
                    Some(head) => {
                        index.absorbed.insert(ix, head);
                        if let Some(run) = index.runs.get_mut(&head) {
                            run.rows.extend(rows);
                            run.last = ix;
                        }
                    }
                    None => {
                        owner = Some(ix);
                        index.runs.insert(
                            ix,
                            ToolRun {
                                rows: rows.collect(),
                                last: ix,
                                failed: 0,
                                parts: Vec::new(),
                            },
                        );
                    }
                }
                continue;
            }
            // 只有思考的中间事件不画(render_msg_row 跳过),不打断一簇
            let invisible =
                assistant && m.text.is_empty() && m.thinking.is_some() && m.images.is_empty();
            if !invisible {
                owner = None;
            }
        }
        for run in index.runs.values_mut() {
            run.failed = run.rows.iter().filter(|r| r.failed).count();
            run.parts = summary_parts(&run.rows);
        }
        index
    }

    /// 这条消息被并进了哪一簇(簇头下标);自己是簇头或不在簇里给 None
    pub(super) fn owner_of(&self, ix: usize) -> Option<usize> {
        self.absorbed.get(&ix).copied()
    }

    pub(super) fn run(&self, ix: usize) -> Option<&ToolRun> {
        self.runs.get(&ix)
    }
}

fn tool_row(msg: usize, call: usize, view: &ToolCallView, project_root: &str) -> ToolRow {
    let info = tool_kind::classify(
        &view.name,
        view.input.as_deref(),
        &view.input_preview,
        project_root,
    );
    let exit = (info.kind == ToolKind::Run)
        .then(|| view.output.as_deref().and_then(tool_kind::exit_code))
        .flatten();
    let failed = view.is_error
        || exit.is_some_and(|code| code != 0)
        || (info.kind == ToolKind::Edit
            && view.output.as_deref().is_some_and(tool_kind::edit_failed));
    let diff = (info.kind == ToolKind::Edit)
        .then(|| tool_kind::diff_lines(&view.name, view.input.as_deref()))
        .flatten()
        .filter(|lines| !lines.is_empty());
    ToolRow {
        msg,
        call,
        info,
        exit,
        failed,
        diff,
    }
}

/// 概括的组成:类别按第一次出现排,读 / 改数不同的文件,其余数次数
fn summary_parts(rows: &[ToolRow]) -> Vec<(ToolKind, usize)> {
    let mut parts: Vec<(ToolKind, usize)> = Vec::new();
    let mut files: HashMap<ToolKind, HashSet<String>> = HashMap::new();
    for row in rows {
        let kind = match row.info.kind {
            ToolKind::Mcp => ToolKind::Other,
            k => k,
        };
        if !parts.iter().any(|(k, _)| *k == kind) {
            parts.push((kind, 0));
        }
        match kind {
            ToolKind::Read | ToolKind::Edit => {
                let set = files.entry(kind).or_default();
                if row.info.files.is_empty() {
                    set.insert(row.info.object.clone());
                } else {
                    set.extend(row.info.files.iter().cloned());
                }
            }
            _ => {
                if let Some(part) = parts.iter_mut().find(|(k, _)| *k == kind) {
                    part.1 += 1;
                }
            }
        }
    }
    for (kind, count) in &mut parts {
        if let Some(set) = files.get(kind) {
            *count = set.len().max(1);
        }
    }
    parts
}

/// 概括一句:"Read a file, searched code, edited 2 files, ran a command";只有一项时直接写
/// 动作和对象 "Edited src/server.ts"
pub(super) fn run_summary(run: &ToolRun) -> String {
    if let [only] = run.rows.as_slice() {
        let verb = row_verb(&only.info);
        return if only.info.object.is_empty() {
            verb
        } else {
            format!("{verb} {}", only.info.object)
        };
    }
    let phrases: Vec<String> = run
        .parts
        .iter()
        .map(|(kind, n)| summary_phrase(*kind, *n))
        .collect();
    capitalize(&phrases.join(t(", ")))
}

fn summary_phrase(kind: ToolKind, n: usize) -> String {
    match kind {
        ToolKind::Run => crate::tp!("ran a command", "ran {} commands", n),
        ToolKind::Read => crate::tp!("read a file", "read {} files", n),
        ToolKind::Search => crate::tp!("searched code", "searched code {} times", n),
        ToolKind::Edit => crate::tp!("edited a file", "edited {} files", n),
        ToolKind::WebSearch => crate::tp!("searched the web", "searched the web {} times", n),
        ToolKind::Fetch => crate::tp!("fetched a page", "fetched {} pages", n),
        ToolKind::Agent => crate::tp!("started a subagent", "started {} subagents", n),
        ToolKind::Plan => t("updated the plan").to_string(),
        ToolKind::Mcp | ToolKind::Other => crate::tp!("used a tool", "used {} tools", n),
    }
}

/// 行里的动词(muted);MCP 与不认识的工具写它的名字
fn row_verb(info: &ToolInfo) -> String {
    match info.kind {
        ToolKind::Run => t("Ran").to_string(),
        ToolKind::Read => t("Read").to_string(),
        ToolKind::Search => t("Searched").to_string(),
        ToolKind::Edit => t("Edited").to_string(),
        ToolKind::WebSearch => t("Searched the web").to_string(),
        ToolKind::Fetch => t("Fetched").to_string(),
        ToolKind::Agent => t("Delegated").to_string(),
        ToolKind::Plan => t("Updated the plan").to_string(),
        ToolKind::Mcp | ToolKind::Other => info.name.clone(),
    }
}

/// 动作种类 → 图标(过程行与展开清单共用这一张):读文件 file、搜索 search、改文件 pencil、
/// 运行命令 terminal、联网 globe、派子会话 git-fork,其余(计划、MCP、不认识的)wrench
pub(super) fn kind_icon(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Run => "icons/terminal.svg",
        ToolKind::Read => "icons/file.svg",
        ToolKind::Search => "icons/search.svg",
        ToolKind::Edit => "icons/pencil.svg",
        ToolKind::WebSearch | ToolKind::Fetch => "icons/globe.svg",
        ToolKind::Agent => "icons/git-fork.svg",
        ToolKind::Plan | ToolKind::Mcp | ToolKind::Other => "icons/wrench.svg",
    }
}

/// 思考与隐藏的系统内容的过程行图标
pub(super) const THOUGHT_ICON: &str = "icons/lightbulb.svg";
pub(super) const HIDDEN_ICON: &str = "icons/eye-off.svg";

/// 一簇里有好几种动作时只放一个图标,取最要紧的:改文件 > 运行命令 > 派子会话 > 联网 > 搜索 >
/// 读文件 > 其余
fn run_kind(run: &ToolRun) -> ToolKind {
    let rank = |k: ToolKind| match k {
        ToolKind::Edit => 0,
        ToolKind::Run => 1,
        ToolKind::Agent => 2,
        ToolKind::WebSearch | ToolKind::Fetch => 3,
        ToolKind::Search => 4,
        ToolKind::Read => 5,
        ToolKind::Plan | ToolKind::Mcp | ToolKind::Other => 6,
    };
    run.rows
        .iter()
        .map(|r| r.info.kind)
        .min_by_key(|k| rank(*k))
        .unwrap_or(ToolKind::Other)
}

/// 句首大写(英文;中文不受影响)
pub(super) fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            first.to_ascii_uppercase().to_string() + chars.as_str()
        }
        _ => text.to_string(),
    }
}

/// 收起的一行(工具簇、思考、隐藏的系统内容共用,"过程行"):12.5px、`accents.process` 的灰,
/// 常规字重不斜;前面一个 13px 图标(与文字同色,到文字 ICON_TEXT_GAP,左缘与正文左缘对齐),
/// 右边小箭头同色略淡;悬停整行(图标、字、箭头)变 foreground。没有框和底色,整行可点。
/// `tail` 是箭头前面的附加(失败数之类,自带红色)
pub(super) fn fold_line(
    id: impl Into<ElementId>,
    lead: &'static str,
    label: impl Into<SharedString>,
    tail: Option<AnyElement>,
    expanded: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let process = crate::theme::accents(theme.mode.is_dark()).process;
    h_flex()
        .id(id)
        .max_w_full()
        .min_w_0()
        .flex_shrink(1.)
        .gap(zpx(5.))
        .py(px(1.))
        .items_center()
        .cursor_pointer()
        .text_size(FONT_PROCESS)
        .text_color(process)
        .hover(|s| s.text_color(theme.foreground))
        .child(
            icon(lead)
                .with_size(zpx(13.))
                .flex_shrink_0()
                .mr(ICON_TEXT_GAP.get() - zpx(5.)),
        )
        .child(
            div()
                .min_w_0()
                .truncated_text(label.into(), FONT_PROCESS, super::READER_MAX_WIDTH),
        )
        .children(tail)
        .child(
            div().flex_shrink_0().opacity(0.85).child(
                icon(if expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                })
                .with_size(zpx(12.)),
            ),
        )
        .on_click(on_toggle)
}

impl Workbench {
    /// 一簇工具调用:收起是一行概括,展开是清单(只有一项时直接是详情)
    pub(super) fn render_tool_run(
        &self,
        owner: usize,
        run: &ToolRun,
        transcript: &[TranscriptMessage],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(detail) = self.detail.as_ref() else {
            return div().into_any_element();
        };
        let expanded = detail.expanded_tools.contains(&owner);
        let theme = cx.theme();
        let accents = crate::theme::accents(theme.mode.is_dark());
        let failed = (run.failed > 0).then(|| {
            div()
                .flex_shrink_0()
                .text_color(accents.diff_del)
                .child(format!("· {}", crate::tf!("{} failed", run.failed)))
                .into_any_element()
        });
        // 收起时整簇只派了一个子会话:概括行上直接给入口
        let mut children = run
            .rows
            .iter()
            .filter_map(|r| call_of(transcript, r).and_then(|c| c.child_id.clone()));
        let only_child = match (expanded, children.next(), children.next()) {
            (false, Some(id), None) => Some(id),
            _ => None,
        };
        let line = h_flex()
            .max_w_full()
            .min_w_0()
            .gap(SPACE_XS)
            .items_center()
            .child(fold_line(
                ("tool-run", owner),
                kind_icon(run_kind(run)),
                run_summary(run),
                failed,
                expanded,
                fold_toggle(owner, |d| &mut d.expanded_tools, cx),
                cx,
            ))
            .when_some(only_child, |line, child| {
                line.child(open_child_button(
                    ("tool-open-child", owner),
                    child,
                    cx.entity(),
                    false,
                    cx.theme(),
                ))
            });
        let mut block = v_flex()
            .w_full()
            .min_w_0()
            .items_start()
            .gap(spacing::LINE_TO_LIST.get())
            .child(line);
        if expanded {
            let theme = cx.theme();
            let mut card = v_flex()
                .w_full()
                .min_w_0()
                .rounded(zpx(10.))
                .border_1()
                .border_color(theme.border)
                .overflow_hidden();
            if let [only] = run.rows.as_slice() {
                card = card.child(self.tool_detail(owner, only, transcript, false, cx));
            } else {
                for (n, row) in run.rows.iter().enumerate() {
                    let open = detail.expanded_tool_rows.contains(&(row.msg, row.call));
                    card = card.child(self.tool_list_row(owner, n, row, open, transcript, cx));
                    if open {
                        card = card.child(self.tool_detail(owner, row, transcript, true, cx));
                    }
                }
            }
            block = block.child(card);
        }
        block.into_any_element()
    }

    /// 清单里的一行:图标、动词、对象(单行截断)、右端增减行数或 exit 码 / failed、箭头
    fn tool_list_row(
        &self,
        owner: usize,
        n: usize,
        row: &ToolRow,
        open: bool,
        transcript: &[TranscriptMessage],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let accents = crate::theme::accents(theme.mode.is_dark());
        let process = accents.process;
        let key = (row.msg, row.call);
        let child = call_of(transcript, row).and_then(|c| c.child_id.clone());
        let status: Option<AnyElement> = match (row.exit, row.failed) {
            (Some(code), _) if code != 0 => Some(
                div()
                    .text_color(accents.diff_del)
                    .child(crate::tf!("exit {}", code))
                    .into_any_element(),
            ),
            (_, true) => Some(
                div()
                    .text_color(accents.diff_del)
                    .child(t("failed"))
                    .into_any_element(),
            ),
            _ => None,
        };
        // 为 0 的一侧不写("+24",不是 "+24 −0");两侧都是 0 就整个不写
        let added = row.info.added.filter(|n| *n > 0);
        let removed = row.info.removed.filter(|n| *n > 0);
        let stats = (added.is_some() || removed.is_some()).then(|| {
            h_flex()
                .gap(zpx(4.))
                .when_some(added, |s, n| {
                    s.child(div().text_color(accents.diff_add).child(format!("+{n}")))
                })
                .when_some(removed, |s, n| {
                    s.child(div().text_color(accents.diff_del).child(format!("−{n}")))
                })
        });
        h_flex()
            .id(("tool-row", row.msg * 1000 + row.call))
            .w_full()
            .min_w_0()
            .h(ROW_HEIGHT)
            .flex_shrink_0()
            .px(zpx(14.))
            .gap(SPACE_SM)
            .items_center()
            .cursor_pointer()
            .text_size(ROW_TEXT)
            .when(n > 0, |r| r.border_t_1().border_color(theme.border))
            .when(open, |r| r.bg(theme.colors.list))
            .hover(|s| s.bg(theme.list_hover))
            .child(
                icon(kind_icon(row.info.kind))
                    .with_size(zpx(14.))
                    .text_color(process)
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(zpx(220.))
                    .text_color(process)
                    .truncated_text(row_verb(&row.info), ROW_TEXT, Zpx(220.)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_color(theme.foreground)
                    .truncated_text(row.info.object.clone(), ROW_TEXT, super::READER_MAX_WIDTH),
            )
            .children(stats.map(|s| s.flex_shrink_0().text_size(FONT_CAPTION)))
            .children(status.map(|s| {
                div()
                    .flex_shrink_0()
                    .text_size(FONT_CAPTION)
                    .child(s)
                    .into_any_element()
            }))
            .when_some(child, |r, child| {
                r.child(open_child_button(
                    SharedString::from(format!("tool-row-child-{}-{}", row.msg, row.call)),
                    child,
                    cx.entity(),
                    false,
                    cx.theme(),
                ))
            })
            .child(
                icon(if open {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                })
                .with_size(zpx(12.))
                .text_color(theme.muted_foreground)
                .flex_shrink_0(),
            )
            .on_click(cx.listener(move |this, _, _window, cx| {
                if let Some(detail) = &mut this.detail {
                    toggle_expanded_row(&mut detail.expanded_tool_rows, key);
                    detail.msg_list.remeasure_items(owner..owner + 1);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// 一次调用的详情:命令(`$ 命令` + 输出)、改文件(差异)、读 / 搜 / 网页(结果)、其余工具
    /// (Input / Output)。很长的先露 20 行,底下 "Show all";悬停右上角出复制钮
    fn tool_detail(
        &self,
        owner: usize,
        row: &ToolRow,
        transcript: &[TranscriptMessage],
        in_list: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(call) = call_of(transcript, row) else {
            return div().into_any_element();
        };
        let key = (row.msg, row.call);
        let full = self
            .detail
            .as_ref()
            .is_some_and(|d| d.full_tool_rows.contains(&key));
        let theme = cx.theme();
        let accents = crate::theme::accents(theme.mode.is_dark());
        let mono = theme.mono_font_family.clone();
        let id = format!("{}-{}", row.msg, row.call);
        let output = call.output.as_deref().filter(|o| !o.trim().is_empty());

        // 每一行:(文字, 字色, 行底)
        let mut lines: Vec<(SharedString, Hsla, Option<Hsla>)> = Vec::new();
        let mut copy = String::new();
        match row.info.kind {
            ToolKind::Run => {
                let command = row.info.command.clone().unwrap_or_default();
                lines.push((format!("$ {command}").into(), theme.foreground, None));
                copy.push_str(&command);
                if let Some(out) = output {
                    lines.extend(out.lines().map(|l| {
                        (
                            SharedString::from(l.to_string()),
                            theme.muted_foreground,
                            None,
                        )
                    }));
                    copy.push('\n');
                    copy.push_str(out);
                }
            }
            ToolKind::Edit if row.diff.is_some() => {
                for line in row.diff.iter().flatten() {
                    let (text, fg, bg) = match line {
                        DiffLine::Same(l) => (format!("  {l}"), theme.foreground, None),
                        DiffLine::Added(l) => (
                            format!("+ {l}"),
                            theme.foreground,
                            Some(accents.diff_add_bg),
                        ),
                        DiffLine::Removed(l) => (
                            format!("− {l}"),
                            theme.foreground,
                            Some(accents.diff_del_bg),
                        ),
                        DiffLine::File(f) => (f.clone(), theme.muted_foreground, None),
                    };
                    lines.push((text.into(), fg, bg));
                }
                // 复制给原文:补丁类给补丁本身,其余给工具输入(展示行换了减号、加了缩进)
                copy = tool_kind::patch_source(&call.name, call.input.as_deref())
                    .or_else(|| call.input.clone())
                    .unwrap_or_else(|| call.input_preview.clone());
                // 没改成的,差异下面接着给失败原因:差异只是拟议的改动,光看它像是改成了
                // (Codex review 2026-12-20)
                if let Some(out) = output.filter(|_| row.failed) {
                    lines.push((SharedString::default(), theme.muted_foreground, None));
                    lines.extend(out.lines().map(|l| {
                        (
                            SharedString::from(l.to_string()),
                            theme.muted_foreground,
                            None,
                        )
                    }));
                    copy.push_str("\n\n");
                    copy.push_str(out);
                }
            }
            ToolKind::Read | ToolKind::Search | ToolKind::WebSearch | ToolKind::Fetch
                if output.is_some() =>
            {
                let out = output.unwrap_or_default();
                lines.extend(out.lines().map(|l| {
                    (
                        SharedString::from(l.to_string()),
                        theme.muted_foreground,
                        None,
                    )
                }));
                copy.push_str(out);
            }
            _ => {
                // 其余工具:沿用原来的 Input / Output 两段(前 600 字、复制原文)
                let mut col = v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(zpx(8.))
                    .px(zpx(14.))
                    .py(zpx(10.));
                if let Some(child) = call.child_id.clone() {
                    col = col.child(h_flex().child(open_child_button(
                        SharedString::from(format!("tool-detail-child-{id}")),
                        child,
                        cx.entity(),
                        true,
                        theme,
                    )));
                }
                let input = call
                    .input
                    .as_deref()
                    .and_then(non_blank_tool_text)
                    .or_else(|| non_blank_tool_text(&call.input_preview));
                if let Some(input) = input {
                    col = col.child(tool_section(
                        format!("tool-copy-{id}-input").into(),
                        t("Input"),
                        input,
                        false,
                        mono.clone(),
                        cx,
                    ));
                }
                if let Some(out) = output {
                    col = col.child(tool_section(
                        format!("tool-copy-{id}-output").into(),
                        t("Output"),
                        out,
                        call.is_error,
                        mono.clone(),
                        cx,
                    ));
                }
                return div()
                    .w_full()
                    .min_w_0()
                    .bg(accents.code)
                    .when(in_list, |d| d.border_t_1().border_color(theme.border))
                    .child(col)
                    .into_any_element();
            }
        }

        let total = lines.len();
        let shown = if full { total } else { total.min(DETAIL_LINES) };
        let group: SharedString = format!("tool-detail-{id}").into();
        let copy_tip: SharedString = t("Copy").into();
        let diff = row.diff.is_some() && row.info.kind == ToolKind::Edit;
        v_flex()
            .id(SharedString::from(format!("tool-detail-{id}")))
            .group(group.clone())
            .relative()
            .w_full()
            .min_w_0()
            .bg(accents.code)
            .when(in_list, |d| d.border_t_1().border_color(theme.border))
            .py(if diff { zpx(8.) } else { zpx(10.) })
            .font_family(mono)
            .text_size(MONO_TEXT)
            .line_height(relative(1.65))
            .children(lines.into_iter().take(shown).map(|(text, fg, bg)| {
                div()
                    .w_full()
                    .min_w_0()
                    .px(zpx(14.))
                    .whitespace_normal()
                    .text_color(fg)
                    .when_some(bg, |d, bg| d.bg(bg))
                    .child(text)
            }))
            .when(total > shown || (full && total > DETAIL_LINES), |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("tool-detail-more-{id}")))
                        .px(zpx(14.))
                        .pt(zpx(6.))
                        .font_family(theme.font_family.clone())
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme.foreground))
                        .child(if full {
                            t("Show less").to_string()
                        } else {
                            crate::tf!("Show all {} lines", total)
                        })
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            if let Some(detail) = &mut this.detail {
                                toggle_expanded_row(&mut detail.full_tool_rows, key);
                                detail.msg_list.remeasure_items(owner..owner + 1);
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("tool-detail-copy-{id}")))
                    .absolute()
                    .top(zpx(6.))
                    .right(zpx(8.))
                    .size(zpx(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(RADIUS_BADGE)
                    .cursor_pointer()
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .bg(accents.code)
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.secondary_hover).text_color(theme.foreground))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(copy_tip.clone()).build(window, cx)
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    })
                    .child(icon("icons/copy.svg").with_size(zpx(12.))),
            )
            .into_any_element()
    }
}

fn call_of<'a>(transcript: &'a [TranscriptMessage], row: &ToolRow) -> Option<&'a ToolCallView> {
    transcript.get(row.msg)?.tool_calls.get(row.call)
}

#[cfg(test)]
mod tests {
    use super::{run_summary, MessageKind, MessageRole, ToolIndex, TranscriptMessage};
    use wake_core::models::ToolCallView;

    fn call(name: &str, input: &str) -> ToolCallView {
        ToolCallView {
            id: String::new(),
            name: name.into(),
            input_preview: String::new(),
            input: Some(input.into()),
            output: None,
            is_error: false,
            child_id: None,
        }
    }

    fn assistant(text: &str, calls: Vec<ToolCallView>) -> TranscriptMessage {
        TranscriptMessage {
            seq: 0,
            role: MessageRole::Assistant,
            kind: MessageKind::Text,
            text: text.into(),
            truncated: false,
            tool_calls: calls,
            thinking: None,
            timestamp: None,
            model: None,
            images: Vec::new(),
        }
    }

    #[test]
    fn tool_only_messages_merge_into_the_run_before_them() {
        let messages = vec![
            assistant(
                "Let me look.",
                vec![call("Read", r#"{"file_path": "/p/a.ts"}"#)],
            ),
            assistant("", vec![call("Grep", r#"{"pattern": "rateLimit("}"#)]),
            assistant(
                "",
                vec![call(
                    "Edit",
                    r#"{"file_path": "/p/a.ts", "old_string": "x", "new_string": "y"}"#,
                )],
            ),
            assistant("Done.", vec![]),
            assistant("", vec![call("Bash", r#"{"command": "npm test"}"#)]),
        ];
        let index = ToolIndex::build(&messages, "/p");
        let run = index.run(0).expect("run at the first message");
        assert_eq!(run.rows.len(), 3);
        assert_eq!(run.last, 2);
        assert_eq!(index.owner_of(1), Some(0));
        assert_eq!(index.owner_of(2), Some(0));
        // 中间隔了正文:另起一簇
        assert_eq!(index.owner_of(4), None);
        assert!(index.run(4).is_some());
    }

    #[test]
    fn summaries_group_by_kind_in_order_and_name_a_single_action() {
        let messages = vec![
            assistant(
                "",
                vec![
                    call("Read", r#"{"file_path": "/p/src/server.ts"}"#),
                    call("Grep", r#"{"pattern": "rateLimit("}"#),
                    call(
                        "Edit",
                        r#"{"file_path": "/p/src/server.ts", "old_string": "a", "new_string": "b"}"#,
                    ),
                    call(
                        "Edit",
                        r#"{"file_path": "/p/test/probes.ts", "old_string": "a", "new_string": "b"}"#,
                    ),
                    call("Bash", r#"{"command": "npm test -- probes"}"#),
                ],
            ),
            assistant("ok", vec![]),
            assistant("", vec![call("Bash", r#"{"command": "npm test"}"#)]),
        ];
        let index = ToolIndex::build(&messages, "/p");
        assert_eq!(
            run_summary(index.run(0).unwrap()),
            "Read a file, searched code, edited 2 files, ran a command"
        );
        assert_eq!(run_summary(index.run(2).unwrap()), "Ran npm test");
    }
}
