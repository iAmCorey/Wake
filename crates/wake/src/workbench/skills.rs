//! Skills 页(issue #62):各家 agent 的 skill 只读总览——哪些 skill 装在哪些 agent 里、
//! 哪些是同一份(链接)、哪些是各自的拷贝、拷贝之间有没有分叉。侧栏底部入口,整页目的地,
//! 与 Memory 页同形制:左列列表 + 右侧阅读面(位置表 + 渲染后的 SKILL.md)。数据来自
//! `wake_core::skills::scan`,不进索引库:进页与页头 Refresh 时后台现扫(几十毫秒)。
//! 只看不改:动作只有 Reveal 与 Copy path——跨 agent 装 skill 是 `npx skills add` 的事,
//! 写别家的目录破只读铁律(用户 2026-10-15 定)

use super::*;
use wake_core::adapters::strip_frontmatter;
use wake_core::skills::{
    self as core_skills, Skill, SkillCache, SkillCounts, SkillInstall, SkillOwner, SkillScan,
    SkillScope,
};

/// 侧栏导航的筛选(单选互斥,与会话 / 记忆侧栏同一模型:再点当前项回到 All)
#[derive(Debug, Clone, PartialEq, Eq)]
enum SkillNav {
    All,
    /// 有两份及以上真实拷贝的(链接不算)
    Duplicated,
    Owner(SkillOwner),
    Project(PathBuf),
}

/// 阅读面正在显示的那份 SKILL.md(后台读好、去掉 frontmatter);`content_hash` 是扫描时
/// 那份的内容指纹——重扫后变了就重读,不让新说明配旧正文(按 mtime 比会漏掉保留原
/// 修改时间的改写,Codex review 2026-10-15)
struct LoadedSkill {
    /// 这一处安装的目录(`SkillInstall::path`)
    dir: PathBuf,
    content_hash: u64,
    body: SharedString,
    /// 读失败了(正文是错误提示):不算"没变",再点 / 重扫时重读(Codex review 2026-10-15)
    failed: bool,
}

pub(super) struct SkillsState {
    /// ⌘K 面板的 Skills 栏共用这一份(`SearchDelegate::set_skill_scan`)
    scan: Arc<SkillScan>,
    counts: SkillCounts,
    /// 当前筛选下列表里的 skill(`scan.skills` 的下标),交 gpui::list 虚拟化
    rows: Vec<usize>,
    list: gpui::ListState,
    nav: SkillNav,
    /// 选中的 skill(`scan.skills` 的下标;重扫后按名字找回)与阅读面显示的那处安装
    /// (`installs` 的下标)
    selected: Option<usize>,
    shown: usize,
    loaded: Option<LoadedSkill>,
    pub(super) scanning: bool,
    cache: Arc<SkillCache>,
    scan_task: Option<Task<()>>,
    body_task: Option<Task<()>>,
}

impl Default for SkillsState {
    fn default() -> Self {
        Self {
            scan: Arc::default(),
            counts: SkillCounts::default(),
            rows: Vec::new(),
            list: gpui::ListState::new(0, gpui::ListAlignment::Top, zpx(200.)),
            nav: SkillNav::All,
            selected: None,
            shown: 0,
            loaded: None,
            scanning: false,
            cache: Arc::new(SkillCache::new()),
            scan_task: None,
            body_task: None,
        }
    }
}

impl SkillsState {
    /// 换过缩放档位:行高按旧倍数量过,按比例重量(见 Workbench::sync_zoom)
    pub(super) fn remeasure(&self) {
        self.list.remeasure();
    }

    fn selected_skill(&self) -> Option<&Skill> {
        self.scan.skills.get(self.selected?)
    }
}

/// 筛选谓词:侧栏一行对应的那组 skill
fn skill_matches(skill: &Skill, nav: &SkillNav) -> bool {
    match nav {
        SkillNav::All => true,
        SkillNav::Duplicated => skill.copies > 1,
        _ => skill.installs.iter().any(|i| install_matches(i, nav)),
    }
}

/// 这一处安装是不是筛选点名的那方 / 那个项目里的(All 与 Duplicated 不点名)
fn install_matches(install: &SkillInstall, nav: &SkillNav) -> bool {
    match nav {
        SkillNav::Owner(owner) => install.owner == *owner,
        SkillNav::Project(root) => {
            matches!(&install.scope, SkillScope::Project { root: r } if r == root)
        }
        SkillNav::All | SkillNav::Duplicated => false,
    }
}

/// 选中一个 skill 时默认显示哪处:筛选点名的那方(点了 Codex 就先看 Codex 那份),
/// 否则最近改过的那份
fn default_install(skill: &Skill, nav: &SkillNav) -> usize {
    skill
        .installs
        .iter()
        .position(|i| install_matches(i, nav))
        .unwrap_or(skill.newest)
}

/// 归属的显示名:共享目录叫 Shared(译),agent 是产品名(不译)。⌘K 面板的 skill 行也用
pub(super) fn owner_label(owner: SkillOwner) -> &'static str {
    match owner {
        SkillOwner::Shared => t("Shared"),
        SkillOwner::Agent(agent) => agent.display_name(),
    }
}

/// 归属的图标:agent 是品牌图(原色),共享目录是 layers 线条图标。⌘K 面板的 skill 行也用
pub(super) fn owner_icon(owner: SkillOwner, size: Pixels, dark: bool) -> AnyElement {
    match owner {
        SkillOwner::Shared => icon("icons/layers.svg")
            .with_size(size)
            .flex_shrink_0()
            .into_any_element(),
        SkillOwner::Agent(agent) => brand_img(agent, size, dark).into_any_element(),
    }
}

/// 一处安装的层级文案:用户级 / 项目名 / 插件名
fn scope_label(scope: &SkillScope) -> String {
    match scope {
        SkillScope::User => t("User").to_string(),
        SkillScope::Project { root } => core_skills::project_name(root),
        SkillScope::Plugin { .. } => crate::tf!("Plugin {}", scope.plugin_name().unwrap_or("")),
    }
}

impl Workbench {
    /// 进 Skills 页(`show_page`):筛选从"全部"开始、回顶部,先拿上次的结果马上画,再重扫
    /// 一次——装了新 skill 进页就看得到。会话扫描的事件不触发重扫(skill 与会话无关)
    pub(super) fn enter_skills(&mut self, cx: &mut Context<Self>) {
        self.skills.nav = SkillNav::All;
        self.apply_skill_rows(true, None, cx);
        self.start_skill_scan(None, cx);
    }

    /// 打开 ⌘K 面板:后台重扫一次 skill,扫完命中自己补上。与进 Skills 页同一个规矩——要看的时候
    /// 就扫(有缓存时几毫秒);只扫一次的话,装了新 skill、改了 location 之后面板一直搜旧的
    /// (Codex review 2026-10-25)
    pub(super) fn rescan_skills_for_search(&mut self, cx: &mut Context<Self>) {
        self.start_skill_scan(None, cx);
    }

    /// ⌘K 打开一条 skill 命中:落到 Skills 页的 All Skills,选中它、显示命中的那一处(`dir`),
    /// 把它那一行滚到顶上(会话命中也是钉顶)
    pub(super) fn reveal_skill(
        &mut self,
        name: &str,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page == Page::Skills {
            self.set_skill_scope(SkillNav::All, cx);
        } else {
            self.show_page(Page::Skills, window, cx);
        }
        let Some(ix) = self.skills.scan.index_of(name) else {
            return;
        };
        if let Some(row) = self.skills.rows.iter().position(|&r| r == ix) {
            pin_list_row(&self.skills.list, row);
        }
        self.select_skill(ix, Some(dir), cx);
    }

    /// roster 换代(location 增删、停用):skill 目录从它推,页开着就重扫;没开着下次进页本来
    /// 就会扫
    pub(super) fn rescan_open_skills(&mut self, cx: &mut Context<Self>) {
        if self.page == Page::Skills {
            self.start_skill_scan(None, cx);
        }
    }

    /// 侧栏导航行的唯一写入点:不重扫,按已有结果重新筛、回顶部
    fn set_skill_scope(&mut self, nav: SkillNav, cx: &mut Context<Self>) {
        self.skills.nav = nav;
        self.apply_skill_rows(true, None, cx);
    }

    /// 页头的 Refresh:只重扫 skill(各刷各的,与 Memory 页同规矩),跑完弹 "Skills refreshed"
    pub(super) fn refresh_skills(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_skill_scan(
            Some((
                window.window_handle(),
                Notification::success(t("Skills refreshed")),
            )),
            cx,
        );
    }

    /// 后台扫一遍:roster 的本地实例 + 已索引的本地项目根。新的一轮覆盖旧任务(旧结果丢弃)
    fn start_skill_scan(
        &mut self,
        done: Option<(gpui::AnyWindowHandle, Notification)>,
        cx: &mut Context<Self>,
    ) {
        self.skills.scanning = true;
        cx.notify();
        let adapters = self.adapters.clone();
        let store = self.store.clone();
        let cache = self.skills.cache.clone();
        let task = cx.background_spawn(async move {
            let projects = store.local_project_roots().unwrap_or_default();
            let scan = core_skills::scan(&adapters, &projects, &cache);
            let counts = scan.counts();
            (scan, counts)
        });
        self.skills.scan_task = Some(cx.spawn(async move |this, cx| {
            let (scan, counts) = task.await;
            this.update(cx, |this, cx| {
                let state = &mut this.skills;
                // 选中的那个与阅读面显示的那一处,换了扫描按名字与目录找回(在换之前记下:
                // 下标指的是旧扫描)
                let (selected, shown_dir) = state.selected_skill().map_or((None, None), |s| {
                    let shown = s.installs.get(state.shown).map(|i| i.path.clone());
                    (Some(s.name.clone()), shown)
                });
                state.scanning = false;
                state.counts = counts;
                state.scan = Arc::new(scan);
                state.selected = selected.and_then(|name| state.scan.index_of(&name));
                let scan = state.scan.clone();
                this.palette_list.update(cx, |list, cx| {
                    list.delegate_mut().set_skill_scan(scan);
                    cx.notify();
                });
                this.apply_skill_rows(false, shown_dir, cx);
            })
            .ok();
            if let Some((window, note)) = done {
                cx.update_window(window, |_, window, cx| window.push_notification(note, cx))
                    .ok();
            }
        }));
    }

    /// 按当前筛选重排列表;选中项还在就留着,否则落到第一个。重扫(`to_top` 为假)保滚动
    /// 位置、显示的那处按 `shown_dir` 找回(文件变了重读正文;调用方在换扫描之前记下——正文
    /// 还没读回来时 `loaded` 是空的,拿它找会退回默认那处);换筛选回顶部,显示的那处按新筛选
    /// 重新挑(点了 Codex 就换成 Codex 那份,Codex review 2026-10-15)
    fn apply_skill_rows(
        &mut self,
        to_top: bool,
        shown_dir: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.skills;
        let rows: Vec<usize> = state
            .scan
            .skills
            .iter()
            .enumerate()
            .filter(|(_, s)| skill_matches(s, &state.nav))
            .map(|(ix, _)| ix)
            .collect();
        replace_list_rows(&state.list, state.rows.len(), rows.len(), to_top);
        state.rows = rows;
        match state.selected.filter(|ix| state.rows.contains(ix)) {
            Some(ix) => self.select_skill(ix, shown_dir, cx),
            None => {
                state.selected = None;
                state.loaded = None;
                if let Some(&first) = state.rows.first() {
                    self.select_skill(first, None, cx);
                }
            }
        }
        cx.notify();
    }

    /// 选中第 `ix` 个 skill;`shown_dir` 是想继续显示的那一处(重扫后按目录找回),找不到就按
    /// 筛选给默认的那处
    fn select_skill(&mut self, ix: usize, shown_dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(skill) = self.skills.scan.skills.get(ix) else {
            return;
        };
        let shown = shown_dir
            .and_then(|d| skill.installs.iter().position(|i| i.path == d))
            .unwrap_or_else(|| default_install(skill, &self.skills.nav));
        self.skills.selected = Some(ix);
        self.show_install(shown, cx);
    }

    /// 阅读面换到选中 skill 的第 `ix` 处安装:后台现读它的 SKILL.md(agent 刚改过也看得到)
    fn show_install(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(install) = self
            .skills
            .selected_skill()
            .and_then(|s| s.installs.get(ix))
        else {
            return;
        };
        let dir = install.path.clone();
        let md = install.skill_md();
        let content_hash = install.content_hash;
        self.skills.shown = ix;
        let unchanged = self
            .skills
            .loaded
            .as_ref()
            .is_some_and(|l| !l.failed && l.dir == dir && l.content_hash == content_hash)
            && self.skills.body_task.is_none();
        if unchanged {
            cx.notify();
            return;
        }
        self.skills.loaded = None;
        let task = {
            cx.background_spawn(async move {
                match std::fs::read(&md) {
                    Ok(bytes) => (
                        SharedString::from(
                            strip_frontmatter(&String::from_utf8_lossy(&bytes)).to_string(),
                        ),
                        false,
                    ),
                    Err(e) => (
                        crate::tf!("Could not read this skill: {}", e.to_string()).into(),
                        true,
                    ),
                }
            })
        };
        self.skills.body_task = Some(cx.spawn(async move |this, cx| {
            let (body, failed) = task.await;
            this.update(cx, |this, cx| {
                this.skills.body_task = None;
                // 只写回仍在显示的那份,快速切换时旧任务不覆盖新选择
                let current = this
                    .skills
                    .selected_skill()
                    .and_then(|s| s.installs.get(this.skills.shown));
                if current.is_some_and(|i| i.path == dir) {
                    this.skills.loaded = Some(LoadedSkill {
                        dir,
                        content_hash,
                        body,
                        failed,
                    });
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// 技能页的列表列:筛选条 + 读不出的位置提示 + 列表
    pub(super) fn render_skills_column(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let body: AnyElement = if self.skills.rows.is_empty() {
            div().flex_1().into_any_element()
        } else {
            library_list(&self.skills.list, Self::render_skill_row, cx)
        };
        v_flex()
            // 宽度由外层面板给(窄栏 + 列表 = 左列宽,面板左边那条线占 1px)
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_skill_filters(cx))
            .children(self.render_skill_errors(&theme))
            .child(body)
            .into_any_element()
    }

    /// 技能页的阅读面
    pub(super) fn render_skills_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        self.render_selected_skill(cx)
    }

    /// 选中的那个 skill 的阅读面,没有就给空态
    pub(super) fn render_selected_skill(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.skills.selected_skill() {
            Some(skill) => self.render_skill_reader(skill, cx),
            None => reader_placeholder(
                self.skills.scanning,
                "icons/puzzle.svg",
                t("No skills found"),
                t("Skills are folders with a SKILL.md that agents load when a task calls for them, like ~/.claude/skills or ~/.agents/skills. They show up here once installed."),
                cx,
            ),
        }
    }

    /// 技能页列表上方的筛选栏:Skills + 当前列表里的 skill 数,右端只有筛选钮。仍是单选互斥,
    /// 与记忆页同
    fn render_skill_filters(&self, cx: &Context<Self>) -> AnyElement {
        self.render_filter_bar(
            filter_bar::BarPage::Skills,
            t("Skills"),
            i64::try_from(self.skills.rows.len()).unwrap_or(i64::MAX),
            Vec::new(),
            cx,
        )
    }

    /// 技能页的标签:Duplicated(拷贝图标)、项目(文件夹)或 agent / Shared(各自的图标);
    /// 叉回到全部
    pub(super) fn skill_filter_tags(&self, cx: &App) -> Vec<filter_bar::FilterTag> {
        use filter_bar::{FilterKind, FilterTag, TAG_BRAND, TAG_ICON};
        let clear: Rc<dyn Fn(&mut Self, &mut Context<Self>)> =
            Rc::new(|this, cx| this.set_skill_scope(SkillNav::All, cx));
        let tag = match &self.skills.nav {
            SkillNav::All => return Vec::new(),
            SkillNav::Duplicated => FilterTag {
                kind: FilterKind::Project,
                lead: filter_bar::muted_icon("icons/copy.svg", TAG_ICON.get(), cx),
                label: t("Duplicated").into(),
                shrinks: false,
                on_remove: clear,
            },
            SkillNav::Project(root) => FilterTag {
                kind: FilterKind::Project,
                lead: filter_bar::folder_icon(TAG_ICON.get(), cx),
                label: core_skills::project_name(root).into(),
                shrinks: true,
                on_remove: clear,
            },
            SkillNav::Owner(owner) => FilterTag {
                kind: FilterKind::Agent,
                lead: owner_icon(*owner, TAG_BRAND.get(), cx.theme().mode.is_dark()),
                label: owner_label(*owner).into(),
                shrinks: false,
                on_remove: clear,
            },
        };
        vec![tag]
    }

    /// 面板的选项。Projects 页:Duplicated 一行、分隔线、各项目;Agents 页:各家按显示名字母序,
    /// 共享目录(Shared,不是哪一家)排最后、前面不加分隔线。没有 All skills 一行——点已选中的
    /// 行或标签上的叉回到全部
    pub(super) fn skill_filter_options(
        &self,
        kind: filter_bar::FilterKind,
        cx: &App,
    ) -> Vec<Vec<filter_bar::FilterOption>> {
        use filter_bar::{FilterKind, FilterOption, ROW_ICON};
        let counts = &self.skills.counts;
        let current = &self.skills.nav;
        let dark = cx.theme().mode.is_dark();
        let to_i64 = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let option = |lead: AnyElement, label: SharedString, count: usize, nav: SkillNav| {
            let active = *current == nav;
            FilterOption {
                lead,
                label,
                tip: match &nav {
                    SkillNav::Project(path) => Some(path.to_string_lossy().into_owned().into()),
                    _ => None,
                },
                count: Some(to_i64(count)),
                active,
                on_pick: Rc::new(move |this: &mut Self, cx: &mut Context<Self>| {
                    let next = if active { SkillNav::All } else { nav.clone() };
                    this.set_skill_scope(next, cx)
                }),
            }
        };
        match kind {
            FilterKind::Project => {
                let duplicated = option(
                    filter_bar::muted_icon("icons/copy.svg", ROW_ICON.get(), cx),
                    t("Duplicated").into(),
                    counts.duplicated,
                    SkillNav::Duplicated,
                );
                let projects = counts
                    .projects
                    .iter()
                    .map(|(root, n)| {
                        option(
                            filter_bar::folder_icon(ROW_ICON.get(), cx),
                            core_skills::project_name(root).into(),
                            *n,
                            SkillNav::Project(root.clone()),
                        )
                    })
                    .collect();
                vec![vec![duplicated], projects]
            }
            FilterKind::Agent => {
                // 与会话页同一个排法:agent 按显示名字母序,共享目录排最后
                let mut sorted: Vec<_> = counts.owners.iter().collect();
                sorted.sort_by_cached_key(|(owner, _)| {
                    (
                        matches!(owner, SkillOwner::Shared),
                        owner_label(*owner).to_lowercase(),
                    )
                });
                let owners = sorted
                    .into_iter()
                    .map(|&(owner, n)| {
                        option(
                            owner_icon(owner, ROW_ICON.get(), dark),
                            owner_label(owner).into(),
                            n,
                            SkillNav::Owner(owner),
                        )
                    })
                    .collect();
                vec![owners]
            }
        }
    }

    /// 读不出来的位置(不是"没有"):列表上方**一行**——只有一处写出它的路径,多处写个数;
    /// 悬停看明细(最多 10 条)。逐条各占一行的话,几十个项目目录读不出就会把列表挤没
    /// (Codex review 2026-10-15)
    fn render_skill_errors(&self, theme: &gpui_component::Theme) -> Option<AnyElement> {
        const MAX_LISTED: usize = 10;
        let errors = &self.skills.scan.errors;
        let label = match errors.as_slice() {
            [] => return None,
            [only] => crate::tf!("Couldn't read {}", tilde_path(&only.path.to_string_lossy())),
            many => crate::tp!(
                "Couldn't read {} location",
                "Couldn't read {} locations",
                many.len()
            ),
        };
        let mut detail: Vec<String> = errors
            .iter()
            .take(MAX_LISTED)
            .map(|e| format!("{}: {}", tilde_path(&e.path.to_string_lossy()), e.message))
            .collect();
        if errors.len() > MAX_LISTED {
            detail.push(crate::tf!("and {} more", errors.len() - MAX_LISTED));
        }
        let detail: SharedString = detail.join("\n").into();
        Some(
            h_flex()
                .id("skill-errors")
                .flex_shrink_0()
                .mx(SPACE_LG)
                .mb(SPACE_XS)
                .gap(ICON_TEXT_GAP)
                .text_size(FONT_LABEL)
                .text_color(theme.muted_foreground)
                .child(
                    icon("icons/triangle-alert.svg")
                        .with_size(zpx(12.))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncated_text(label, FONT_LABEL, super::shell::LIST_WIDTH),
                )
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                })
                .into_any_element(),
        )
    }

    /// 一行(三页共用的行件):13 medium 名字;12 muted 的说明一行(没有就不占);11 muted 的归属
    /// 图标 + 拷贝 / 链接 / 分叉的纯文字 + 右对齐更新时间
    fn render_skill_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let dark = theme.mode.is_dark();
        let Some((si, skill)) = self
            .skills
            .rows
            .get(ix)
            .and_then(|&si| Some((si, self.skills.scan.skills.get(si)?)))
        else {
            return div().into_any_element();
        };
        // 同一行最多五个归属图标,其余折成 +N(会话行的品牌图同一尺寸)
        const MAX_OWNER_ICONS: usize = 5;
        let more = skill.owners.len().saturating_sub(MAX_OWNER_ICONS);
        let description = skill.description();
        // 元信息行与会话行同一套(用户 2026-12-19):归属图标后面的附加信息都是纯文字;列表按
        // 名字排、不按日期分组,时间照旧
        let meta = row_meta(&theme)
            .children(
                skill
                    .owners
                    .iter()
                    .take(MAX_OWNER_ICONS)
                    .map(|&o| owner_icon(o, ROW_BRAND.get(), dark)),
            )
            .when(more > 0, |row| row.child(row_meta_tag(format!("+{more}"))))
            .children(skill_tags(skill, &theme))
            .child(div().flex_1())
            .child(row_time(
                ("skill-time", ix),
                skill.updated_at(),
                smart_time(skill.updated_at()),
            ));
        let mut children = vec![row_title(
            ("skill-title", ix),
            &skill.name,
            super::shell::LIST_WIDTH,
            &theme,
        )
        .w_full()
        .into_any_element()];
        if !description.is_empty() {
            children.push(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .truncated_text(
                        description.to_string(),
                        FONT_CAPTION,
                        super::shell::LIST_WIDTH,
                    )
                    .into_any_element(),
            );
        }
        children.push(meta.into_any_element());
        library_row(
            ("skill-row", ix),
            self.skills.selected == Some(si),
            cx.listener(move |this, _, _window, cx| this.select_skill(si, None, cx)),
            children,
            &theme,
        )
    }

    /// 阅读面:详情页同款头部(显示的那处安装:归属图标 + skill 名 + "更多",右端信息区开关;归属、
    /// 层级、SKILL.md 路径与更新时间进右边栏),正文先是位置表,再是去掉 frontmatter 的 SKILL.md
    fn render_skill_reader(&self, skill: &Skill, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let dark = theme.mode.is_dark();
        let shown = self.skills.shown;
        let Some(install) = skill.installs.get(shown) else {
            return div().flex_1().into_any_element();
        };
        let md_path = install.skill_md().to_string_lossy().into_owned();
        let (more, file_rows) = file_reader_parts(&md_path, install.updated_at);
        // 归属、层级、SKILL.md 路径与更新时间进右边栏(2026-12-17)
        let mut details = vec![side::SideRow::lead(
            owner_icon(install.owner, zpx(15.), dark),
            owner_label(install.owner),
        )];
        details.push(match &install.scope {
            SkillScope::Project { root } => {
                let name = core_skills::project_name(root);
                let root = root.to_string_lossy().into_owned();
                side::SideRow::icon("icons/folder.svg", name)
                    .sub(tilde_path(&root))
                    .tooltip(show_in_fm())
                    .copy(root.clone())
                    .action(side::SideAction::Reveal {
                        path: root,
                        select: false,
                    })
            }
            scope => side::SideRow::icon("icons/layers.svg", scope_label(scope)),
        });
        details.extend(file_rows);
        // 头部与会话同形:标题后紧跟"更多"(拷贝路径、在 Finder 中显示),右端信息区开关
        let header = detail_header_frame(
            "skill-detail-header",
            owner_icon(install.owner, zpx(16.), dark),
            skill.name.clone().into(),
            Some(more),
            vec![self.side_toggle_button(cx)],
            self.header_width(),
            &theme,
        );
        let body: AnyElement = match &self.skills.loaded {
            Some(loaded) => markdown_body(
                format!("skill-{}", loaded.dir.to_string_lossy()).into(),
                loaded.body.clone(),
                "",
                // 相对链接(references/ 一类)按这一份 skill 的目录解析
                &install.path.to_string_lossy(),
                FONT_MSG_BODY,
                spacing::paragraph_gap(),
                dark,
                cx,
            )
            .into_any_element(),
            None => reader_loading(),
        };
        let content = v_flex()
            .w_full()
            .gap(SPACE_LG)
            .when(!install.description.is_empty(), |col| {
                col.child(
                    div()
                        .text_size(FONT_MSG_BODY)
                        .text_color(theme.muted_foreground)
                        .child(install.description.clone()),
                )
            })
            .child(self.render_skill_locations(skill, shown, cx))
            .child(div().h(px(1.)).w_full().bg(theme.border))
            .child(body);
        self.reader_frame(
            header,
            reader_body("skill-reader", content, &theme),
            vec![side::SideSection::new(t("Details"), details)],
            cx,
        )
    }

    /// 位置表:这个 skill 装在哪些地方。一行一处:归属图标 + 名字、层级、路径,右端标出
    /// 链接 / 与当前显示的那份是否一致 / 插件停用,再一个 Reveal;点一行就显示那份。
    /// 有多份拷贝时末尾一句 `npx skills add` 的提示(Wake 只看不装)
    fn render_skill_locations(&self, skill: &Skill, shown: usize, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let shown_hash = skill.installs.get(shown).map(|i| i.content_hash);
        let heading = crate::tp!("{} location", "{} locations", skill.installs.len());
        v_flex()
            .w_full()
            .gap(SPACE_XS)
            .child(
                div()
                    .text_size(FONT_LABEL)
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child(heading),
            )
            .children(skill.installs.iter().enumerate().map(|(ix, install)| {
                let active = ix == shown;
                let path = install.path.to_string_lossy().into_owned();
                let full_path: SharedString = path.clone().into();
                let reveal = path.clone();
                let mut tags: Vec<AnyElement> = Vec::new();
                if install.linked {
                    tags.push(
                        badge(t("link"), theme.muted, theme.muted_foreground).into_any_element(),
                    );
                }
                if let SkillScope::Plugin { enabled: false, .. } = install.scope {
                    tags.push(
                        badge(t("disabled"), theme.muted, theme.muted_foreground)
                            .into_any_element(),
                    );
                }
                if skill.differs && !active {
                    tags.push(if Some(install.content_hash) == shown_hash {
                        badge(t("same"), theme.muted, theme.muted_foreground).into_any_element()
                    } else {
                        outline_badge(t("different"), theme.muted_foreground).into_any_element()
                    });
                }
                h_flex()
                    .id(("skill-location", ix))
                    .w_full()
                    .min_w_0()
                    .h(ROW_HEIGHT)
                    .px(SPACE_SM)
                    .gap(ICON_TEXT_GAP)
                    .rounded(theme.radius)
                    .text_size(FONT_CAPTION)
                    .cursor_pointer()
                    .when(active, |row| row.bg(theme.list_active))
                    .when(!active, |row| row.hover(|style| style.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, _window, cx| this.show_install(ix, cx)))
                    .child(lead_slot(
                        LEAD_BOX,
                        owner_icon(install.owner, zpx(15.), dark),
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.foreground)
                            .child(owner_label(install.owner)),
                    )
                    // 层级与路径都可收缩(窄栏、放大档位下行不能撑出去),层级最多 160
                    .child(
                        div()
                            .min_w_0()
                            .max_w(zpx(160.))
                            .text_color(theme.muted_foreground)
                            .truncated_text(scope_label(&install.scope), FONT_CAPTION, Zpx(160.)),
                    )
                    .child(
                        div()
                            .id(("skill-location-path", ix))
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.muted_foreground)
                            .truncated_text(
                                tilde_path(&path),
                                FONT_CAPTION,
                                super::READER_MAX_WIDTH,
                            )
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(full_path.clone())
                                    .build(window, cx)
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap(SPACE_XS)
                            .text_size(FONT_LABEL)
                            .children(tags),
                    )
                    .child(
                        Button::new(("skill-location-reveal", ix))
                            .ghost()
                            .xsmall()
                            .rounded(RADIUS_BUTTON)
                            .icon(icon("icons/folder.svg").with_size(zpx(14.)))
                            .tooltip(reveal_in_fm())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                terminal::reveal_in_file_manager(&reveal);
                            }),
                    )
            }))
            .when(skill.copies > 1, |col| {
                col.child(
                    div()
                        .pt(SPACE_XS)
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(t(
                            "To keep one copy and link it into several agents, use npx skills add.",
                        )),
                )
            })
    }
}

/// 技能行元信息里的附加信息,都是纯文字(用户 2026-12-19 去掉了胶囊底):plugin(插件带的,
/// 保留它的紫色字——那是用户 2026-10-23 要的"跟其他不一样",与 differs 保留字色同一个道理)、
/// 拷贝数、linked、differs。插件自带的只在行上标、不单设筛选入口——插件是一个包(skill 之外还有
/// 命令、子 agent、钩子、MCP),单列 "Plugins" 读起来像插件是 skill 的一种(用户 2026-10-23 定)
fn skill_tags(skill: &Skill, theme: &gpui_component::Theme) -> Vec<Div> {
    let mut out = Vec::with_capacity(4);
    if skill.plugin {
        let color = crate::theme::plugin_badge_color(theme.mode.is_dark());
        out.push(row_meta_tag(t("plugin")).text_color(color));
    }
    if skill.copies > 1 {
        out.push(row_meta_tag(crate::tp!(
            "{} copy",
            "{} copies",
            skill.copies
        )));
    }
    if skill.linked {
        out.push(row_meta_tag(t("linked")));
    }
    if skill.differs {
        out.push(row_meta_tag(t("differs")));
    }
    out
}
