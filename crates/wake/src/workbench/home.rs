//! 会话页没选会话时的阅读区(2026-12-19 / 12-20 用户定,稿子 app-ui/empty-state-alt.png 的 b):
//! 一行三个数(点了去 Insights)、一块项目(点一行把会话列表的项目筛选设成它)、底部居中的搜索
//! 提示。只是会话页的这一个空状态;记忆、技能等页的空状态不动
//!
//! 两套内容,判据只有一个——这周(与 Insights「Last 7 days」同一个滚动 7 天)有没有会话:
//! - 本周版:sessions this week / tokens this week(这 7 天里花掉的,按每次调用的时间;早先开、
//!   这周还在跑的会话这周花的也算)/ day streak,"Projects this week" 列这周有会话的项目(各行
//!   只数点进去看得见的:归档了的、转录没了的在 sessions this week 里,不在这几行里);
//! - 累计版:sessions / tokens / active days(= Insights 概览那三个数),"Recent projects" 列最近
//!   活动的项目、不限时间窗。
//!
//! 12 月与 1 月,这几个数上面还有一张年度总结的卡片(`year_review.rs`)。
//!
//! 一条会话都没有时退回最简的 "No session selected"。数据在后台取(`reload_home`,走
//! `Store::insights` 那条数据路,同一窗、同一张去重表);扫描终态与会话变更经 `reload_page` 只
//! 记"旧了",空白页看得见时(`sync_home`)才重取,跨过午夜也重取一次;render 里不查库

use super::*;

/// 内容块宽 440,在阅读区里水平、垂直居中
const HOME_W: Zpx = Zpx(440.);
/// 数字行与下面行内文字左缘对齐的缩进
const HOME_INSET: Zpx = Zpx(12.);
/// 项目最多几行
const PROJECT_ROWS: usize = 5;
/// 一行右端最多几个 agent 图标,多的写 "+N"
const PROJECT_AGENTS: usize = 4;
/// 底部搜索提示占的高(离底 18 + 一行约 22 + 4 的空)。内容块上下各让出这么多:居中的位置不变,
/// 只是块再高也碰不到提示——窗口矮时(150% 缩放、最小窗口,12 月与 1 月块上又多了年度卡片)
/// 项目少列几行,不被提示压住最后一行
const HINT_ZONE: Zpx = Zpx(44.);

/// 会话页空白处要的数(后台取好)
pub(super) struct HomeSummary {
    sessions_week: i64,
    tokens_week: i64,
    streak: i64,
    sessions_all: i64,
    tokens_all: i64,
    active_days: i64,
    /// 本周有会话:本周版的项目;没有:累计版的最近项目。都按最近活动倒序、最多 5 个
    projects: Vec<ProjectRow>,
}

/// 一个项目一行:名字、这段范围里的会话数、最近活动、有会话的 agent(条数多到少)
struct ProjectRow {
    path: String,
    name: String,
    sessions: i64,
    last_active: i64,
    agents: Vec<AgentId>,
}

impl HomeSummary {
    fn this_week(&self) -> bool {
        self.sessions_week > 0
    }
}

impl Workbench {
    /// 空白页看得见、且数据旧了(会话有变,或跨过了午夜)时后台重取一次。每帧 render 调,
    /// 没事时只比一下日期;同一帧里的几次 refresh 也就并成这一次
    pub(super) fn sync_home(&mut self, cx: &mut Context<Self>) {
        let visible = self.page == Page::Sessions && !self.cleanup.open && self.detail.is_none();
        if !visible {
            return;
        }
        let today = chrono::Local::now().date_naive();
        if self.home_stale || self.home_day != Some(today) {
            self.home_stale = false;
            self.home_day = Some(today);
            self.reload_home(today, cx);
        }
    }

    /// 后台重取空白处的数据。扫描进行中有旧数据就先按住(与 Insights 同一个规矩),终态补一次
    fn reload_home(&mut self, today: chrono::NaiveDate, cx: &mut Context<Self>) {
        if self.scan.scanning && self.home.is_some() {
            return;
        }
        let store = self.store.clone();
        let task = cx.background_spawn(async move {
            let insights = store.insights(today)?;
            let (week, _) = insights.last_week_pair();
            let source = if week.sessions > 0 {
                &insights.projects_week
            } else {
                &insights.projects_recent
            };
            let projects = source
                .iter()
                .take(PROJECT_ROWS)
                .map(|p| ProjectRow {
                    path: p.path.clone(),
                    name: p.name.clone(),
                    sessions: p.sessions,
                    last_active: p.last_active,
                    agents: p
                        .agents
                        .iter()
                        .filter_map(|(a, _)| AgentId::from_str(a))
                        .collect(),
                })
                .collect();
            anyhow::Ok(HomeSummary {
                sessions_week: week.sessions,
                tokens_week: week.tokens,
                streak: insights.current_streak,
                sessions_all: insights.sessions,
                tokens_all: insights.tokens,
                active_days: insights.active_days(),
                projects,
            })
        });
        self.home_task = Some(cx.spawn(async move |this, cx| {
            let summary = task.await;
            this.update(cx, |this, cx| {
                if let Ok(summary) = summary {
                    this.home = Some(Rc::new(summary));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// 没选会话时的阅读区
    pub(super) fn render_home(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let frame = v_flex()
            .id("home")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .justify_center()
            .px(SPACE_XXL)
            .py(HINT_ZONE)
            .bg(theme.background);
        let Some(home) = self.home.clone() else {
            // 还没取到:先只画底部提示,取到了再出内容(不闪旧空状态)
            return frame.child(self.home_search_hint(cx)).into_any_element();
        };
        if home.sessions_all == 0 {
            // 列表里一条会话都没有:最简的空状态,不要深色下那块圆角底卡。12 月与 1 月年度总结的
            // 卡片照样在上面:年度数据连归档的会话、从输入历史补回的提问一起算,只有这些的人也有
            let empty = empty_state(
                "icons/message-square.svg",
                zpx(58.),
                zpx(26.),
                t("No session selected"),
                crate::tf!(
                    "Pick one from the list, or press {} to search.",
                    search_key_hint()
                ),
                cx,
            );
            return frame
                .child(
                    v_flex()
                        .w_full()
                        .max_w(HOME_W)
                        .children(
                            self.year_review_card(cx)
                                .map(|card| card.mx(HOME_INSET).mb(zpx(26.))),
                        )
                        .child(empty),
                )
                .into_any_element();
        }
        // 合计为 0 = 这段范围里的会话都来自不记 token 的 agent,不是真的没花:写 "—",三个数
        // 的位置不变(用户 2026-12-20 定;Insights 概览是整格不画,那边不是固定三栏)
        let tokens = |n: i64| match n {
            0 => "—".to_string(),
            n => fmt_tokens(Some(n)),
        };
        let week = home.this_week();
        // 判据只有一个:这周有没有会话——整块要么本周版、要么累计版,不混着
        let stats: [(String, &'static str); 3] = if week {
            [
                (thousands(home.sessions_week), t("sessions this week")),
                (tokens(home.tokens_week), t("tokens this week")),
                (thousands(home.streak), t("day streak")),
            ]
        } else {
            [
                (thousands(home.sessions_all), t("sessions")),
                (tokens(home.tokens_all), t("tokens")),
                (thousands(home.active_days), t("active days")),
            ]
        };
        // 一个数 + 标签:与 Insights 概览同一个 `stat_cell`(20 semibold、11 muted)
        let stat =
            |(value, label): (String, &'static str)| stat_cell(value, label, zpx(20.), None, cx);
        // 整行可点,去 Insights;悬停只变手型
        let stats_row = h_flex()
            .id("home-stats")
            .flex_shrink_0()
            .pl(HOME_INSET)
            .gap(zpx(34.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.show_page(Page::Insights, window, cx)))
            .children(stats.into_iter().map(stat));
        // 12 月与 1 月:年度总结的卡片在这几个数上面(数据与缩略图都好了才有,见 year_review.rs)。
        // 块最高到让出提示之后的高(`HINT_ZONE`),放不下时只有项目那几行让
        let mut block = v_flex()
            .w_full()
            .max_w(HOME_W)
            .max_h(relative(1.))
            .children(
                self.year_review_card(cx)
                    .map(|card| card.flex_shrink_0().mx(HOME_INSET).mb(zpx(26.))),
            )
            .child(stats_row);
        if !home.projects.is_empty() {
            block = block
                .child(
                    div()
                        .flex_shrink_0()
                        .mt(zpx(26.))
                        .mb(zpx(6.))
                        .pl(HOME_INSET)
                        .text_size(FONT_CAPTION)
                        .font_medium()
                        .text_color(theme.muted_foreground)
                        .child(if week {
                            t("Projects this week")
                        } else {
                            t("Recent projects")
                        }),
                )
                // 竖排、可换列、超出的裁掉:高度不够时排不下的整行换到右边看不见的第二列,不会
                // 半行露在外面
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_wrap()
                        .flex_shrink(1.)
                        .min_h_0()
                        .overflow_hidden()
                        .children(
                            home.projects
                                .iter()
                                .enumerate()
                                .map(|(ix, row)| self.home_project_row(ix, row, cx)),
                        ),
                );
        }
        frame
            .child(block)
            .child(self.home_search_hint(cx))
            .into_any_element()
    }

    /// 一行项目:文件夹 15 + 名字(13 medium,占满剩下的宽,单行截断),右端依次是有会话的 agent
    /// 图标(14、间距 4,最多 4 个、多的 "+N")、会话数(列宽 74)、最近活动(列宽 62)。点一行 =
    /// 把会话列表的项目筛选设成它(agent 筛选不动),再点正被筛选的那行 = 取消
    fn home_project_row(&self, ix: usize, row: &ProjectRow, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let hover = crate::theme::reader_hover(theme);
        let dark = theme.mode.is_dark();
        let active = self.selected_project.as_deref() == Some(row.path.as_str());
        let path = row.path.clone();
        let name = super::filter_bar::project_label(&row.path, Some(&row.name));
        let more = row.agents.len().saturating_sub(PROJECT_AGENTS);
        h_flex()
            .id(("home-project", ix))
            .w_full()
            .items_center()
            .px(SPACE_MD)
            .py(SPACE_SM)
            .gap(zpx(10.))
            .rounded(SPACE_SM)
            .cursor_pointer()
            .when(active, |r| r.bg(hover))
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.set_session_project((!active).then(|| path.clone()), cx)
            }))
            .child(super::filter_bar::folder_icon(zpx(15.), cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(FONT_ROW_TITLE)
                            .font_medium()
                            .text_color(theme.foreground)
                            .truncated_text(name, FONT_ROW_TITLE, HOME_W),
                    )
                    .when(active, |r| {
                        r.child(
                            icon("icons/check-bold.svg")
                                .with_size(zpx(13.))
                                .text_color(theme.foreground),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap(zpx(4.))
                    .items_center()
                    .children(
                        row.agents
                            .iter()
                            .take(PROJECT_AGENTS)
                            .map(|&agent| brand_img(agent, zpx(14.), dark)),
                    )
                    .when(more > 0, |r| {
                        r.child(
                            div()
                                .text_size(FONT_LABEL)
                                .text_color(theme.muted_foreground)
                                .child(format!("+{more}")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(zpx(74.))
                    .text_right()
                    .text_size(FONT_LABEL)
                    .text_color(theme.muted_foreground)
                    .child(session_tally(row.sessions)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(zpx(62.))
                    .text_right()
                    .text_size(FONT_LABEL)
                    .text_color(theme.muted_foreground)
                    .child(smart_time(row.last_active)),
            )
            .into_any_element()
    }

    /// 阅读区底部居中、离底 18:"Search sessions" + 快捷键键帽(从绑定表派生),点了开 ⌘K 面板
    fn home_search_hint(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let cap_bg = crate::theme::reader_hover(theme);
        h_flex()
            .id("home-search-hint")
            .absolute()
            .bottom(zpx(18.))
            .left_0()
            .right_0()
            .justify_center()
            .child(
                h_flex()
                    .id("home-search-hint-inner")
                    .gap(SPACE_SM)
                    .items_center()
                    .cursor_pointer()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSearch), cx))
                    .child(t("Search sessions"))
                    .child(h_flex().gap(zpx(3.)).children(
                        key_caps(SEARCH_KEYSTROKE).into_iter().map(move |cap| {
                            div()
                                .px(zpx(6.))
                                .py(zpx(2.))
                                .rounded(RADIUS_KBD)
                                .bg(cap_bg)
                                .text_size(zpx(11.5))
                                .child(cap)
                        }),
                    )),
            )
            .into_any_element()
    }
}
