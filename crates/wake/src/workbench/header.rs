//! 阅读区头部(2026-12-17 定稿):只有一行,高度 = 横带高度,底线与左列面板的上边线同一像素行。
//! 左:品牌图标 + 标题 + 紧跟标题的"更多";右:My prompts 两段切换、收藏、信息区开关、恢复(最右)。
//! 会话详情、记忆、技能三个阅读面共用这个外框;记忆、技能右端只有信息区开关。
//! "哪些算我的提问"沿用 side-session-notes 里 prompt-outline-plan.md 的口径

use super::*;
use gpui_component::Colorize as _;

/// My prompts 两段切换的宽(2 + 34 + 34 + 2)与它到收藏钮的间距;阅读头算标题能有多宽时要用
pub(super) const PROMPTS_TOGGLE_WIDTH: Zpx = Zpx(72.);
pub(super) const PROMPTS_TOGGLE_GAP: Zpx = Zpx(8.);

/// 用户的一问:在 transcript 里的下标、seq、压成一行的文字(None = 只有图片)、全文(清洗后、
/// 保留换行;只有图片时为空)、时间,与这一轮里 agent 的回复数、工具调用数(到下一问为止)
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PromptEntry {
    pub(super) ix: usize,
    pub(super) seq: i64,
    pub(super) label: Option<String>,
    pub(super) text: String,
    pub(super) ts: Option<i64>,
    pub(super) replies: usize,
    pub(super) tool_calls: usize,
}

/// 哪些消息算"提问":用户写的正文。系统注入的(Meta)与上下文压缩摘要不算;清洗后为空
/// 的,有图片的留下(写 "Image"),原文是命令输出(`<local-command-`)的跳过,其余退回原文
pub(super) fn prompt_entries(messages: &[TranscriptMessage]) -> Vec<PromptEntry> {
    let mut entries: Vec<PromptEntry> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| matches!(m.role, MessageRole::User) && m.kind == MessageKind::Text)
        .filter_map(|(ix, m)| {
            let (label, text) = match wake_core::adapters::prompt_line(&m.text) {
                Some(line) => (
                    Some(line),
                    wake_core::adapters::prompt_text(&m.text).unwrap_or_default(),
                ),
                None if !m.images.is_empty() => (None, String::new()),
                None if m.text.trim_start().starts_with("<local-command-") => return None,
                None => {
                    let raw = one_line(&m.text, 120);
                    if raw.trim().is_empty() {
                        return None;
                    }
                    (Some(raw), m.text.trim().to_string())
                }
            };
            Some(PromptEntry {
                ix,
                seq: m.seq,
                label,
                text,
                ts: m.timestamp,
                replies: 0,
                tool_calls: 0,
            })
        })
        .collect();
    // 每一轮 = 这一问到下一问之前:agent 有正文的消息算一条回复,工具调用逐个数
    let ends: Vec<usize> = entries
        .iter()
        .skip(1)
        .map(|e| e.ix)
        .chain(std::iter::once(messages.len()))
        .collect();
    for (entry, end) in entries.iter_mut().zip(ends) {
        for m in &messages[entry.ix + 1..end] {
            if matches!(m.role, MessageRole::Assistant) {
                entry.replies += usize::from(!m.text.trim().is_empty());
                entry.tool_calls += m.tool_calls.len();
            }
        }
    }
    entries
}

/// 视口顶上那一行所在的那一问 = 最后一个钉顶行不在它下面的。列表停在末尾时 gpui 给的是
/// "条数"这个哨兵值,按最后一问算
pub(super) fn current_prompt(
    entries: &[PromptEntry],
    messages: &[TranscriptMessage],
    top: usize,
) -> Option<usize> {
    if entries.is_empty() {
        return None;
    }
    if top >= messages.len() {
        return Some(entries.len() - 1);
    }
    Some(
        entries
            .iter()
            .rposition(|e| hidden_run_start(messages, e.ix) <= top)
            .unwrap_or(0),
    )
}

/// 整页的一行页头(Insights、清理记录;2026-12-19 用户定):与阅读头同高、同一条底线(高 = 横带高
/// + 1px 底线),左内边距 24。左起可选一个前导件(清理记录的 Back),标题 14 semibold,隔 10 跟一句
/// 12 muted 的副标题(基线对齐、放不下截断);右端可选一组按钮
pub(super) fn page_header(
    id: &'static str,
    leading: Option<AnyElement>,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    trailing: Option<AnyElement>,
    theme: &gpui_component::Theme,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .w_full()
        .h(super::shell::BAND_HEIGHT.get() + px(1.))
        // 有前导钮(Back)时左边让出它自己的内边距,箭头仍落在 24 附近
        .pl(if leading.is_some() {
            SPACE_LG
        } else {
            SPACE_XXL
        })
        .pr(SPACE_MD)
        .gap(SPACE_MD)
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(SPACE_SM)
                .items_center()
                .children(leading.map(|el| div().flex_shrink_0().child(el)))
                .child(
                    h_flex()
                        .min_w_0()
                        .items_baseline()
                        .gap(zpx(10.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(FONT_BODY)
                                .font_semibold()
                                .text_color(theme.foreground)
                                .child(title.into()),
                        )
                        .when_some(subtitle, |row, subtitle| {
                            row.child(
                                div()
                                    .min_w_0()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.muted_foreground)
                                    .truncated_text(subtitle, FONT_CAPTION, READER_MAX_WIDTH),
                            )
                        }),
                ),
        )
        .children(trailing.map(|el| div().flex_shrink_0().child(el)))
}

/// 头部外框(会话详情、记忆、技能三处共用):一行,定高 = 横带高 + 1px 底线(gpui 的边框算在
/// 盒子里),线落在 [横带高, 横带高+1),与左列面板的上边线同一行;高度从 `BAND_HEIGHT` 推,
/// 横带改高两边一起动。左:图标 + 标题(14 semibold,单行截断,悬停看全名)+ 紧跟标题的
/// `after_title`(会话详情的"更多",照 Claude 对话的样子贴着标题,用户 2026-12-18);右:`actions`
pub(super) fn detail_header_frame(
    id: &'static str,
    lead: AnyElement,
    title: SharedString,
    after_title: Option<AnyElement>,
    actions: Vec<AnyElement>,
    width: Zpx,
    theme: &gpui_component::Theme,
) -> Stateful<Div> {
    let title_tooltip = title.clone();
    // 标题格最宽多宽(给 truncate_cjk 数标点用):头部宽减去左右内边距、16 图标 + 9 间距、
    // 标题与按钮的间距,再减每颗按钮的最小宽 28 与按钮间的 2、标题后那颗按钮(28 + 2)——
    // 按钮只会更宽,所以这是上限,不会少数。比 28 宽的固定件(My prompts 两段切换)由调用方
    // 从 width 里先减掉多出的部分
    let n = actions.len() as f32;
    let trailing = if after_title.is_some() { 28. + 2. } else { 0. };
    let title_max = Zpx((width.0
        - SPACE_XXL.0
        - SPACE_MD.0 * 2.
        - 16.
        - 9.
        - 28. * n
        - 2. * (n - 1.).max(0.)
        - trailing)
        .max(FONT_BODY.0));
    h_flex()
        .id(id)
        .flex_shrink_0()
        .w_full()
        .h(super::shell::BAND_HEIGHT.get() + px(1.))
        // 左内边距 24:与正文的阅读轴一致(正文行左右也是 24)。2026-12-18 试过改成 12 与搜索框
        // 到竖线的距离对称,用户看过觉得更丑,改回
        .pl(SPACE_XXL)
        // 右内边距 12:顶部带框控件都离自己那一侧 12(搜索框离竖线、Open In 离窗口右边)。
        // 2026-12-18 试过 24,标题少 12 宽、按钮像没贴边,改回
        .pr(SPACE_MD)
        .gap(SPACE_MD)
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(zpx(9.))
                .items_center()
                .child(div().flex_shrink_0().child(lead))
                .child(
                    // 标题先截断、按钮紧跟其后(间距 2),再往右是空白
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(zpx(2.))
                        .items_center()
                        .child(
                            div()
                                .id((ElementId::from(id), "title"))
                                .min_w_0()
                                .truncate_cjk(&title, FONT_BODY, title_max)
                                .text_size(FONT_BODY)
                                .font_semibold()
                                .child(title)
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(title_tooltip.clone())
                                        .build(window, cx)
                                }),
                        )
                        .children(after_title.map(|el| div().flex_shrink_0().child(el))),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap(zpx(2.))
                .items_center()
                .children(actions),
        )
}

/// 两段切换里选中段的极轻阴影(只浅色用):0.5 的描边 + 0 1 2 的落影,都是 10% 黑。阅读头的
/// My prompts 与会话筛选面板的 Projects / Agents 共用
pub(super) fn segment_on_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.10),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: zpx(0.5),
            inset: false,
        },
        BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.10),
            offset: point(px(0.), zpx(1.)),
            blur_radius: zpx(2.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

impl Workbench {
    /// My prompts:只有图标的两段切换(用户 2026-12-17 定,方案 D)。左段完整对话
    /// (message-square)、右段只看自己的提问(user);选中段浅色白底带极轻阴影、深色抬一档,
    /// 图标正文色;未选中段无底、次要文字色,悬停变正文色。不用蓝、不写字与数,数量在右段的
    /// tooltip 里。点已选中的那段不动。少于两问不画
    pub(super) fn my_prompts_button(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let detail = self.detail.as_ref()?;
        if detail.loading || detail.prompts.len() < 2 {
            return None;
        }
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let accents = crate::theme::accents(dark);
        let on = detail.prompts_view.is_some();
        let count = detail.prompts.len();
        let segment = |id: &'static str,
                       glyph: &'static str,
                       selected: bool,
                       tip: SharedString,
                       want: bool| {
            div()
                .id(id)
                .w(zpx(34.))
                .h(zpx(22.))
                .flex_shrink_0()
                .rounded(zpx(5.))
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |d| {
                    d.bg(accents.segment_on)
                        .text_color(theme.foreground)
                        .when(!dark, |d| d.shadow(segment_on_shadow()))
                })
                .when(!selected, |d| {
                    d.cursor_pointer()
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.text_color(theme.foreground))
                })
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _window, cx| {
                    let showing = this
                        .detail
                        .as_ref()
                        .is_some_and(|d| d.prompts_view.is_some());
                    if showing != want {
                        this.toggle_prompts_view(cx);
                    }
                }))
                .child(icon(glyph).with_size(zpx(14.)))
        };
        Some(
            h_flex()
                .id(("my-prompts", detail.load_id as usize))
                .flex_shrink_0()
                .w(PROMPTS_TOGGLE_WIDTH)
                .h(zpx(26.))
                .p(zpx(2.))
                .rounded(zpx(7.))
                .bg(accents.segment_track)
                // 按钮组的间距是 2,与收藏钮之间要 8
                .mr(PROMPTS_TOGGLE_GAP - zpx(2.))
                .child(segment(
                    "my-prompts-full",
                    "icons/message-square.svg",
                    !on,
                    t("Full conversation").into(),
                    false,
                ))
                .child(segment(
                    "my-prompts-mine",
                    "icons/user.svg",
                    on,
                    crate::tf!("My prompts · {}", count).into(),
                    true,
                ))
                .into_any_element(),
        )
    }

    /// 信息区(右边栏)开关:带圆点的列表图标(lucide `list`,参照 Claude 桌面端的信息区钮),
    /// 开着时中性灰圆角底。头部里排在收藏之后、更多之前(恢复在最右)
    pub(super) fn side_toggle_button(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let on = self.side_visible();
        let tip: SharedString = format!(
            "{}  {}",
            if on {
                t("Hide Details")
            } else {
                t("Show Details")
            },
            key_hint(super::side::TOGGLE_SIDE_KEYSTROKE)
        )
        .into();
        div()
            .id("side-toggle")
            .size(zpx(28.))
            .flex_shrink_0()
            .rounded(RADIUS_BUTTON)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(on, |b| b.bg(theme.list_active).text_color(theme.foreground))
            // 关着时与旁边的收藏、更多(gpui-component ghost 钮)同色同悬停:图标
            // `secondary_foreground`、悬停底 secondary 加深 / 提亮一成。原先用 muted 看着比它们浅
            // (用户 2026-12-18)
            .when(!on, |b| {
                let hover_bg = if theme.mode.is_dark() {
                    theme.secondary.lighten(0.1).opacity(0.8)
                } else {
                    theme.secondary.darken(0.1).opacity(0.8)
                };
                b.text_color(theme.secondary_foreground)
                    .hover(move |s| s.bg(hover_bg))
            })
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(cx.listener(|this, _, _window, cx| this.toggle_side(cx)))
            .child(icon("icons/list.svg").with_size(zpx(16.)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // 不用 `super::*`:那会把 gpui 的 `test` 属性宏一起带进来,`#[test]` 展开成死循环
    use super::{current_prompt, prompt_entries, MessageKind, MessageRole, TranscriptMessage};
    use wake_core::models::ToolCallView;

    fn msg(seq: i64, role: MessageRole, kind: MessageKind, text: &str) -> TranscriptMessage {
        TranscriptMessage {
            seq,
            role,
            kind,
            text: text.to_string(),
            truncated: false,
            tool_calls: Vec::new(),
            thinking: None,
            timestamp: None,
            model: None,
            images: Vec::new(),
        }
    }

    #[test]
    fn prompts_skip_meta_summaries_and_command_output() {
        let messages = vec![
            msg(
                1,
                MessageRole::User,
                MessageKind::Meta,
                "<system-reminder>x</system-reminder>",
            ),
            msg(2, MessageRole::User, MessageKind::Text, "first question"),
            msg(3, MessageRole::Assistant, MessageKind::Text, "answer"),
            msg(
                4,
                MessageRole::User,
                MessageKind::Text,
                "<local-command-stdout>ok</local-command-stdout>",
            ),
            msg(5, MessageRole::User, MessageKind::CompactSummary, "summary"),
            msg(6, MessageRole::User, MessageKind::Text, "second question"),
        ];
        let entries = prompt_entries(&messages);
        let seqs: Vec<i64> = entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![2, 6]);
        assert_eq!(entries[0].label.as_deref(), Some("first question"));
    }

    #[test]
    fn prompts_count_replies_and_tool_calls_up_to_the_next_prompt() {
        let mut call = msg(3, MessageRole::Assistant, MessageKind::Text, "");
        call.tool_calls = vec![ToolCallView {
            id: "t1".into(),
            name: "Bash".into(),
            input_preview: String::new(),
            input: None,
            output: None,
            is_error: false,
            child_id: None,
        }];
        let messages = vec![
            msg(
                1,
                MessageRole::User,
                MessageKind::Text,
                "first\n\n\nline two",
            ),
            msg(2, MessageRole::Assistant, MessageKind::Text, "looking"),
            call,
            msg(4, MessageRole::Assistant, MessageKind::Text, "done"),
            msg(5, MessageRole::User, MessageKind::Text, "second"),
            msg(6, MessageRole::Assistant, MessageKind::Text, "ok"),
        ];
        let entries = prompt_entries(&messages);
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].replies, entries[0].tool_calls), (2, 1));
        assert_eq!((entries[1].replies, entries[1].tool_calls), (1, 0));
        // 全文保留换行,连续空行收成一行
        assert_eq!(entries[0].text, "first\n\nline two");
        assert_eq!(entries[0].label.as_deref(), Some("first line two"));
    }

    #[test]
    fn current_prompt_follows_the_top_row_and_the_end_sentinel() {
        let messages = vec![
            msg(1, MessageRole::User, MessageKind::Text, "a"),
            msg(2, MessageRole::Assistant, MessageKind::Text, "b"),
            msg(3, MessageRole::User, MessageKind::Text, "c"),
            msg(4, MessageRole::Assistant, MessageKind::Text, "d"),
        ];
        let entries = prompt_entries(&messages);
        assert_eq!(current_prompt(&entries, &messages, 0), Some(0));
        assert_eq!(current_prompt(&entries, &messages, 1), Some(0));
        assert_eq!(current_prompt(&entries, &messages, 2), Some(1));
        assert_eq!(current_prompt(&entries, &messages, 4), Some(1));
        assert_eq!(current_prompt(&[], &messages, 0), None);
    }
}
