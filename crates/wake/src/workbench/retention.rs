//! Claude Code 清理期限的提醒(issue #80,2026-12-23 用户定:会话列表顶部一条 + 说明弹窗 + 详情
//! 右边栏一行,列表行不标)。Claude Code 默认把 30 天没动过的会话转录悄悄删掉,Wake 跟着磁盘
//! 删行;这里在删除**之前**说一声。哪些会话快到期由 wake-core `retention` 算(只读设置与转录),
//! 这里三处:
//! - 会话列表顶部的一条(筛选栏下面):7 天内有会话到期才出现,右端的叉关掉整个提醒(这一条与
//!   详情那一行一起),期限变了才重新出现(点掉时的期限记在 Store 的 prefs;关着的时候连转录都
//!   不去读);
//! - 说明弹窗(点那一条、点详情那一行):一段说明、一行可复制的设置、到期的会话(点一行打开它)、
//!   文档链接。Wake 不替用户改设置;
//! - 详情右边栏 Details 里一行 "May be deleted · in 2 days"。
//!
//! 到期日是"最早什么时候可能被删"(清理跟着 Claude Code 进程在后台跑),所以文案一律 "may be"

use super::*;
use std::time::{Duration, Instant};
use wake_core::cleanup::DAY;
use wake_core::db::now_ms;
use wake_core::retention::{self, DesktopMemo, Policy, Report};

/// 点掉提醒时的期限(Store 的 prefs KV,`period_to_pref` 的写法):期限变了,提醒重新出现
const DISMISSED_KEY: &str = "retention.dismissed";
/// 索引变了之后离上次开算至少隔这么久才重算(不跟着监听到的每一次写入算)
const RECOMPUTE_GAP: Duration = Duration::from_secs(60);
/// 索引没变也隔这么久重算一次:设置文件不在监听里,用户改了期限要跟上;"7 天内"的窗口也跟着
/// 时间往前走
const REFRESH_EVERY: Duration = Duration::from_secs(600);
/// 弹窗宽(设计稿像素)
const DIALOG_W: f32 = 460.;
/// 到期列表一行的高;最多露 6 行,多的在里面滚。窗口矮(最小窗口配 150% 缩放)时少露几行、
/// 最少 2 行,弹窗底部的链接才不会被顶出窗口
const DUE_ROW_H: Zpx = Zpx(34.);
const DUE_ROWS: usize = 6;
const DUE_ROWS_MIN: usize = 2;
/// 列表以外弹窗占的高(标题、说明、设置那一行、小标题、链接与上下边距,设计像素)加上弹窗下面
/// 留的一点空:用来算窗口不够高时列表露几行
const DIALOG_CHROME: f32 = 280.;
const DOCS_URL: &str = "https://code.claude.com/docs/en/claude-directory#cleaned-up-automatically";
/// 弹窗里给用户复制的那一行(十年;Claude Code 没有"永不清理"的值)
const SETTING_LINE: &str = "\"cleanupPeriodDays\": 3650";

/// 后台算好的到期情况
#[derive(Default)]
pub(super) struct RetentionState {
    /// None = 还没算好,或期限读不出(那种情况 Claude Code 自己也不清)
    report: Option<Rc<Report>>,
    /// 点掉提醒时的期限
    dismissed: Option<Period>,
    /// 索引在上次开算之后变过
    stale: bool,
    started: Option<Instant>,
    task: Option<Task<()>>,
    /// 各份转录算不算桌面端会话,跨几次重算留着(文件没变不重读)
    memo: Arc<DesktopMemo>,
}

/// 提醒认的"期限":普通会话的天数与桌面端会话的天数(不限期 = None)。两个里有一个变了,点掉过
/// 的提醒就重新出现——只记普通的那个,后来给桌面端会话设了期限也不会再提醒
type Period = (i64, Option<i64>);

fn period_of(policy: &Policy) -> Period {
    (policy.days, policy.desktop_days)
}

/// 存进 prefs 的写法:`30/0`(0 = 桌面端不限期)
fn period_to_pref((days, desktop): Period) -> String {
    format!("{days}/{}", desktop.unwrap_or(0))
}

fn period_from_pref(pref: &str) -> Option<Period> {
    let (days, desktop) = pref.split_once('/')?;
    let desktop: i64 = desktop.parse().ok()?;
    Some((days.parse().ok()?, (desktop > 0).then_some(desktop)))
}

/// 离到期还有多久的说法(小写,接在句子后面用;单独成句时由调用方大写首字母)与是否已经到期。
/// 不足一天算一天
fn due_in(due_at: i64, now: i64) -> (String, bool) {
    if due_at <= now {
        return (t("any time now").to_string(), true);
    }
    let days = (due_at - now + DAY - 1) / DAY;
    (crate::tp!("in {} day", "in {} days", days), false)
}

/// 列表顶部那一条的第二行与详情那一行的提示共用的一句
fn removes_after(days: i64) -> String {
    crate::tp!(
        "Claude Code removes sessions after {} day",
        "Claude Code removes sessions after {} days",
        days
    )
}

impl Workbench {
    /// 每帧 render 调:第一次、索引变了(与上次开算隔够 `RECOMPUTE_GAP`)、或隔了 `REFRESH_EVERY`,
    /// 就在后台重算一次。扫描进行中不算(终态后再来);没事时只比一下时刻
    pub(super) fn sync_retention(&mut self, cx: &mut Context<Self>) {
        let scanning = self.scan.scanning;
        let state = &mut self.retention;
        let wanted = state.started.is_none_or(|at| {
            let age = at.elapsed();
            age >= REFRESH_EVERY || (state.stale && age >= RECOMPUTE_GAP)
        });
        if !wanted || scanning || state.task.is_some() {
            return;
        }
        state.stale = false;
        state.started = Some(Instant::now());
        let (store, memo) = (self.store.clone(), state.memo.clone());
        let job = cx.background_spawn(async move {
            let dismissed = store
                .pref_get(DISMISSED_KEY)
                .and_then(|pref| period_from_pref(&pref));
            let report = match retention::policy() {
                None => Ok(None),
                // 这个期限下的提醒点掉了:不查库、不读转录,反正不显示
                Some(policy) if dismissed == Some(period_of(&policy)) => Ok(Some(Report {
                    policy,
                    due: Vec::new(),
                })),
                Some(policy) => retention::report(&store, &policy, &memo, now_ms()).map(Some),
            };
            (dismissed, report)
        });
        state.task = Some(cx.spawn(async move |this, cx| {
            let (dismissed, report) = job.await;
            this.update(cx, |this, cx| {
                let state = &mut this.retention;
                state.task = None;
                match report {
                    Ok(report) => {
                        // 算的途中用户点了叉:内存里那个更新,不拿读到的旧值盖它
                        let dismissed = state.dismissed.or(dismissed);
                        if state.report.as_deref() != report.as_ref()
                            || state.dismissed != dismissed
                        {
                            state.report = report.map(Rc::new);
                            state.dismissed = dismissed;
                            cx.notify();
                        }
                    }
                    Err(e) => eprintln!("wake: couldn't check Claude Code's cleanup period: {e:#}"),
                }
            })
            .ok();
        }));
    }

    /// 索引变了(扫描终态、会话变更):到期情况旧了
    pub(super) fn retention_stale(&mut self) {
        self.retention.stale = true;
    }

    /// Wake 自己删掉 / 隐藏了这些会话:当场从到期名单里拿掉(不等下一次重算——监听器那头删行
    /// 在先时不会再报变更,名单里就一直挂着点不开的会话),并记一笔"旧了"
    pub(super) fn retention_forget(&mut self, gone: &HashSet<String>) {
        let state = &mut self.retention;
        state.stale = true;
        if let Some(report) = &mut state.report {
            if report.due.iter().any(|due| gone.contains(&due.key)) {
                Rc::make_mut(report)
                    .due
                    .retain(|due| !gone.contains(&due.key));
            }
        }
    }

    /// 要提醒的那份:有会话 7 天内到期,且用户没在这个期限下点掉过
    fn retention_alert(&self) -> Option<&Rc<Report>> {
        let state = &self.retention;
        state.report.as_ref().filter(|report| {
            !report.due.is_empty() && state.dismissed != Some(period_of(&report.policy))
        })
    }

    /// 会话列表顶部的一条(筛选栏下面、第一条会话上面):琥珀淡底的圆角条,14px 警示三角(用户
    /// 2026-12-23:不用时钟)、两行字(字号字重同会话行:13 medium / 11 muted)、右端的叉。整条点了
    /// 开说明弹窗
    pub(super) fn retention_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let report = self.retention_alert()?;
        let theme = cx.theme();
        let period = period_of(&report.policy);
        let tint = theme.warning.opacity(0.12);
        let tint_hover = theme.warning.opacity(0.18);
        let dismiss = div()
            .id("retention-dismiss")
            .flex_shrink_0()
            .size(zpx(20.))
            .rounded(RADIUS_KBD)
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .hover(|s| s.bg(theme.secondary_hover).text_color(theme.foreground))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new(t("Hide")).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, _window, cx| {
                cx.stop_propagation();
                this.dismiss_retention(period, cx);
            }))
            .child(icon("icons/close.svg").with_size(zpx(12.)));
        let lines = v_flex()
            .flex_1()
            .min_w_0()
            .gap(zpx(2.))
            .child(
                div()
                    .text_size(FONT_ROW_TITLE)
                    .font_medium()
                    .text_color(theme.foreground)
                    .truncated_text(
                        crate::tp!(
                            "{} session may be deleted this week",
                            "{} sessions may be deleted this week",
                            report.due.len()
                        ),
                        FONT_ROW_TITLE,
                        shell::LIST_WIDTH,
                    ),
            )
            .child(
                div()
                    .text_size(FONT_LABEL)
                    .text_color(theme.muted_foreground)
                    .truncated_text(
                        removes_after(report.policy.days),
                        FONT_LABEL,
                        shell::LIST_WIDTH,
                    ),
            );
        let banner = h_flex()
            .id("retention-banner")
            .pl(zpx(10.5))
            .pr(zpx(6.))
            .py(SPACE_SM)
            .gap(SPACE_SM)
            .items_center()
            .rounded(zpx(8.))
            .bg(tint)
            .cursor_pointer()
            .hover(move |s| s.bg(tint_hover))
            .on_click(cx.listener(|this, _, window, cx| this.open_retention(window, cx)))
            .child(
                icon("icons/triangle-alert.svg")
                    .with_size(zpx(14.))
                    .flex_shrink_0()
                    .text_color(theme.warning),
            )
            .child(lines)
            .child(dismiss);
        // 左右与会话行的悬停底同宽(列表两边各 8)
        Some(
            div()
                .flex_shrink_0()
                .px(SPACE_SM)
                .pt(zpx(2.))
                .pb(SPACE_XS)
                .child(banner)
                .into_any_element(),
        )
    }

    /// 点掉提醒:列表顶部那一条与详情那一行一起不再出现,直到期限变了
    fn dismiss_retention(&mut self, period: Period, cx: &mut Context<Self>) {
        self.retention.dismissed = Some(period);
        if let Err(e) = self.store.pref_set(DISMISSED_KEY, &period_to_pref(period)) {
            eprintln!("wake: couldn't remember the dismissed cleanup notice: {e:#}");
        }
        cx.notify();
    }

    /// 详情右边栏 Details 里的一行:这条会话快到期了。点了开说明弹窗
    pub(super) fn retention_row(&self, key: &str, cx: &App) -> Option<side::SideRow> {
        let report = self.retention_alert()?;
        let due = report.due.iter().find(|due| due.key == key)?;
        // 垃圾桶而不是时钟(用户 2026-12-23):这一行说的是"会被删",时钟在上面时间行已经用了
        let trash = icon("icons/trash-2.svg")
            .with_size(zpx(15.))
            .text_color(cx.theme().warning);
        Some(
            side::SideRow::lead(trash.into_any_element(), t("May be deleted"))
                .sub(due_in(due.due_at, now_ms()).0)
                .tooltip(removes_after(report.policy.days))
                .no_copy()
                .action(side::SideAction::Retention),
        )
    }

    /// 说明弹窗。内容是开弹窗这一刻的快照:builder 在 Workbench 的 render 里跑,不能回头读它
    pub(super) fn open_retention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.retention_alert().cloned() else {
            return;
        };
        let now = now_ms();
        let rows: Rc<Vec<DueRow>> = Rc::new(
            report
                .due
                .iter()
                .map(|due| {
                    let (when, overdue) = due_in(due.due_at, now);
                    DueRow {
                        key: due.key.clone().into(),
                        title: due.title.clone().into(),
                        project: due.project_name.clone().into(),
                        when: tools::capitalize(&when).into(),
                        overdue,
                    }
                })
                .collect(),
        );
        let policy = report.policy;
        let mut about = crate::tp!(
            "Claude Code deletes a session once its file hasn't changed for {} day.",
            "Claude Code deletes a session once its file hasn't changed for {} days.",
            policy.days
        );
        // 桌面端那一句只在它成立时说(设了桌面端的期限、managed 给了期限时不成立)。句间的空格
        // 在 key 里,中文译文不带
        if policy.desktop_days.is_none() {
            about.push_str(t(" Sessions started in the Claude desktop app are kept."));
        }
        let about: SharedString = about.into();
        let entity = cx.entity();
        open_closable_dialog(window, cx, DIALOG_W, move |dialog, window, cx| {
            let theme = cx.theme();
            // 窗口不够高时列表少露几行(弹窗顶在视口 1/10 处)。在设计像素里算
            let viewport = f32::from(window.viewport_size().height) / crate::ui_zoom::factor();
            let room = viewport * (1. - crate::ui::DIALOG_TOP) - DIALOG_CHROME;
            let fit = ((room / DUE_ROW_H.0) as usize).clamp(DUE_ROWS_MIN, DUE_ROWS);
            // 期限是组织的 managed 设置定的:自己的设置里改了也不生效,不给那一行
            let how = match policy.managed {
                true => div().child(t(
                    "Your organization sets this period. Changing your own settings won't extend it.",
                )),
                false => v_flex()
                    .gap(SPACE_SM)
                    .child(div().child(crate::tf!(
                        "To keep sessions longer, set this in {}:",
                        "~/.claude/settings.json"
                    )))
                    .child(setting_line(theme)),
            };
            dialog
                .title(
                    div()
                        .text_size(FONT_HEADING)
                        .font_semibold()
                        .child(t("Claude Code session cleanup")),
                )
                .child(
                    v_flex()
                        .gap(SPACE_MD)
                        .text_size(FONT_BODY)
                        .child(div().child(about.clone()))
                        .child(how)
                        .child(due_list(&rows, &entity, theme, fit))
                        .child(
                            div().flex().child(
                                div()
                                    .id("retention-docs")
                                    .cursor_pointer()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.primary)
                                    .underline()
                                    .on_click(|_, _, cx| cx.open_url(DOCS_URL))
                                    .child(t("Claude Code docs")),
                            ),
                        ),
                )
        });
    }
}

/// 弹窗里那一行设置:代码底、等宽,右端的复制钮
fn setting_line(theme: &gpui_component::Theme) -> Div {
    let accents = crate::theme::accents(theme.mode.is_dark());
    h_flex()
        .pl(SPACE_MD)
        .pr(SPACE_SM)
        .py(SPACE_SM)
        .gap(SPACE_SM)
        .items_center()
        .rounded(zpx(8.))
        .bg(accents.code)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(theme.mono_font_family.clone())
                .text_size(FONT_MSG_THINKING)
                .child(SETTING_LINE),
        )
        .child(
            div()
                .id("retention-copy")
                .flex_shrink_0()
                .size(zpx(24.))
                .rounded(RADIUS_BUTTON)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(theme.muted_foreground)
                .hover(|s| s.bg(theme.secondary_hover).text_color(theme.foreground))
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new(t("Copy")).build(window, cx)
                })
                .on_click(|_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(SETTING_LINE.to_string()));
                })
                .child(icon("icons/copy.svg").with_size(zpx(13.))),
        )
}

/// 弹窗到期列表的一行(开弹窗时拼好)
struct DueRow {
    key: SharedString,
    title: SharedString,
    project: SharedString,
    when: SharedString,
    overdue: bool,
}

/// 弹窗里到期的会话:小标题 + 条数,下面的列表最多露 `fit` 行、多的在里面滚(只画看得见的
/// 那几行;很久没开 Claude Code 的人能攒下几百条)
fn due_list(
    rows: &Rc<Vec<DueRow>>,
    entity: &Entity<Workbench>,
    theme: &gpui_component::Theme,
    fit: usize,
) -> Div {
    let shown = rows.len().min(fit) as f32;
    let (rows, entity) = (rows.clone(), entity.clone());
    v_flex()
        .gap(SPACE_XS)
        .child(
            h_flex()
                .gap(zpx(5.))
                .items_baseline()
                .text_size(FONT_CAPTION)
                .child(div().font_semibold().child(crate::tf!(
                    "May be deleted in the next {} days",
                    retention::WINDOW_DAYS
                )))
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(rows.len().to_string()),
                ),
        )
        .child(
            // 行的悬停底比弹窗内容宽出两边各 8:列表整个外扩,行自己不用负边距(会被列表裁掉)
            uniform_list("retention-due", rows.len(), move |range, _, cx| {
                let theme = cx.theme();
                range
                    .map(|ix| due_row(ix, &rows[ix], &entity, theme))
                    .collect()
            })
            .mx(-SPACE_SM)
            .h(DUE_ROW_H.get() * shown),
        )
}

/// 到期列表的一行:标题(截断)、项目(muted)、右端还剩几天(已到期的琥珀色)。点了关弹窗、打开
/// 那条会话
fn due_row(
    ix: usize,
    row: &DueRow,
    entity: &Entity<Workbench>,
    theme: &gpui_component::Theme,
) -> Stateful<Div> {
    let (entity, key) = (entity.clone(), row.key.clone());
    h_flex()
        .id(("retention-due-row", ix))
        // uniform_list 不替行撑宽:不写满宽,右端那一格就贴着项目名、悬停底也只到文字为止
        .w_full()
        .h(DUE_ROW_H)
        .px(SPACE_SM)
        .gap(SPACE_SM)
        .items_center()
        .rounded(RADIUS_BUTTON)
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, window, cx| {
            window.close_dialog(cx);
            entity.update(cx, |this, cx| this.open_related_session(&key, window, cx));
        })
        .child(div().min_w_0().text_size(FONT_PROCESS).truncated_text(
            row.title.clone(),
            FONT_PROCESS,
            Zpx(DIALOG_W),
        ))
        .child(
            div()
                .flex_shrink_0()
                .max_w(zpx(140.))
                .text_size(FONT_CAPTION)
                .text_color(theme.muted_foreground)
                .truncated_text(row.project.clone(), FONT_CAPTION, Zpx(140.)),
        )
        .child(
            div()
                .ml_auto()
                .flex_shrink_0()
                .text_size(FONT_LABEL)
                .text_color(if row.overdue {
                    theme.warning
                } else {
                    theme.muted_foreground
                })
                .child(row.when.clone()),
        )
}
