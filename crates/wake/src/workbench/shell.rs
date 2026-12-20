//! 主窗口外壳(2026-12-17 改版):左列顶上的横带(红绿灯、折叠钮、搜索框)、横带下的图标
//! 窄栏、列表上方的筛选条。原来的资料库侧栏(Wake 标题、All Sessions / Starred、Agents /
//! Projects 两组、底部纯图标工具条)整个由这三样替代:页面入口进窄栏,项目与 agent 进筛选。
//! 稿子:side-session-notes 的 app-ui/SPEC.md 与 app.css(CSS px 即 zpx)

use super::*;

/// 横带高度。红绿灯在其中垂直居中(`ui_zoom::MAIN_LIGHTS_TOP`)
pub(super) const BAND_HEIGHT: Zpx = Zpx(52.);
/// 窄栏宽:从红绿灯中轴推(`LEAD_AXIS` × 2 = 53.5),取整到 54——53.5 在 150% 档落半个设备像素,
/// 竖线发虚。图标钮在其中居中,左右各空 10,中心离红灯中轴 0.25,看不出(用户 2026-12-17:原来
/// 48 宽、钮压中轴,左边空 9.75、右边到竖线只剩 4.25)
pub(super) const RAIL_WIDTH: Zpx = Zpx(54.);
pub(super) const LIST_WIDTH: Zpx = Zpx(356.);
pub(super) const LIST_WIDTH_NARROW: Zpx = Zpx(312.);
/// 窗口(100% 档的像素)窄于它时列表收窄到 312
const NARROW_WINDOW: f32 = 1040.;
/// 窄栏图标钮的边长:18px 图标,34 的点击区
const RAIL_BTN: Zpx = Zpx(34.);
/// 窄栏折叠状态(Store 的 prefs KV,跨启动记住)
pub(super) const RAIL_PREF: &str = "rail_collapsed";

/// 窄栏与右栏收放的动画时长:200ms、先快后慢(ease-out cubic),接近 macOS 原生侧栏(用户
/// 2026-12-18 要"左右折叠做点动画")
const PANEL_ANIM: std::time::Duration = std::time::Duration::from_millis(200);

/// 一段收放动画:从 `from` 到 `to`,按开始时刻现算此刻的值。动的时候每帧要重画
/// (`Workbench::tick_panel_anims`),值由用到它的布局各自读,所以横带、列表、阅读区一起动
#[derive(Clone, Copy)]
pub(super) struct PanelAnim {
    start: std::time::Instant,
    from: f32,
    to: f32,
}

impl PanelAnim {
    pub(super) fn new(from: f32, to: f32) -> Self {
        Self {
            start: std::time::Instant::now(),
            from,
            to,
        }
    }

    /// 此刻的值,与是否已经走完
    pub(super) fn sample(&self) -> (f32, bool) {
        let t = (self.start.elapsed().as_secs_f32() / PANEL_ANIM.as_secs_f32()).min(1.);
        let eased = 1. - (1. - t).powi(3);
        (self.from + (self.to - self.from) * eased, t >= 1.)
    }
}

/// 窄栏的四个目的地(页),⌘1–⌘4 依次对应。收藏不在这里:它是会话页的筛选,在筛选条上
/// (用户 2026-12-17:"starred 不需要单独搞一个页面出来,在筛选那里加")
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RailItem(pub(super) Page);

impl RailItem {
    pub(super) const ALL: [RailItem; 4] = [
        RailItem(Page::Sessions),
        RailItem(Page::Memory),
        RailItem(Page::Skills),
        RailItem(Page::Insights),
    ];

    fn glyph(self) -> &'static str {
        match self.0 {
            Page::Sessions => "icons/messages-square.svg",
            Page::Memory => "icons/brain.svg",
            Page::Skills => "icons/puzzle.svg",
            Page::Insights => "icons/chart-column.svg",
        }
    }

    fn label(self) -> &'static str {
        match self.0 {
            Page::Sessions => t("Sessions"),
            Page::Memory => t("Memory"),
            Page::Skills => t("Skills"),
            Page::Insights => t("Insights"),
        }
    }

    /// main.rs 绑定的键位串,tooltip 里的快捷键从它派生
    pub(super) fn keystroke(self) -> &'static str {
        match self.0 {
            Page::Sessions => SHOW_SESSIONS_KEYSTROKE,
            Page::Memory => SHOW_MEMORY_KEYSTROKE,
            Page::Skills => SHOW_SKILLS_KEYSTROKE,
            Page::Insights => SHOW_INSIGHTS_KEYSTROKE,
        }
    }
}

/// macOS 26 红绿灯:三颗的中心距 23、圆点直径 14(实测),灯与灯之间空 9
const LIGHT_SPACING: f32 = 23.;
const LIGHT_DIAMETER: f32 = 14.;
/// gpui-component TitleBar 在 macOS 上写死的左内边距(给红绿灯让位)
const TITLE_BAR_LEFT_PADDING: f32 = 80.;
/// 折叠钮的边长(悬停时这一整块出底色)
const COLLAPSE_BTN: Zpx = Zpx(28.);

/// 折叠钮在 TitleBar 内边距之后还要再让多少:**按钮这一块**(悬停时看得见的方块)的左缘与绿灯
/// 右缘之间空出的,和灯与灯之间空出的一样(用户 2026-12-17 两次提:"折叠按钮距离左边太近了,
/// 应该跟红绿灯每个之间的间距一致"。第一版只把图标的中心排成等距,悬停方块仍几乎贴着绿灯)。
/// 红灯中心压 `LEAD_AXIS`(随缩放挪),灯的大小与间距不随缩放变
fn collapse_lead() -> Pixels {
    let green_center = f32::from(LEAD_AXIS.get()) + 2. * LIGHT_SPACING;
    let gap = LIGHT_SPACING - LIGHT_DIAMETER;
    let left = green_center + LIGHT_DIAMETER / 2. + gap;
    px((left - TITLE_BAR_LEFT_PADDING).max(0.))
}

/// 窄栏折叠的键位(⌘\,与 Xcode / Finder 的侧栏开关同一个位置)
pub(crate) const TOGGLE_RAIL_KEYSTROKE: &str = "secondary-\\";
/// 窄栏四个目的地、刷新、设置的键位:main.rs 按它们绑定,窄栏 tooltip 里的快捷键也从它们派生
pub(crate) const SHOW_SESSIONS_KEYSTROKE: &str = "secondary-1";
pub(crate) const SHOW_MEMORY_KEYSTROKE: &str = "secondary-2";
pub(crate) const SHOW_SKILLS_KEYSTROKE: &str = "secondary-3";
pub(crate) const SHOW_INSIGHTS_KEYSTROKE: &str = "secondary-4";
pub(crate) const REFRESH_KEYSTROKE: &str = "secondary-r";
pub(crate) const SETTINGS_KEYSTROKE: &str = "secondary-,";

/// 窄栏底部状态图标的三种样子(原先侧栏底部的状态行):刷新中转圈、出错、实时更新关了
enum RailStatus {
    Busy(String),
    Failed(String),
    Offline,
}

impl Workbench {
    /// 阅读区此刻多宽:窗口减去左列(窄栏 + 列表)和它右边那条 1px 竖线。阅读头的标题截断、
    /// 右栏放不放进版面(`side_docked`)都按它算
    pub(super) fn reader_area(&self) -> Pixels {
        let (rail, list) = self.columns();
        self.viewport_width - rail - list - px(1.)
    }

    /// 阅读头(右半边整宽,不含竖线)的宽度,按未缩放的设计尺寸。阅读头标题截断按它算
    /// 要预留多少(`detail_header_frame`)
    pub(super) fn header_width(&self) -> Zpx {
        let px = f32::from(self.reader_area());
        Zpx((px / crate::ui_zoom::factor()).max(0.))
    }

    /// 窄栏此刻的宽(设计尺寸):收放动画进行中取动画的值
    pub(super) fn rail_width_now(&self) -> f32 {
        match self.rail_anim {
            Some(anim) => anim.sample().0,
            None if self.rail_collapsed => 0.,
            None => RAIL_WIDTH.0,
        }
    }

    /// 每帧开头:动画走完的清掉,还在走的要下一帧
    pub(super) fn tick_panel_anims(&mut self, window: &mut Window) {
        for anim in [&mut self.rail_anim, &mut self.side_anim] {
            if let Some(a) = anim {
                if a.sample().1 {
                    *anim = None;
                } else {
                    window.request_animation_frame();
                }
            }
        }
    }

    /// 窄栏与列表的实际宽度:窗口窄于 1040 时列表 312,否则 356;折叠后窄栏为 0。随界面
    /// 缩放放大,窗口不够宽时让位给阅读区(`ui::rails_factor`,与改版前同一个规矩)
    pub(super) fn columns(&self) -> (Pixels, Pixels) {
        let zoom = crate::ui_zoom::factor();
        let narrow = f32::from(self.viewport_width) < NARROW_WINDOW * zoom;
        let list = if narrow {
            LIST_WIDTH_NARROW.0
        } else {
            LIST_WIDTH.0
        };
        let rail = self.rail_width_now();
        let scale = rails_factor(
            rail + list,
            self.viewport_width,
            crate::main_window::MAIN_MIN_SIZE.width,
        );
        // 窄栏里是定尺寸的图标钮,跟满缩放档、不让位(150% 档最小窗口里按比例收窄会让钮
        // 压到列表上);让位全由列表承担,最窄退回 100% 设计宽
        let rail_w = rail * zoom;
        let list_w = ((rail + list) * scale - rail_w).max(list);
        (px(rail_w), px(list_w))
    }

    /// 整个窗口:左列(横带 + 窄栏 + 列表)| 一条竖线 | 阅读区。统计页与清理模式是整页:
    /// 横带与窄栏照旧,右边整片给页面内容
    pub(super) fn render_shell(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.tick_panel_anims(window);
        let (rail_w, list_w) = self.columns();
        let left_w = rail_w + list_w;
        // 右栏放进版面时浮层态作废:窗口再变窄时不该自己浮出来
        if self.side_docked() {
            self.side_overlay = false;
        }
        // 整页:Insights、清理记录。清理列表 2026-12-19 起进中间那一栏、预览在阅读区(方案 B)
        let cleanup_history = self.cleanup.open && self.cleanup.showing_history();
        let full_page = cleanup_history || (!self.cleanup.open && self.page == Page::Insights);
        let content: AnyElement = if cleanup_history {
            self.render_cleanup_history_page(window, cx)
        } else if self.cleanup.open {
            self.render_cleanup(window, cx)
        } else {
            match self.page {
                Page::Insights => self.render_insights(cx),
                Page::Sessions => self.render_session_list(cx).into_any_element(),
                Page::Memory => self.render_memory_column(cx),
                Page::Skills => self.render_skills_column(cx),
            }
        };
        let reader: Option<AnyElement> = (!full_page).then(|| {
            if self.cleanup.open {
                return self.render_cleanup_reader(window, cx);
            }
            match self.page {
                Page::Memory => self.render_memory_pane(cx),
                Page::Skills => self.render_skills_pane(cx),
                _ => self.render_detail(window, cx),
            }
        });
        let band = self.render_band(left_w, window, cx);
        // 收起动画走完之前窄栏还在(宽度在变),面板左边线与圆角跟着它
        let rail_open = rail_w > px(0.5);
        let rail = rail_open.then(|| self.render_rail(cx));
        let theme = cx.theme();
        h_flex()
            .size_full()
            .child(
                // 左列的底是窄栏这一档(横带同色);列表是压在上面的一块面板,圆角外露出的是这个灰
                v_flex()
                    .h_full()
                    .bg(theme.sidebar)
                    .map(|this| {
                        if full_page {
                            this.flex_1().min_w_0()
                        } else {
                            this.w(left_w + px(1.))
                                .flex_shrink_0()
                                .border_r_1()
                                .border_color(theme.border)
                        }
                    })
                    .child(band)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .children(rail)
                            // 右边的列表(整页时是页面)是一块面板:上边一条线,落在横带下沿,与阅读区
                            // 头部的底线同一行;窄栏展开时再加左边一条线、在左上角圆角处连起来
                            // (用户 2026-12-17 要窄栏有边线、这条线有圆角、右边顶线与中间对齐;稿子里
                            // 窄栏与列表同底无线)。线不往上穿过横带——那会从红绿灯中间划过去
                            .child(
                                // 面板这一档:会话、记忆、技能的列表是面板灰;整页(统计、清理)
                                // 是内容,与阅读区一样白
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .bg(if full_page {
                                        theme.background
                                    } else {
                                        theme.colors.list
                                    })
                                    .border_t_1()
                                    .border_color(theme.border)
                                    // 左下角同左上角一样圆、底边一条线(用户 2026-12-17);面板
                                    // 仍贴到窗口底,不抬起留缝。overflow_hidden 把滚到底的选中行、
                                    // 悬停底色裁在圆角里
                                    .when(rail_open, |panel| {
                                        panel
                                            .border_l_1()
                                            .border_b_1()
                                            .rounded_tl(theme.radius_lg)
                                            .rounded_bl(theme.radius_lg)
                                            .overflow_hidden()
                                    })
                                    .child(content),
                            ),
                    ),
            )
            .children(reader)
            .into_any_element()
    }

    pub(super) fn toggle_rail(&mut self, cx: &mut Context<Self>) {
        // 从此刻的宽开始动(动到一半又按一下就原路折回)
        let from = self.rail_width_now();
        self.rail_collapsed = !self.rail_collapsed;
        let to = if self.rail_collapsed {
            0.
        } else {
            RAIL_WIDTH.0
        };
        self.rail_anim = Some(PanelAnim::new(from, to));
        self.store
            .pref_set(RAIL_PREF, if self.rail_collapsed { "1" } else { "0" })
            .ok();
        cx.notify();
    }

    /// 窄栏或 ⌘1–⌘4 的落点
    pub(super) fn show_rail_item(
        &mut self,
        item: RailItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_page(item.0, window, cx);
    }

    /// 窄栏底部的刷新:刷的是当前页(会话 / 统计刷会话,记忆刷记忆来源,技能重扫,清理模式重新
    /// 载入候选);⌘R 同一个入口
    pub(super) fn refresh_current_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // ⌘R 绕过了按钮的"点不动":同一个判据挡住,别把没跑完的那一轮换掉
        if self.refresh_busy() {
            return;
        }
        if self.cleanup.open {
            self.reload_cleanup(window, cx);
            return;
        }
        match self.page {
            Page::Memory => self.refresh_memories(window, cx),
            Page::Skills => self.refresh_skills(window, cx),
            Page::Sessions | Page::Insights => self.refresh_sessions(window, cx),
        }
    }

    /// 刷新钮此刻算不算"进行中"(转圈、点不动、⌘R 不响):清理模式看清理自己的载入 / 删除;
    /// 其余是后台刷新(会话扫描、记忆同步、远程同步),技能页再加上自己那一轮重扫——技能扫描
    /// 不进 `rail_status`,原来在技能页点刷新不转圈、连点会把没跑完的那轮换掉(Codex review
    /// 2026-12-20)
    fn refresh_busy(&self) -> bool {
        if self.cleanup.open {
            return self.cleanup_refresh_busy();
        }
        matches!(self.rail_status(), Some(RailStatus::Busy(_)))
            || (self.page == Page::Skills && self.skills.scanning)
    }

    /// 刷新钮:进行中转圈(悬停看进度)且点不动;上次刷新失败时图标红、悬停看原因
    fn rail_refresh_btn(
        &self,
        busy_note: Option<String>,
        failed_note: Option<String>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let busy = self.refresh_busy();
        let tip: SharedString = if busy {
            busy_note
                .unwrap_or_else(|| t("Refreshing…").to_string())
                .into()
        } else if let Some(note) = &failed_note {
            note.clone().into()
        } else {
            format!("{}  {}", t("Refresh"), key_hint(REFRESH_KEYSTROKE)).into()
        };
        let hover = crate::theme::accents(theme.mode.is_dark()).rail_hover;
        let fg = theme.foreground;
        div()
            .id("rail-refresh")
            .size(RAIL_BTN)
            .flex_shrink_0()
            .rounded(theme.radius)
            .flex()
            .items_center()
            .justify_center()
            .text_color(if failed_note.is_some() && !busy {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .when(!busy, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover).text_color(fg))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.refresh_current_page(window, cx)),
                    )
            })
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .child(if busy {
                Spinner::new()
                    .with_size(zpx(16.))
                    .color(theme.muted_foreground)
                    .into_any_element()
            } else {
                icon("icons/refresh-cw.svg")
                    .with_size(zpx(18.))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn rail_current(&self) -> Option<RailItem> {
        (!self.cleanup.open).then_some(RailItem(self.page))
    }

    fn rail_status(&self) -> Option<RailStatus> {
        if self.scan.scanning {
            return Some(RailStatus::Busy(match self.scan.total {
                0 => t("Refreshing…").to_string(),
                total => crate::tf!("Refreshing {}/{}", self.scan.done, total),
            }));
        }
        if self.memory.syncing {
            return Some(RailStatus::Busy(t("Refreshing memory…").to_string()));
        }
        match self.syncing_hosts.as_slice() {
            [] => {}
            [only] => return Some(RailStatus::Busy(crate::tf!("Syncing {}…", only))),
            hosts => {
                return Some(RailStatus::Busy(crate::tf!(
                    "Syncing {} remote hosts…",
                    hosts.len()
                )))
            }
        }
        if let Some(e) = &self.scan.error {
            return Some(RailStatus::Failed(crate::tf!("Refresh failed: {}", e)));
        }
        self.watcher.is_none().then_some(RailStatus::Offline)
    }

    /// 横带下的图标窄栏:会话、记忆、技能、统计、收藏,底部是状态与设置
    pub(super) fn render_rail(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let current = self.rail_current();
        // 后台在刷新 / 刷新失败并进下面的刷新钮(转圈 / 红色);这里只剩"实时更新关了"的黄点
        let rail_status = self.rail_status();
        let busy_note = match &rail_status {
            Some(RailStatus::Busy(note)) => Some(note.clone()),
            _ => None,
        };
        let failed_note = match &rail_status {
            Some(RailStatus::Failed(note)) => Some(note.clone()),
            _ => None,
        };
        let status = matches!(rail_status, Some(RailStatus::Offline)).then(|| {
            let lead = div()
                .size(zpx(7.))
                .rounded_full()
                .bg(theme.warning)
                .into_any_element();
            let tip: SharedString = t("Live updates off").into();
            div()
                .id("rail-status")
                .size(RAIL_BTN)
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(lead)
        });
        // 钮在窄栏里居中;最上面一颗到面板上沿、最下面一颗到窗口底都留 10。收放动画时外面这层
        // 宽度在变、裁掉溢出,里面一层保持整宽并贴右:收起是整条往左滑出,同时淡出
        let full = RAIL_WIDTH.get();
        let now = self.columns().0;
        let shown = (f32::from(now) / f32::from(full)).clamp(0., 1.);
        let inner = v_flex()
            .w(full)
            .h_full()
            .flex_shrink_0()
            .items_center()
            .pt(zpx(10.))
            .pb(zpx(10.))
            .gap(SPACE_XS)
            .children(RailItem::ALL.map(|item| {
                let tooltip: SharedString =
                    format!("{}  {}", item.label(), key_hint(item.keystroke())).into();
                rail_btn(
                    SharedString::from(format!("rail-{}", item.label())),
                    item.glyph(),
                    tooltip,
                    current == Some(item),
                    cx.listener(move |this, _, window, cx| this.show_rail_item(item, window, cx)),
                    cx,
                )
            }))
            .child(div().flex_1())
            .children(status)
            // 底部一组:Clean up、刷新、设置(用户 2026-12-18:清理原先藏在排序菜单里,刷新放设置上面)
            .child(rail_btn(
                "rail-cleanup",
                "icons/brush-cleaning.svg",
                t("Clean Up Sessions").into(),
                self.cleanup.open,
                cx.listener(|this, _, window, cx| this.toggle_cleanup(window, cx)),
                cx,
            ))
            .child(self.rail_refresh_btn(busy_note, failed_note, cx))
            .child(rail_btn(
                "rail-settings",
                "icons/settings.svg",
                format!("{}  {}", t("Settings"), key_hint(SETTINGS_KEYSTROKE)).into(),
                false,
                cx.listener(|this, _, _window, cx| this.open_settings(cx)),
                cx,
            ));
        div()
            .w(now)
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .justify_end()
            .opacity(shown)
            .child(inner)
            .into_any_element()
    }

    /// 左列顶上的横带:红绿灯(macOS)、折叠钮、搜索框。宽度与下面的窄栏 + 列表相同,折叠
    /// 与否横带里的东西都不动(搜索框吃掉余宽)
    pub(super) fn render_band(
        &self,
        width: Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let show_titlebar = cfg!(target_os = "macos")
            || matches!(window.window_decorations(), Decorations::Client { .. });
        let rail_hover = crate::theme::accents(theme.mode.is_dark()).rail_hover;
        let collapse = div()
            .id("toggle-rail")
            .size(COLLAPSE_BTN)
            .flex_shrink_0()
            .rounded(RADIUS_BUTTON)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(theme.muted_foreground)
            .hover(move |s| s.bg(rail_hover).text_color(theme.foreground))
            .tooltip({
                let tip: SharedString = format!(
                    "{}  {}",
                    if self.rail_collapsed {
                        t("Show Sidebar")
                    } else {
                        t("Hide Sidebar")
                    },
                    key_hint(TOGGLE_RAIL_KEYSTROKE)
                )
                .into();
                move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                }
            })
            // 这颗钮在 TitleBar 里:TitleBar 的"双击缩放窗口"是挂在 click 上、点击数为 2 时触发,
            // 按下又会记"要拖窗"。不截住的话连点两下折叠钮,第二下也传到 TitleBar,窗口就放大 /
            // 还原了(用户 2026-12-18 报);按下后稍一移动还会拖走窗口
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _window, cx| {
                cx.stop_propagation();
                this.toggle_rail(cx);
            }))
            .child(icon("icons/panel-left.svg").with_size(zpx(16.)));
        // 红绿灯那一段交给 TitleBar(拖窗、双击缩放、Linux 客户端装饰的窗口按钮);搜索框
        // 不放进去——TitleBar 按下就记"要拖窗",在框里拖选文字会把窗口拖走
        let lead: AnyElement = if show_titlebar {
            TitleBar::new()
                .h(BAND_HEIGHT)
                .bg(theme.sidebar)
                .border_color(theme.sidebar)
                .pr(SPACE_SM)
                .on_close_window(|_, window, cx| {
                    crate::main_window::close(window, cx);
                })
                .child(
                    h_flex()
                        .h_full()
                        .items_center()
                        .pl(collapse_lead())
                        .child(collapse),
                )
                .into_any_element()
        } else {
            h_flex()
                .h_full()
                .pl(SPACE_MD)
                .pr(SPACE_SM)
                .items_center()
                .child(collapse)
                .into_any_element()
        };
        h_flex()
            .w(width)
            .h(BAND_HEIGHT)
            .flex_shrink_0()
            .items_center()
            .pr(SPACE_MD)
            .bg(theme.sidebar)
            .child(lead)
            .child(self.render_search_field(window, cx))
            .into_any_element()
    }

    /// 横带里的搜索入口:外形是搜索框(32 高、圆角 8、白底细边),点它与 ⌘K 打开同一个搜索
    /// 弹窗(`toggle_search`,停在当前页那一栏)。用户 2026-12-17 看过"搜索进列表"的实机版后
    /// 定回弹窗,所以这里只是入口,不放 Input;文案按页点名(Search sessions / memory / skills)
    fn render_search_field(&self, _window: &Window, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let accents = crate::theme::accents(theme.mode.is_dark());
        let label = SearchTab::for_page(self.page).prompt();
        h_flex()
            .id("band-search")
            .flex_1()
            .min_w_0()
            .h(zpx(32.))
            .px(zpx(10.))
            .gap(SPACE_SM)
            .rounded(theme.radius)
            .bg(accents.field)
            .border_1()
            .border_color(accents.field_border)
            .cursor_pointer()
            .text_size(FONT_CAPTION)
            .text_color(theme.muted_foreground)
            .hover(|s| s.border_color(theme.ring.opacity(0.5)))
            .on_click(
                cx.listener(|this, _, window, cx| this.toggle_search(&ToggleSearch, window, cx)),
            )
            .child(icon("icons/search.svg").with_size(zpx(14.)).flex_shrink_0())
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(FONT_LABEL)
                    .child(search_key_hint()),
            )
            .into_any_element()
    }

    pub(super) fn set_session_project(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        self.leave_cleanup(cx);
        self.selected_project = project;
        self.page = Page::Sessions;
        self.refresh(cx);
        self.session_list_to_top_if_idle(cx);
    }

    pub(super) fn set_session_agent(&mut self, agent: Option<AgentId>, cx: &mut Context<Self>) {
        self.leave_cleanup(cx);
        self.selected_agent = agent;
        self.page = Page::Sessions;
        self.refresh(cx);
        self.session_list_to_top_if_idle(cx);
    }

    /// 筛选换了、又没有打开着的会话(阅读区是空白页):列表回到顶部,从最新的看起。
    /// refresh 换 delegate 不动滚动句柄,不回顶会停在旧偏移、跳过最新的几条(Codex review
    /// 2026-12-20)。打开着会话时不动,refresh 会把选中的那条留在原处
    fn session_list_to_top_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.detail.is_some() {
            return;
        }
        self.list_state.update(cx, |state, cx| {
            state
                .scroll_handle()
                .set_offset(point(Pixels::ZERO, Pixels::ZERO));
            cx.notify();
        });
    }

    /// 会话页右端的菜单:只管排序(Refresh 与 Clean Up 曾并在这里,藏得太深、用户以为清理没了,
    /// 2026-12-18 挪到窄栏底部)。钮的样子与筛选栏另两颗一致:26×26、无边框、次要文字色图标,
    /// 悬停列表悬停色
    pub(super) fn session_list_menu(&self, cx: &Context<Self>) -> AnyElement {
        let sort_key = self.sort_key;
        let sort_ascending = self.sort_ascending;
        let sort_entity = cx.entity();
        let sort_label = match sort_key {
            SortKey::Updated => t("Date updated"),
            SortKey::Created => t("Date created"),
            SortKey::Messages => t("Message count"),
        };
        super::filter_bar::sort_button("sort-sessions", sort_label, sort_ascending, cx)
            .dropdown_menu(move |menu, _, _| {
                let mk_key = |label: &'static str, key: SortKey| {
                    let entity = sort_entity.clone();
                    PopupMenuItem::new(label).checked(sort_key == key).on_click(
                        move |_, window, cx| {
                            entity.update(cx, |this, cx| {
                                let selected =
                                    this.detail.as_ref().map(|detail| detail.meta.key.clone());
                                this.sort_key = key;
                                this.refresh(cx);
                                if let Some(selected) = selected {
                                    this.select_list_key(&selected, true, window, cx);
                                }
                            });
                        },
                    )
                };
                let mk_dir = |label: &'static str, ascending: bool| {
                    let entity = sort_entity.clone();
                    PopupMenuItem::new(label)
                        .checked(sort_ascending == ascending)
                        .on_click(move |_, window, cx| {
                            entity.update(cx, |this, cx| {
                                let selected =
                                    this.detail.as_ref().map(|detail| detail.meta.key.clone());
                                this.sort_ascending = ascending;
                                this.refresh(cx);
                                if let Some(selected) = selected {
                                    this.select_list_key(&selected, true, window, cx);
                                }
                            });
                        })
                };
                menu.min_w(zpx(200.))
                    .item(mk_key(t("Date updated"), SortKey::Updated))
                    .item(mk_key(t("Date created"), SortKey::Created))
                    .item(mk_key(t("Message count"), SortKey::Messages))
                    .separator()
                    .item(mk_dir(t("Descending"), false))
                    .item(mk_dir(t("Ascending"), true))
            })
            .anchor(Anchor::TopRight)
            .into_any_element()
    }
}

/// 路径的最后一段(筛选里的项目已不在列表时兜底)
pub(super) fn project_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// 窄栏的一颗图标钮:在窄栏里居中(窄栏宽从红绿灯中轴推,所以也压着中轴),选中是中性灰底
fn rail_btn(
    id: impl Into<ElementId>,
    glyph: &'static str,
    tooltip: SharedString,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &Context<Workbench>,
) -> Stateful<Div> {
    let theme = cx.theme();
    div()
        .id(id.into())
        .size(RAIL_BTN)
        .flex_shrink_0()
        .rounded(theme.radius)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(active, |el| {
            el.bg(theme.sidebar_accent).text_color(theme.foreground)
        })
        .when(!active, |el| {
            let hover = crate::theme::accents(theme.mode.is_dark()).rail_hover;
            el.text_color(theme.muted_foreground)
                .hover(move |s| s.bg(hover).text_color(theme.foreground))
        })
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .on_click(on_click)
        .child(icon(glyph).with_size(zpx(18.)))
}
