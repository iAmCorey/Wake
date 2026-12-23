//! 右边栏(2026-12-17 定稿,取代头部的信息浮层):阅读区右侧一栏,放这份东西的元信息
//! (Details)与子会话(Sub-sessions)。会话、记忆、技能三个阅读面共用。
//!
//! 宽 264、左边一条竖线,顶边就是头部底线。默认收起,开关跨启动记住(`SIDE_PREF`)。阅读区
//! 够宽时把正文往左挤;不够宽(1100 宽的窗口里阅读区该有的宽度,按缩放后的实际可用宽度算)时
//! 浮在正文上、带投影,点外面或 esc 收起——浮层态不改写记住的开关。内容超高时整栏滚动

use super::*;
use std::time::{Duration, Instant};

/// 右栏开关的记忆(store 偏好,跨启动)
pub(super) const SIDE_PREF: &str = "side_panel";
/// 右栏开关的键位(⌥⌘B,与 VS Code 的副侧栏开关同一个位置);tooltip 与 main.rs 的绑定同源
pub(crate) const TOGGLE_SIDE_KEYSTROKE: &str = "secondary-alt-b";
const SIDE_WIDTH: Zpx = Zpx(264.);
/// 阅读区(不含右栏)至少这么宽,右栏才放进版面:定这个数时是 1100 宽的窗口减去当时的窄栏 48、
/// 列表 356 与竖线,即 695(窄栏后来改成 54,门槛没跟着动——别从现在的常量重算,那会把门槛
/// 挪 6)。按阅读区算而不按窗口算,窄栏折叠与缩放档位都自动算进去
const DOCK_MIN_READER: Zpx = Zpx(695.);
const ROW_HEIGHT: Zpx = Zpx(28.);
const ROW_TEXT: Zpx = Zpx(12.5);
/// 主值最宽:一行的可用宽(264 − 两边 16 − 图标 15 − 复制钮 20 − 间距)
const MAIN_MAX: Zpx = Zpx(160.);
/// 浮层态被"点外面"收起后,这么久之内再点开关当作同一下点击(按下收起、抬起又打开)
const REOPEN_GUARD: Duration = Duration::from_millis(300);

/// 一行的值点了做什么
#[derive(Clone)]
pub(super) enum SideAction {
    /// 在文件管理器里打开(`select` = 选中这个文件,否则打开这个目录)
    Reveal { path: String, select: bool },
    /// 打开另一条会话(父会话、子会话)
    Session(String),
    /// 打开 Claude Code 清理期限的说明弹窗(`retention.rs`)
    Retention,
}

/// 一行:图标 + 主值 + muted 副值;悬停时右端出复制钮
pub(super) struct SideRow {
    lead: AnyElement,
    main: SharedString,
    sub: Option<SharedString>,
    tooltip: Option<SharedString>,
    copy: Option<String>,
    action: Option<SideAction>,
}

impl SideRow {
    /// 线性图标打头(muted)
    pub(super) fn icon(glyph: &'static str, main: impl Into<SharedString>) -> Self {
        Self::lead(icon(glyph).with_size(zpx(15.)).into_any_element(), main)
    }

    /// 品牌图一类自带颜色的打头
    pub(super) fn lead(lead: AnyElement, main: impl Into<SharedString>) -> Self {
        let main = main.into();
        Self {
            lead,
            copy: Some(main.to_string()),
            main,
            sub: None,
            tooltip: None,
            action: None,
        }
    }

    pub(super) fn sub(mut self, sub: impl Into<SharedString>) -> Self {
        let sub = sub.into();
        self.sub = (!sub.is_empty()).then_some(sub);
        self
    }

    pub(super) fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// 复制钮复制的东西(默认是主值;路径行给完整路径)
    pub(super) fn copy(mut self, value: impl Into<String>) -> Self {
        self.copy = Some(value.into());
        self
    }

    /// 这一行没有值得复制的东西(状态说明一类)
    pub(super) fn no_copy(mut self) -> Self {
        self.copy = None;
        self
    }

    pub(super) fn action(mut self, action: SideAction) -> Self {
        self.action = Some(action);
        self
    }
}

/// 一段:标题(可带 muted 计数)+ 若干行。没有行的段不画
pub(super) struct SideSection {
    pub(super) title: &'static str,
    pub(super) count: Option<usize>,
    pub(super) rows: Vec<SideRow>,
}

impl SideSection {
    pub(super) fn new(title: &'static str, rows: Vec<SideRow>) -> Self {
        Self {
            title,
            count: None,
            rows,
        }
    }
}

/// 时间行:开始时间,副值 "to 结束时间"(同一天只写钟点);悬停给精确到秒
pub(super) fn time_row(start: i64, end: i64) -> SideRow {
    let mut row = SideRow::icon("icons/clock.svg", crate::format::day_time(start));
    let mut exact = abs_date(start);
    if end > 0 && end != start {
        let same_day = crate::format::same_day(start, end);
        row = row.sub(crate::tf!(
            "to {}",
            if same_day {
                crate::format::clock_time(end)
            } else {
                crate::format::day_time(end)
            }
        ));
        exact = format!("{exact} – {}", abs_date(end));
    }
    row.tooltip(exact.clone()).copy(exact)
}

/// 只有一个时间点的行(记忆、技能的更新时间):"Updated …",悬停精确到秒
pub(super) fn updated_row(ts: i64) -> SideRow {
    SideRow::icon(
        "icons/clock.svg",
        crate::tf!("Updated {}", crate::format::day_time(ts)),
    )
    .tooltip(abs_date(ts))
    .copy(abs_date(ts))
}

/// 文件路径行:`~` 折叠,悬停看全路径,点了在文件管理器里选中
pub(super) fn file_row(path: &str) -> SideRow {
    SideRow::icon("icons/file-text.svg", tilde_path(path))
        .tooltip(path.to_string())
        .copy(path.to_string())
        .action(SideAction::Reveal {
            path: path.to_string(),
            select: true,
        })
}

impl Workbench {
    /// 阅读区够宽,右栏放进版面(否则浮在正文上)
    pub(super) fn side_docked(&self) -> bool {
        self.reader_area() >= DOCK_MIN_READER.get()
    }

    /// 右栏此刻露没露出来:放进版面时看记住的开关,浮层态看这一次的临时开关
    pub(super) fn side_visible(&self) -> bool {
        if self.side_docked() {
            self.side_open
        } else {
            self.side_overlay
        }
    }

    /// 右栏此刻露出的比例(0 收起 – 1 全开):收放动画进行中取动画的值
    pub(super) fn side_reveal(&self) -> f32 {
        match self.side_anim {
            Some(anim) => anim.sample().0,
            None if self.side_visible() => 1.,
            None => 0.,
        }
    }

    /// 开关变了之后,从变之前露出的比例动到新的状态
    fn animate_side_from(&mut self, from: f32) {
        let to = if self.side_visible() { 1. } else { 0. };
        if (to - from).abs() > 0.001 {
            self.side_anim = Some(super::shell::PanelAnim::new(from, to));
        }
    }

    /// 信息区开关与 ⌥⌘B:放进版面时翻记住的开关并存下;浮层态只翻这一次的
    pub(super) fn toggle_side(&mut self, cx: &mut Context<Self>) {
        let from = self.side_reveal();
        if self.side_docked() {
            self.side_open = !self.side_open;
            self.store
                .pref_set(SIDE_PREF, if self.side_open { "1" } else { "0" })
                .ok();
        } else if self
            .side_overlay_closed_at
            .is_some_and(|at| at.elapsed() < REOPEN_GUARD)
        {
            // 这一下的按下已经把浮层当"点外面"收起了,抬起时别又打开
        } else {
            self.side_overlay = !self.side_overlay;
        }
        self.side_overlay_closed_at = None;
        self.animate_side_from(from);
        cx.notify();
    }

    /// esc:浮层态的右栏开着就收起,返回是否收了
    pub(super) fn close_side_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.side_docked() || !self.side_overlay {
            return false;
        }
        let from = self.side_reveal();
        self.side_overlay = false;
        self.animate_side_from(from);
        cx.notify();
        true
    }

    /// 阅读面:头部 + 下面一行(正文 | 右栏)。`side` 为空时不画右栏
    pub(super) fn reader_frame(
        &self,
        header: impl IntoElement,
        body: AnyElement,
        side: Vec<SideSection>,
        cx: &Context<Self>,
    ) -> AnyElement {
        // 收起动画走完之前右栏还在。放进版面时外层宽度跟着露出的比例变、裁掉溢出,里面保持整宽
        // 贴左:收起是往右滑出,阅读区跟着变宽;浮层态直接从右边滑进滑出
        let reveal = self.side_reveal();
        let docked = self.side_docked();
        let panel = (reveal > 0.001 && side.iter().any(|s| !s.rows.is_empty())).then(|| {
            let panel = self.render_side(side, !docked, reveal, cx);
            if docked {
                let full = SIDE_WIDTH.get() + px(1.);
                div()
                    .w(full * reveal)
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(panel)
                    .into_any_element()
            } else {
                panel
            }
        });
        let theme = cx.theme();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .relative()
                    .child(v_flex().flex_1().min_w_0().h_full().child(body))
                    .children(panel),
            )
            .into_any_element()
    }

    fn render_side(
        &self,
        sections: Vec<SideSection>,
        overlay: bool,
        reveal: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let sections: Vec<SideSection> = sections
            .into_iter()
            .filter(|s| !s.rows.is_empty())
            .collect();
        let last = sections.len().saturating_sub(1);
        let mut body = v_flex().w_full().py(zpx(6.));
        for (s_ix, section) in sections.into_iter().enumerate() {
            let mut block = v_flex()
                .mx(SPACE_LG)
                .pt(zpx(10.))
                .pb(SPACE_MD)
                .when(s_ix < last, |b| b.border_b_1().border_color(theme.border))
                .child(
                    h_flex()
                        .pt(zpx(2.))
                        .pb(zpx(6.))
                        .gap(SPACE_XS)
                        .text_size(FONT_CAPTION)
                        .child(div().font_semibold().child(section.title))
                        .when_some(section.count, |row, n| {
                            row.child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(n.to_string()),
                            )
                        }),
                );
            for (r_ix, row) in section.rows.into_iter().enumerate() {
                block = block.child(self.side_row(s_ix * 1000 + r_ix, row, cx));
            }
            body = body.child(block);
        }
        let theme = cx.theme();
        div()
            .id("side-panel")
            .w(SIDE_WIDTH.get() + px(1.))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_y_scroll()
            .when(overlay, |panel| {
                panel
                    .absolute()
                    .top_0()
                    .right(-(SIDE_WIDTH.get() + px(1.)) * (1. - reveal))
                    .bottom_0()
                    .occlude()
                    .shadow(vec![BoxShadow {
                        color: hsla(0., 0., 0., 0.12),
                        offset: point(px(-10.), px(0.)),
                        blur_radius: px(28.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_mouse_down_out(cx.listener(|this, _, _window, cx| {
                        if this.side_overlay {
                            let from = this.side_reveal();
                            this.side_overlay = false;
                            this.side_overlay_closed_at = Some(Instant::now());
                            this.animate_side_from(from);
                            cx.notify();
                        }
                    }))
            })
            .child(body)
            .into_any_element()
    }

    fn side_row(&self, id: usize, row: SideRow, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let group: SharedString = format!("side-row-{id}").into();
        let clickable = row.action.is_some();
        let action = row.action.clone();
        let tooltip = row.tooltip.clone();
        let copy = row.copy.clone();
        let copy_tip: SharedString = t("Copy").into();
        h_flex()
            .id(("side-row", id))
            .group(group.clone())
            .h(ROW_HEIGHT)
            .mx(-SPACE_XS)
            .px(SPACE_XS)
            .gap(SPACE_SM)
            .items_center()
            .rounded(RADIUS_BUTTON)
            .text_size(ROW_TEXT)
            .when(clickable, |r| {
                r.cursor_pointer().hover(|s| s.bg(theme.list_hover))
            })
            .when_some(tooltip, |r, tip| {
                r.tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
            })
            .when_some(action, |r, action| {
                r.on_click(cx.listener(move |this, _, window, cx| match &action {
                    SideAction::Reveal { path, select } => {
                        if *select {
                            terminal::reveal_in_file_manager(path);
                        } else {
                            terminal::open_in_file_manager(path);
                        }
                    }
                    SideAction::Session(key) => {
                        let key = key.clone();
                        this.open_related_session(&key, window, cx);
                    }
                    SideAction::Retention => this.open_retention(window, cx),
                }))
            })
            .child(
                div()
                    .w(zpx(15.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted_foreground)
                    .child(row.lead),
            )
            // 主值不跟副值一起按比例缩:副值先让到没有,主值再截断(flex 的加权收缩在这里
            // 两边一起截,稿子要的是主值优先)
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(MAIN_MAX)
                    .truncate_cjk(&row.main, ROW_TEXT, MAIN_MAX)
                    .child(row.main),
            )
            .when_some(row.sub, |r, sub| {
                r.child(
                    div()
                        .min_w_0()
                        .truncate_cjk(&sub, FONT_CAPTION, SIDE_WIDTH)
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(sub),
                )
            })
            .when_some(copy, |r, value| {
                r.child(
                    div()
                        .id(("side-copy", id))
                        .ml_auto()
                        .size(zpx(20.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(RADIUS_BADGE)
                        .cursor_pointer()
                        .invisible()
                        .group_hover(group, |s| s.visible())
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.bg(theme.secondary_hover).text_color(theme.foreground))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(copy_tip.clone())
                                .build(window, cx)
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                        })
                        .child(icon("icons/copy.svg").with_size(zpx(12.))),
                )
            })
            .into_any_element()
    }
}
