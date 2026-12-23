//! My prompts(只看我发的,2026-12-17 定稿,取代头部的提问目录浮层):阅读区的一个视图开关,
//! 不是浮层。开着时正文换成只列用户自己的提问:序号、全文(很长的收到约 6 行,可展开)、下面
//! 一行小字 "时间 · N replies, M tool calls"(跟上一问不在同一天时带上日子);图片与对话里同一个图片条
//! (显示不了的写明原因,点开放大)。
//!
//! 点一条:关掉开关,回到完整对话并定位到那一问、短暂高亮;再点开关直接退出时回到进入前的
//! 滚动位置。打开时定位到当前阅读位置对应的那一问;换会话自动关掉(状态挂在 DetailState 上)。
//! 用独立的虚拟列表状态,不在原对话列表上反复 splice——那会丢滚动位置;原列表不画的这段时间
//! 它的滚动锚点原样留着

use super::*;
use std::time::Duration;

/// 全文收起时最多露出的行数,与这么多字(量不到真实折行:按 680 阅读宽一行约 70 字估)。
/// gpui 的 line_clamp 对带硬换行的文字不管用(每段各算各的、后面的段落不折行),所以收起时
/// 直接截文字
const CLAMP_LINES: usize = 6;
const CLAMP_CHARS: usize = 360;
/// 跳回对话后那一问高亮多久
const FLASH: Duration = Duration::from_millis(1600);

/// 开着的 My prompts 视图
pub(super) struct PromptsView {
    list: gpui::ListState,
    /// 进入前对话列表的滚动位置。列表停在末尾时 gpui 给的是"条数"这个哨兵,scroll_to 照样认它
    /// (= 回到末尾),所以原样存、原样还
    back_to: gpui::ListOffset,
    /// 展开了全文的(按目录序号)
    expanded: HashSet<usize>,
}

impl Workbench {
    /// 头部开关:关着就打开(定位到当前阅读位置对应的那一问),开着就退出(回到进入前的位置)
    pub(super) fn toggle_prompts_view(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if let Some(view) = detail.prompts_view.take() {
            detail.msg_list.scroll_to(view.back_to);
        } else {
            if detail.loading || detail.prompts.len() < 2 {
                return;
            }
            let back_to = detail.msg_list.logical_scroll_top();
            let current =
                header::current_prompt(&detail.prompts, &detail.transcript, back_to.item_ix)
                    .unwrap_or(0);
            let list =
                gpui::ListState::new(detail.prompts.len(), gpui::ListAlignment::Top, zpx(256.));
            list.scroll_to(gpui::ListOffset {
                item_ix: current,
                offset_in_item: Pixels::ZERO,
            });
            detail.prompts_view = Some(PromptsView {
                list,
                back_to,
                expanded: HashSet::new(),
            });
        }
        cx.notify();
    }

    /// esc:视图开着就退出(与再点开关一样回到进入前的位置),返回是否退了
    pub(super) fn close_prompts_view(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.prompts_view.is_some())
        {
            self.toggle_prompts_view(cx);
            true
        } else {
            false
        }
    }

    /// 点了一条:关掉视图,回到完整对话并钉到那一问(前面紧挨着的"已隐藏"卡收着就连卡一起
    /// 钉顶,展开着就直接钉这一问——展开的卡可能比视口还高),短暂高亮
    fn show_prompt_in_conversation(&mut self, load_id: u64, n: usize, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut().filter(|d| d.load_id == load_id) else {
            return;
        };
        let Some(entry) = detail.prompts.get(n) else {
            return;
        };
        let (ix, seq) = (entry.ix, entry.seq);
        detail.prompts_view = None;
        let run = hidden_run_start(&detail.transcript, ix);
        let pin = if run < ix && !detail.expanded_hidden.contains(&run) {
            run
        } else {
            ix
        };
        pin_list_row(&detail.msg_list, pin);
        detail.flash_seq = Some(seq);
        detail.flash_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH).await;
            this.update(cx, |this, cx| {
                if let Some(detail) = this
                    .detail
                    .as_mut()
                    .filter(|d| d.load_id == load_id && d.flash_seq == Some(seq))
                {
                    detail.flash_seq = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn toggle_prompt_expanded(&mut self, load_id: u64, n: usize, cx: &mut Context<Self>) {
        let Some(view) = self
            .detail
            .as_mut()
            .filter(|d| d.load_id == load_id)
            .and_then(|d| d.prompts_view.as_mut())
        else {
            return;
        };
        toggle_expanded_row(&mut view.expanded, n);
        // 行高变了:这一行重量,别的行不动
        view.list.splice(n..n + 1, 1);
        cx.notify();
    }

    /// 视图本体:独立的变高虚拟列表,占满正文区
    pub(super) fn render_prompts_view(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let list = self.detail.as_ref()?.prompts_view.as_ref()?.list.clone();
        let entity = cx.entity().downgrade();
        Some(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(cx.theme().background)
                .relative()
                .child(
                    gpui::list(list.clone(), move |n, _, cx| {
                        entity
                            .upgrade()
                            .map(|e| e.update(cx, |this, cx| this.render_prompt_row(n, cx)))
                            .unwrap_or_else(|| div().into_any_element())
                    })
                    .size_full(),
                )
                .vertical_scrollbar(&list)
                .into_any_element(),
        )
    }

    fn render_prompt_row(&mut self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = self.detail.as_ref() else {
            return div().into_any_element();
        };
        let Some(view) = detail.prompts_view.as_ref() else {
            return div().into_any_element();
        };
        let prompts = detail.prompts.clone();
        let Some(entry) = prompts.get(n) else {
            return div().into_any_element();
        };
        let load_id = detail.load_id;
        let expanded = view.expanded.contains(&n);
        let shots = detail.images.get(entry.ix).cloned().unwrap_or_default();
        let theme = cx.theme();
        let digits = prompts.len().to_string().len();
        let clamped = clamp_text(&entry.text);
        let long = clamped.is_some();

        // 时间只写钟点;跟上一问不在同一天时连日子一起写
        let time = entry.ts.map_or_else(String::new, |ts| {
            let prev = n.checked_sub(1).and_then(|p| prompts[p].ts);
            if prev.is_some_and(|p| !crate::format::same_day(p, ts)) {
                crate::format::day_time_labeled(ts)
            } else {
                crate::format::clock_time(ts)
            }
        });
        let mut counts: Vec<String> = Vec::new();
        if entry.replies > 0 {
            counts.push(crate::tp!("{} reply", "{} replies", entry.replies));
        }
        if entry.tool_calls > 0 {
            counts.push(crate::tp!(
                "{} tool call",
                "{} tool calls",
                entry.tool_calls
            ));
        }
        let meta: SharedString = [time, counts.join(", ")]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ")
            .into();

        let group: SharedString = format!("prompt-row-{n}").into();
        // 图片与对话里那一条用同一个图片条(同一份槽位):看得到的一样看得到,看不到的写同一个
        // 原因("Image omitted" / "Preview unavailable"),点开放大、另存都一样;点图不触发跳转
        let thumbs = (!shots.is_empty()).then(|| {
            image_strip(
                entry.ix,
                0,
                &shots,
                theme.border,
                theme.popover,
                theme.muted_foreground,
                cx.entity(),
            )
            .mt(zpx(6.))
        });
        let text = (!entry.text.is_empty()).then(|| {
            div()
                .text_size(FONT_MSG_USER)
                .line_height(relative(1.65))
                .text_color(theme.foreground)
                .child(match clamped.filter(|_| !expanded) {
                    Some(short) => short,
                    None => entry.text.clone(),
                })
        });
        let more = long.then(|| {
            div()
                .id(("prompt-more", n))
                .mt(zpx(2.))
                .text_size(FONT_CAPTION)
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.text_color(theme.foreground))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    this.toggle_prompt_expanded(load_id, n, cx);
                }))
                .child(if expanded {
                    t("Show less")
                } else {
                    t("Show more")
                })
        });

        div()
            .w_full()
            .flex()
            .justify_center()
            .px(SPACE_XXL)
            // 第一问的字距顶与对话同为 24(行自己有 12 的内边距,悬停底要用)
            .when(n == 0, |d| d.pt(spacing::TOP.get() - SPACE_MD.get()))
            .when(n + 1 == prompts.len(), |d| d.pb(SPACE_XXL))
            .child(
                div().w_full().max_w(READER_MAX_WIDTH).min_w_0().child(
                    h_flex()
                        .id(("prompt-row", n))
                        .group(group.clone())
                        .items_start()
                        .gap(SPACE_MD)
                        .mx(-zpx(14.))
                        .px(zpx(14.))
                        .py(SPACE_MD)
                        .rounded(zpx(10.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.show_prompt_in_conversation(load_id, n, cx)
                        }))
                        .child(
                            div()
                                .w(zpx(7. * digits as f32 + 2.))
                                .flex_shrink_0()
                                .text_right()
                                .text_size(FONT_CAPTION)
                                .line_height(relative(1.95))
                                .text_color(theme.muted_foreground)
                                .child((n + 1).to_string()),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .children(text)
                                .when(entry.text.is_empty() && shots.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .text_size(FONT_MSG_USER)
                                            .text_color(theme.muted_foreground)
                                            .child(t("Image")),
                                    )
                                })
                                .children(thumbs)
                                .children(more)
                                .when(!meta.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .mt(zpx(4.))
                                            .text_size(FONT_LABEL)
                                            .text_color(theme.muted_foreground)
                                            .child(meta),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .invisible()
                                .group_hover(group, |s| s.visible())
                                .text_size(FONT_CAPTION)
                                .line_height(relative(1.95))
                                .text_color(theme.muted_foreground)
                                .child(t("Show in conversation")),
                        ),
                ),
            )
            .into_any_element()
    }
}

/// 收起时露出的那一截:前 `CLAMP_LINES` 行、至多 `CLAMP_CHARS` 字,末尾补省略号;本来就不长
/// 给 None(不出 Show more)
fn clamp_text(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = 0;
    for (n, line) in text.lines().enumerate() {
        let len = line.chars().count();
        if n == CLAMP_LINES || chars + len > CLAMP_CHARS {
            if n < CLAMP_LINES && chars < CLAMP_CHARS {
                if n > 0 {
                    out.push('\n');
                }
                out.extend(line.chars().take(CLAMP_CHARS - chars));
            }
            out.push('…');
            return Some(out);
        }
        if n > 0 {
            out.push('\n');
        }
        out.push_str(line);
        chars += len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{clamp_text, CLAMP_CHARS, CLAMP_LINES};

    #[test]
    fn short_prompts_are_not_clamped() {
        assert_eq!(clamp_text("one\ntwo"), None);
        assert_eq!(clamp_text(&"x".repeat(CLAMP_CHARS)), None);
    }

    #[test]
    fn long_prompts_keep_the_first_lines_or_chars() {
        let many: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        let short = clamp_text(&many).unwrap();
        assert_eq!(short.lines().count(), CLAMP_LINES);
        assert!(short.ends_with("line 6…"));
        let wide = clamp_text(&"y".repeat(CLAMP_CHARS + 10)).unwrap();
        assert_eq!(wide.chars().count(), CLAMP_CHARS + 1);
    }
}
