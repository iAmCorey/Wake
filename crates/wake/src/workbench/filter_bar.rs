//! 会话 / 记忆 / 技能三页列表顶上的筛选栏(2026-12-19 改版,用户定稿):左边页名与当前列表的
//! 条数,右端图标钮(会话页是筛选 / 收藏 / 排序,记忆与技能页只有筛选);有筛选时下面多一行
//! 可删除的标签。筛选钮打开的面板分 Projects / Agents 两页,每页一个查找框。稿子:
//! side-session-notes 的 app-ui/filter-bar-options.png 第 3 列、filter-panel-options.png 的 B
//!
//! 三页共用这一套:各页只交出"这一页有什么"——已选的标签(`filter_tags`)与面板每页的选项
//! (`filter_options`)。筛选状态各管各的、照旧:会话页 `selected_project` / `selected_agent`
//! (两维可同时选),记忆页 `MemoryNav`、技能页 `SkillNav`(互斥单选)

use super::*;
use gpui_component::popover::Popover;
use gpui_component::Selectable;

/// 标题行:高 42,内边距 上 10 右 12 下 4 左 20
const BAR_H: Zpx = Zpx(42.);
const BAR_PAD_TOP: Zpx = Zpx(10.);
/// 右端图标钮的边长、间距与图标大小
pub(super) const BAR_BTN: Zpx = Zpx(26.);
pub(super) const BAR_BTN_GAP: Zpx = Zpx(2.);
pub(super) const BAR_ICON: Zpx = Zpx(15.);
/// 标签:高 22、圆角 11,字 11.5;左右内边距 8 / 7、图标 · 名字 · 叉之间 5、叉 11。标签的外形
/// (`tag_shell`、`filter_tag`)与清理页估算放几颗(`tag_width`、`more_tag_width`)都读这几个数
const TAG_H: Zpx = Zpx(22.);
const TAG_FONT: Zpx = Zpx(11.5);
const TAG_PAD_L: Zpx = SPACE_SM;
const TAG_PAD_R: Zpx = Zpx(7.);
const TAG_GAP: Zpx = Zpx(5.);
const TAG_CLOSE: Zpx = Zpx(11.);
/// 标签行:左右内边距 20、标签之间 6
pub(super) const TAG_ROW_PAD_X: Zpx = SPACE_XL;
pub(super) const TAG_ROW_GAP: Zpx = Zpx(6.);
/// 面板:宽 264、最高 440;行高 28、字 12.5
const PANEL_W: Zpx = Zpx(264.);
const PANEL_MAX_H: Zpx = Zpx(440.);
const PANEL_ROW_H: Zpx = Zpx(28.);
const PANEL_ROW_FONT: Zpx = Zpx(12.5);
/// 面板上缘离标题行顶 40。Popover(`Anchor::TopRight`)把面板的右上角挂在触发钮的右下角,
/// 再用相对定位往下挪 4(gpui-component 内容自带的 `top_1`);这里把那 4 换成"钮底到 40"
/// 的差(钮在 28 高的内容区里垂直居中,底边在 37)
const PANEL_TOP: f32 = 40.;
const BAR_BTN_BOTTOM: f32 =
    BAR_PAD_TOP.0 + (BAR_H.0 - BAR_PAD_TOP.0 - SPACE_XS.0 - BAR_BTN.0) / 2. + BAR_BTN.0;

/// 带筛选栏的三页
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BarPage {
    Sessions,
    Memory,
    Skills,
}

impl BarPage {
    fn ids(self) -> BarIds {
        match self {
            BarPage::Sessions => BarIds {
                trigger: "session-filter",
                panel: "session-filter-panel",
                tag: "session-filter-tag",
                tag_x: "session-filter-tag-x",
            },
            BarPage::Memory => BarIds {
                trigger: "memory-filter",
                panel: "memory-filter-panel",
                tag: "memory-filter-tag",
                tag_x: "memory-filter-tag-x",
            },
            BarPage::Skills => BarIds {
                trigger: "skills-filter",
                panel: "skills-filter-panel",
                tag: "skills-filter-tag",
                tag_x: "skills-filter-tag-x",
            },
        }
    }

    fn slot(self) -> usize {
        self as usize
    }
}

/// 每页各自的元素 id:Popover 的开合状态按 id 记,三页分开(清理页另给一套)
pub(super) struct BarIds {
    pub(super) trigger: &'static str,
    pub(super) panel: &'static str,
    pub(super) tag: &'static str,
    pub(super) tag_x: &'static str,
}

/// 面板的两页
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FilterKind {
    Project,
    Agent,
}

/// 面板里的一行
pub(super) struct FilterOption {
    pub(super) lead: AnyElement,
    pub(super) label: SharedString,
    /// 悬停提示:项目行给完整路径——名字只是最后一段,两个目录下同名的项目靠它分得开
    pub(super) tip: Option<SharedString>,
    pub(super) count: Option<i64>,
    pub(super) active: bool,
    pub(super) on_pick: Rc<dyn Fn(&mut Workbench, &mut Context<Workbench>)>,
}

/// 标签行的一项:某个维度里选中的一个值。标签行按"选中项的列表"画,不写死槽位——以后一个
/// 维度能多选时,这里多出几项就是几颗标签
pub(super) struct FilterTag {
    /// 属于面板的哪一页:那一页的段名后面画小圆点
    pub(super) kind: FilterKind,
    pub(super) lead: AnyElement,
    pub(super) label: SharedString,
    /// 名字可能很长(项目):放不下时只收窄它,别的标签保持原宽
    pub(super) shrinks: bool,
    pub(super) on_remove: Rc<dyn Fn(&mut Workbench, &mut Context<Workbench>)>,
}

/// 面板的状态:每页停在哪一页(这次运行里记住上次那页,不跨启动)、查找框与它的文字,
/// 以及上一帧筛选栏顶在窗口里的 y(面板最高能到多少靠它算)。三页共用一个查找框:同一时刻
/// 只开得了一个面板,开的时候清空
pub(super) struct FilterPanel {
    tabs: [FilterKind; 3],
    pub(super) input: Entity<InputState>,
    pub(super) query: String,
    bar_top: std::rc::Rc<std::cell::Cell<Pixels>>,
}

impl FilterPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let tab = FilterKind::Project;
        Self {
            tabs: [tab; 3],
            input: cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(tab))),
            query: String::new(),
            bar_top: Default::default(),
        }
    }
}

pub(super) fn placeholder(tab: FilterKind) -> &'static str {
    match tab {
        FilterKind::Project => t("Find a project"),
        FilterKind::Agent => t("Find an agent"),
    }
}

/// 项目标签与面板行的前导图标:muted 的文件夹(标签 12、面板 14)
pub(super) fn folder_icon(size: Pixels, cx: &App) -> AnyElement {
    muted_icon("icons/folder.svg", size, cx)
}

/// muted 色的单色图标(User memory、Duplicated 这类非 agent 的行与标签)
pub(super) fn muted_icon(path: &'static str, size: Pixels, cx: &App) -> AnyElement {
    icon(path)
        .with_size(size)
        .text_color(cx.theme().muted_foreground)
        .into_any_element()
}

/// 标签里前导图标的大小:单色图标 12,品牌图 13
pub(super) const TAG_ICON: Zpx = Zpx(12.);
pub(super) const TAG_BRAND: Zpx = Zpx(13.);
/// 面板行的前导图标 14
pub(super) const ROW_ICON: Zpx = Zpx(14.);

impl Workbench {
    /// 某一页当前生效的筛选,画成标签
    fn filter_tags(&self, page: BarPage, cx: &App) -> Vec<FilterTag> {
        match page {
            BarPage::Sessions => self.session_filter_tags(cx),
            BarPage::Memory => self.memory_filter_tags(cx),
            BarPage::Skills => self.skill_filter_tags(cx),
        }
    }

    /// 某一页面板里某一页的选项,分节给:节与节之间一条分隔线,过滤后空的节连同分隔线不画
    fn filter_options(&self, page: BarPage, kind: FilterKind, cx: &App) -> Vec<Vec<FilterOption>> {
        match page {
            BarPage::Sessions => vec![match kind {
                FilterKind::Project => self.session_project_options(cx),
                FilterKind::Agent => self.session_agent_options(cx),
            }],
            BarPage::Memory => self.memory_filter_options(kind, cx),
            BarPage::Skills => self.skill_filter_options(kind, cx),
        }
    }

    /// 筛选栏:标题行 + 有筛选时的标签行(没有筛选时这一行不占高)。`trailing` 是筛选钮右边
    /// 的钮(会话页的收藏、排序);面板右缘与最右那颗对齐
    pub(super) fn render_filter_bar(
        &self,
        page: BarPage,
        title: &'static str,
        count: i64,
        trailing: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tags = self.filter_tags(page, cx);
        let ids = page.ids();
        let shift = (BAR_BTN + BAR_BTN_GAP) * trailing.len() as f32;
        let mut buttons = vec![self.filter_panel_button(page, !tags.is_empty(), shift, cx)];
        buttons.extend(trailing);
        let tag_row = filter_tag_row(&ids, tags, None, cx);
        self.filter_bar_frame(title, count, buttons, tag_row, cx)
    }

    /// 筛选栏的外框:标题行(页名 + 条数,右端一组 26 见方的钮)+ 可选的标签行。清理页也用它
    pub(super) fn filter_bar_frame(
        &self,
        title: &'static str,
        count: i64,
        buttons: Vec<AnyElement>,
        tag_row: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let title_row = h_flex()
            .w_full()
            .h(BAR_H)
            .flex_shrink_0()
            .pt(BAR_PAD_TOP)
            .pr(SPACE_MD)
            .pb(SPACE_XS)
            .pl(SPACE_XL)
            .items_center()
            .child(
                h_flex()
                    .min_w_0()
                    .items_baseline()
                    .gap(zpx(7.))
                    .child(
                        div()
                            .text_size(FONT_ROW_TITLE)
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(FONT_LABEL)
                            .text_color(theme.muted_foreground)
                            .child(count.to_string()),
                    ),
            )
            .child(div().flex_1())
            .child(h_flex().flex_shrink_0().gap(BAR_BTN_GAP).children(buttons));
        let bar_top = self.filter_panel.bar_top.clone();
        v_flex()
            .relative()
            .w_full()
            .flex_shrink_0()
            // 记下筛选栏顶在窗口里的位置:面板顶钉在它下面 40,最高只到窗口底
            .child(
                gpui::canvas(
                    move |bounds, _, _| bar_top.set(bounds.top()),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(title_row)
            .children(tag_row)
            .into_any_element()
    }

    /// 面板最高能有多高:面板顶钉在筛选栏下 40,高度最多到窗口底留 4(Positioner 的边距)
    pub(super) fn filter_panel_room(&self, window: &Window) -> Pixels {
        window.viewport_size().height - self.filter_panel.bar_top.get() - zpx(PANEL_TOP) - px(4.)
    }

    /// 筛选钮与它打开的面板。`shift`:面板右缘从筛选钮右缘往右挪多少(挪过它右边的钮)
    fn filter_panel_button(
        &self,
        page: BarPage,
        filtered: bool,
        shift: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let entity = cx.entity();
        let on_open = entity.clone();
        let input = self.filter_panel.input.clone();
        let ids = page.ids();
        bar_panel(&ids, filtered, shift, PANEL_W.get(), SPACE_SM, theme)
            .on_open_change(move |open, window, cx| {
                if !*open {
                    return;
                }
                let input = input.clone();
                on_open.update(cx, |this, cx| {
                    this.filter_panel.query.clear();
                    let tab = this.filter_panel.tabs[page.slot()];
                    input.update(cx, |st, cx| {
                        st.set_value("", window, cx);
                        st.set_placeholder(placeholder(tab), window, cx);
                    });
                    cx.notify();
                });
                window.defer(cx, move |window, cx| {
                    input.update(cx, |st, cx| st.focus(window, cx));
                });
            })
            .content(move |_, window, cx| {
                let popover = cx.entity();
                let this = entity.read(cx);
                // 面板顶钉在筛选栏下 40,高度最多到窗口底留 4(Positioner 的边距);放不下就让行区
                // 滚动,别让 Positioner 把整块往上推
                let room = this.filter_panel_room(window);
                this.render_filter_panel(page, &entity, &popover, PANEL_MAX_H.get().min(room), cx)
            })
            .into_any_element()
    }

    fn set_filter_panel_tab(
        &mut self,
        page: BarPage,
        tab: FilterKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slot = &mut self.filter_panel.tabs[page.slot()];
        if *slot == tab {
            return;
        }
        *slot = tab;
        self.filter_panel.query.clear();
        self.filter_panel.input.update(cx, |st, cx| {
            st.set_value("", window, cx);
            st.set_placeholder(placeholder(tab), window, cx);
            st.focus(window, cx);
        });
        cx.notify();
    }

    /// 面板:两段切换、查找框、这一页的行(查找只过滤当前页)
    fn render_filter_panel(
        &self,
        page: BarPage,
        entity: &Entity<Self>,
        popover: &Entity<gpui_component::popover::PopoverState>,
        max_h: Pixels,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let tab = self.filter_panel.tabs[page.slot()];
        let tags = self.filter_tags(page, cx);
        let segment = |kind: FilterKind, label: &'static str| {
            // 这一页有选中项:段名后面一个小圆点
            let dot = tags.iter().any(|tag| tag.kind == kind);
            let entity = entity.clone();
            panel_segment(
                match kind {
                    FilterKind::Project => "filter-tab-projects",
                    FilterKind::Agent => "filter-tab-agents",
                },
                label.into(),
                tab == kind,
                dot,
                FONT_CAPTION.get(),
                cx,
            )
            .on_click(move |_, window, cx| {
                entity.update(cx, |this, cx| {
                    this.set_filter_panel_tab(page, kind, window, cx)
                });
            })
        };
        // 行多到超过面板最高时只让行区滚动:切换条和查找框不跟着被压扁
        let tabs = segment_track(cx)
            .mx(SPACE_SM)
            .mb(SPACE_SM)
            .child(segment(FilterKind::Project, t("Projects")))
            .child(segment(FilterKind::Agent, t("Agents")));
        let search = panel_search(&self.filter_panel.input, cx)
            .mx(SPACE_SM)
            .mb(zpx(6.));
        let query = self.filter_panel.query.to_lowercase();
        let sections: Vec<Vec<FilterOption>> = self
            .filter_options(page, tab, cx)
            .into_iter()
            .map(|section| {
                section
                    .into_iter()
                    .filter(|o| query.is_empty() || o.label.to_lowercase().contains(&query))
                    .collect::<Vec<_>>()
            })
            .filter(|section| !section.is_empty())
            .collect();
        let rows: AnyElement = if sections.is_empty() {
            no_matches(cx)
        } else {
            let mut col = v_flex();
            let mut ix = 0;
            for (section_ix, section) in sections.into_iter().enumerate() {
                if section_ix > 0 {
                    // 节与节之间:1px 细线,上下各留 4
                    col = col.child(
                        div()
                            .flex_shrink_0()
                            .mx(zpx(6.))
                            .my(SPACE_XS)
                            .h(px(1.))
                            .bg(theme.border),
                    );
                }
                for option in section {
                    col = col.child(panel_row(ix, option, entity, Some(popover), cx));
                    ix += 1;
                }
            }
            col.into_any_element()
        };
        v_flex()
            .w_full()
            // 外框的上下内边距与 1px 描边不算在内容里
            .max_h(max_h - SPACE_SM * 2. - px(2.))
            .child(tabs)
            .child(search)
            .child(
                div()
                    .id("filter-panel-rows")
                    .flex_shrink(1.)
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(rows),
            )
            .into_any_element()
    }

    // ---- 会话页 ----

    /// 会话页的筛选栏:Sessions + 根会话数(筛选、收藏开关之后),筛选右边是收藏与排序
    pub(super) fn render_session_filters(&self, cx: &Context<Self>) -> AnyElement {
        self.render_filter_bar(
            BarPage::Sessions,
            t("Sessions"),
            self.total_sessions,
            vec![self.starred_button(cx), self.session_list_menu(cx)],
            cx,
        )
    }

    /// 会话页的标签:项目在前、agent 在后(两维可以同时选)
    fn session_filter_tags(&self, cx: &App) -> Vec<FilterTag> {
        let dark = cx.theme().mode.is_dark();
        let mut tags = Vec::new();
        if let Some(path) = &self.selected_project {
            tags.push(FilterTag {
                kind: FilterKind::Project,
                lead: folder_icon(TAG_ICON.get(), cx),
                label: self.session_project_label(path),
                shrinks: true,
                on_remove: Rc::new(|this, cx| this.set_session_project(None, cx)),
            });
        }
        if let Some(agent) = self.selected_agent {
            tags.push(FilterTag {
                kind: FilterKind::Agent,
                lead: brand_img(agent, TAG_BRAND, dark).into_any_element(),
                label: agent.display_name().into(),
                shrinks: false,
                on_remove: Rc::new(|this, cx| this.set_session_agent(None, cx)),
            });
        }
        tags
    }

    /// 项目在筛选里显示的名字:没归属的一组(路径为空)叫 Unknown project;不在列表里的
    /// (刚被清掉)取路径最后一段
    fn session_project_label(&self, path: &str) -> SharedString {
        let name = self
            .projects
            .iter()
            .find(|p| p.path == path)
            .map(|p| p.name.as_str());
        project_label(path, name)
    }

    /// 收藏开关:开着是实心黄星
    fn starred_button(&self, cx: &Context<Self>) -> AnyElement {
        let on = self.favorite_only && !self.cleanup.open;
        let tip: SharedString = if self.starred_count > 0 {
            format!("{} · {}", t("Starred"), self.starred_count).into()
        } else {
            t("Starred").into()
        };
        bar_button("filter-starred", false, cx)
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(cx.listener(|this, _, _window, cx| {
                let on = !(this.favorite_only && !this.cleanup.open);
                this.leave_cleanup(cx);
                this.favorite_only = on;
                this.page = Page::Sessions;
                this.refresh(cx);
            }))
            .child(if on {
                icon("icons/star-filled.svg")
                    .with_size(BAR_ICON)
                    .text_color(rgb(crate::theme::STAR_YELLOW))
            } else {
                icon("icons/star.svg").with_size(BAR_ICON)
            })
            .into_any_element()
    }

    /// Projects 页:与改版前的项目菜单同一批、同一顺序(最近活动的三个在前,其余按名字),
    /// 不再有 All projects 一行。点已选中的那一行 = 取消项目筛选
    fn session_project_options(&self, cx: &App) -> Vec<FilterOption> {
        let option = |p: &ProjectInfo| {
            let active = self.selected_project.as_deref() == Some(p.path.as_str());
            let path = p.path.clone();
            FilterOption {
                lead: folder_icon(ROW_ICON.get(), cx),
                // 行就是 `p` 本身:直接用它的名字,不再按路径回列表里找一遍
                label: project_label(&p.path, Some(&p.name)),
                tip: Some(p.path.clone().into()),
                count: Some(p.session_count),
                active,
                on_pick: Rc::new(move |this: &mut Self, cx: &mut Context<Self>| {
                    this.set_session_project((!active).then(|| path.clone()), cx)
                }),
            }
        };
        project_order(&self.projects)
            .into_iter()
            .map(option)
            .collect()
    }

    /// Agents 页:只列有会话的,按显示名字母序(不分大小写)
    fn session_agent_options(&self, cx: &App) -> Vec<FilterOption> {
        let dark = cx.theme().mode.is_dark();
        agent_order(&self.agent_counts)
            .into_iter()
            .map(|(agent, count)| {
                let active = self.selected_agent == Some(agent);
                FilterOption {
                    lead: brand_img(agent, ROW_ICON, dark).into_any_element(),
                    label: agent.display_name().into(),
                    tip: None,
                    count: Some(count),
                    active,
                    on_pick: Rc::new(move |this: &mut Self, cx: &mut Context<Self>| {
                        this.set_session_agent((!active).then_some(agent), cx)
                    }),
                }
            })
            .collect()
    }
}

/// 标签行(有标签才有,内边距 0 20 6、间距 6)。`overflow`:放不下时收在末尾的 "+N"(清理页)
pub(super) fn filter_tag_row(
    ids: &BarIds,
    tags: Vec<FilterTag>,
    overflow: Option<AnyElement>,
    cx: &Context<Workbench>,
) -> Option<AnyElement> {
    if tags.is_empty() && overflow.is_none() {
        return None;
    }
    Some(
        h_flex()
            .w_full()
            .min_w_0()
            .px(TAG_ROW_PAD_X)
            .pb(zpx(6.))
            .gap(TAG_ROW_GAP)
            .overflow_hidden()
            .children(
                tags.into_iter()
                    .enumerate()
                    .map(|(ix, tag)| filter_tag(ids, ix, tag, cx)),
            )
            .children(overflow)
            .into_any_element(),
    )
}

/// 项目在筛选、空白页里显示的名字:没归属的一组(路径为空)叫 Unknown project;有名字用名字,
/// 没有(或项目已不在列表里)取路径最后一段
pub(super) fn project_label(path: &str, name: Option<&str>) -> SharedString {
    if path.is_empty() {
        return t("Unknown project").into();
    }
    match name.filter(|name| !name.is_empty()) {
        Some(name) => name.to_string().into(),
        None => super::shell::project_name_of(path).into(),
    }
}

/// 面板里查不到东西时的一句 "No matches"(12 muted,左右 16)
pub(super) fn no_matches(cx: &App) -> AnyElement {
    div()
        .px(zpx(16.))
        .py(SPACE_SM)
        .text_size(FONT_CAPTION)
        .text_color(cx.theme().muted_foreground)
        .child(t("No matches"))
        .into_any_element()
}

/// 标签的外形(高 22、圆角 11、左 8 右 7、`list_active` 底、11.5 正文色):"+N" 也用
pub(super) fn tag_shell(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(TAG_H)
        .pl(TAG_PAD_L)
        .pr(TAG_PAD_R)
        .gap(TAG_GAP)
        .rounded(TAG_H * 0.5)
        .bg(theme.list_active)
        .text_size(TAG_FONT)
        .text_color(theme.foreground)
        .cursor_pointer()
}

/// 标签的估算宽度(清理页按它决定放几颗、其余收成 "+N"):左右内边距、前导图标、名字、叉、间距。
/// 前导图标一律按品牌图的 13 算(文件夹是 12,多估 1 宁可早收)
pub(super) fn tag_width(label: &str, has_lead: bool, window: &Window) -> Pixels {
    let text = text_width(label, TAG_FONT.get(), window);
    let lead = if has_lead {
        TAG_BRAND + TAG_GAP
    } else {
        Pixels::ZERO
    };
    TAG_PAD_L.get() + lead + text + TAG_GAP + TAG_CLOSE + TAG_PAD_R
}

/// 末尾 "+N" 那颗的估算宽度(只有文字,没有图标和叉)
pub(super) fn more_tag_width(n: usize, window: &Window) -> Pixels {
    TAG_PAD_L.get() + text_width(&format!("+{n}"), TAG_FONT.get(), window) + TAG_PAD_R
}

/// 一段文字按当前字体排出来多宽
pub(super) fn text_width(text: &str, size: Pixels, window: &Window) -> Pixels {
    let run = window.text_style().to_run(text.len());
    window
        .text_system()
        .shape_line(text.to_string().into(), size, &[run], None)
        .width
}

/// 分段切换的轨道:内边距 2、圆角 8、共用那对颜色的轨道色(外边距由调用方给)
pub(super) fn segment_track(cx: &App) -> Div {
    let accents = crate::theme::accents(cx.theme().mode.is_dark());
    h_flex()
        .flex_shrink_0()
        .p(zpx(2.))
        .rounded(SPACE_SM)
        .bg(accents.segment_track)
}

/// 轨道里的一段(等宽、高 24、圆角 6):选中 = `segment_on` 底、正文色 medium、浅色下极轻阴影;
/// 未选中 = muted,悬停正文色。`dot`:段名后隔 5 一个 5px 实心点
pub(super) fn panel_segment(
    id: impl Into<ElementId>,
    label: SharedString,
    on: bool,
    dot: bool,
    size: Pixels,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let dark = theme.mode.is_dark();
    let accents = crate::theme::accents(dark);
    h_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(zpx(24.))
        .justify_center()
        .gap(zpx(5.))
        .rounded(RADIUS_BUTTON)
        .text_size(size)
        .when(on, |s| {
            s.bg(accents.segment_on)
                .text_color(theme.foreground)
                .font_medium()
                .when(!dark, |s| s.shadow(super::header::segment_on_shadow()))
        })
        .when(!on, |s| {
            s.cursor_pointer()
                .text_color(theme.muted_foreground)
                .hover(|s| s.text_color(theme.foreground))
        })
        .child(label)
        .when(dot, |s| {
            s.child(
                div()
                    .flex_shrink_0()
                    .size(zpx(5.))
                    .rounded_full()
                    .bg(theme.foreground),
            )
        })
}

/// 面板里的查找框:高 28、`accents.field` 底、`field_border` 边、13px 放大镜(外边距由调用方给)
pub(super) fn panel_search(input: &Entity<InputState>, cx: &App) -> Div {
    let theme = cx.theme();
    let accents = crate::theme::accents(theme.mode.is_dark());
    h_flex()
        .flex_shrink_0()
        .h(zpx(28.))
        .px(SPACE_SM)
        .gap(ICON_TEXT_GAP)
        .rounded(RADIUS_BUTTON)
        .bg(accents.field)
        .border_1()
        .border_color(accents.field_border)
        .text_size(FONT_CAPTION)
        .child(
            icon("icons/search.svg")
                .with_size(zpx(13.))
                .text_color(theme.muted_foreground),
        )
        .child(
            div().flex_1().min_w_0().child(
                Input::new(input)
                    .with_size(gpui_component::Size::Small)
                    .p_0()
                    .appearance(false),
            ),
        )
}

/// 一颗标签:图标 + 名字 + 叉,点叉或整颗都去掉这一项筛选。放不下时只收窄 `shrinks` 的(项目,
/// 名字截断);agent 这类名字短的保持原宽——按宽度一起收时,窄栏里长项目名会把 agent 挤成 "Clau…"
fn filter_tag(ids: &BarIds, ix: usize, tag: FilterTag, cx: &Context<Workbench>) -> AnyElement {
    let theme = cx.theme();
    let remove = tag.on_remove;
    tag_shell((ids.tag, ix), cx)
        .when(tag.shrinks, |el| el.flex_shrink(1.).min_w_0())
        .on_click(cx.listener(move |this, _, _window, cx| remove(this, cx)))
        .child(div().flex_shrink_0().flex().child(tag.lead))
        .child(
            div()
                .min_w_0()
                .truncated_text(tag.label, TAG_FONT, super::shell::LIST_WIDTH),
        )
        .child(
            div().id((ids.tag_x, ix)).flex_shrink_0().flex().child(
                icon("icons/close.svg")
                    .with_size(TAG_CLOSE)
                    .text_color(theme.muted_foreground),
            ),
        )
        .into_any_element()
}

/// 面板的一行(清理页的 Sources 也用):图标、名字(截断)、靠右的数量、对勾位;选中与悬停同一个底(浅色列表悬停色,
/// 深色比面板亮一档)
pub(super) fn panel_row(
    ix: usize,
    option: FilterOption,
    entity: &Entity<Workbench>,
    popover: Option<&Entity<gpui_component::popover::PopoverState>>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    // 面板底就是阅读区底色:悬停 / 选中用阅读区上的悬停灰
    let row_bg = crate::theme::reader_hover(theme);
    let pick = option.on_pick.clone();
    let entity = entity.clone();
    let popover = popover.cloned();
    h_flex()
        .id(("filter-option", ix))
        .h(PANEL_ROW_H)
        .flex_shrink_0()
        .mx(zpx(6.))
        .px(zpx(10.))
        .gap(SPACE_SM)
        .rounded(RADIUS_BUTTON)
        .text_size(PANEL_ROW_FONT)
        .text_color(theme.foreground)
        .cursor_pointer()
        .when(option.active, |row| row.bg(row_bg))
        .hover(move |s| s.bg(row_bg))
        .when_some(option.tip, |row, tip| {
            row.tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
        })
        .on_click(move |_, window, cx| {
            entity.update(cx, |this, cx| pick(this, cx));
            // 单选的面板点了就关;多选的(清理页的 Sources)不给 popover,留着接着选
            if let Some(popover) = &popover {
                popover.update(cx, |state, cx| state.dismiss(window, cx));
            }
        })
        .child(div().flex_shrink_0().flex().child(option.lead))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncated_text(option.label, PANEL_ROW_FONT, PANEL_W),
        )
        .when_some(option.count, |row, count| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_size(FONT_LABEL)
                    .text_color(theme.muted_foreground)
                    .child(count.to_string()),
            )
        })
        .child(
            div()
                .w(zpx(14.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .when(option.active, |slot| {
                    slot.child(
                        icon("icons/check-bold.svg")
                            .with_size(zpx(13.))
                            .text_color(theme.foreground),
                    )
                }),
        )
        .into_any_element()
}

/// Projects 页的顺序:最近有活动的三个在前(`list_projects` 已按活动倒序),其余按名字(不分
/// 大小写)。与改版前项目菜单的 Recent / All 两节同序,只是不再写小节名
fn project_order(projects: &[ProjectInfo]) -> Vec<&ProjectInfo> {
    let mut rest: Vec<&ProjectInfo> = projects.iter().skip(3).collect();
    rest.sort_by_cached_key(|p| p.name.to_lowercase());
    projects.iter().take(3).chain(rest).collect()
}

/// Agents 页的顺序:只要有会话的,按显示名字母序(不分大小写;用户 2026-12-17 定)
pub(super) fn agent_order(counts: &[(AgentId, i64)]) -> Vec<(AgentId, i64)> {
    let mut agents: Vec<(AgentId, i64)> = counts.iter().copied().filter(|&(_, n)| n > 0).collect();
    agents.sort_by_cached_key(|&(a, _)| a.display_name().to_lowercase());
    agents
}

/// 筛选钮与它的面板外框(三页的筛选面板与清理页的筛选面板共用):Popover 按触发钮右缘挂,用相对
/// 定位往右挪 `shift`,让面板右缘对齐最右那颗钮的右缘(列表栏右缘内缩 12;margin 挪不动:
/// Positioner 按子元素外框量尺寸。窗口边缘的夹取按挪之前的位置算,面板在列表栏里,右边离窗口边
/// 还远),往下挪到上缘离标题行顶 40。宽度给外框(连 1px 描边),阅读区底色、圆角 10、上下 `pad_y`。
/// 调用方接 `.on_open_change(..)`、`.content(..)`(清理页还有 `.open(..)`)
pub(super) fn bar_panel(
    ids: &BarIds,
    filtered: bool,
    shift: Pixels,
    width: Pixels,
    pad_y: Zpx,
    theme: &gpui_component::Theme,
) -> Popover {
    Popover::new(ids.panel)
        .anchor(Anchor::TopRight)
        .trigger(FilterTrigger {
            id: ids.trigger,
            filtered,
            open: false,
        })
        .left(shift)
        .top(zpx(PANEL_TOP - BAR_BTN_BOTTOM))
        .w(width)
        .p_0()
        .py(pad_y)
        .bg(theme.background)
        .rounded(zpx(10.))
}

/// 排序钮(会话页与清理页共用):与 `bar_button` 同尺寸、同悬停,但它是带下拉菜单的 gpui-component
/// Button;提示写"按 {字段} · {升 / 降序}"。调用方接 `.dropdown_menu(..)`
pub(super) fn sort_button(
    id: &'static str,
    field: &'static str,
    ascending: bool,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(theme.transparent)
                .foreground(theme.muted_foreground)
                .hover(theme.sidebar)
                .active(theme.list_active),
        )
        .size(BAR_BTN)
        .p_0()
        .rounded(RADIUS_BUTTON)
        .icon(icon("icons/arrow-up-down.svg").with_size(BAR_ICON))
        .tooltip(crate::tf!(
            "Sort by {} · {}",
            field,
            if ascending {
                t("Ascending")
            } else {
                t("Descending")
            }
        ))
}

/// 筛选栏右端的一颗图标钮:26×26、无边框、悬停用列表悬停色;`on` 时列表选中色底、正文色图标
pub(super) fn bar_button(id: &'static str, on: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.sidebar;
    div()
        .id(id)
        .relative()
        .size(BAR_BTN)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(RADIUS_BUTTON)
        .cursor_pointer()
        .when(on, |el| {
            el.bg(theme.list_active).text_color(theme.foreground)
        })
        // 悬停只换底、不换图标色:与排序钮(gpui-component Button,悬停改不了字色)一致
        .when(!on, |el| {
            el.text_color(theme.muted_foreground)
                .hover(move |s| s.bg(hover))
        })
}

/// 筛选钮(Popover 的触发器要 `Selectable`:面板开着时 Popover 把它标成选中)。有筛选或面板
/// 开着都是选中样子;有筛选时右上角另加一个实心小圆点
#[derive(IntoElement)]
struct FilterTrigger {
    id: &'static str,
    filtered: bool,
    open: bool,
}

impl Selectable for FilterTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for FilterTrigger {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let dot = theme.foreground;
        bar_button(self.id, self.filtered || self.open, cx)
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new(t("Filter")).build(window, cx)
            })
            .child(icon("icons/list-filter.svg").with_size(BAR_ICON))
            .when(self.filtered, |el| {
                el.child(
                    div()
                        .absolute()
                        // 距上、右各 3(规格是 4,贴着图标最上面那条线的右端;用户 2026-12-19 改 3)
                        .top(zpx(3.))
                        .right(zpx(3.))
                        .size(zpx(5.))
                        .rounded_full()
                        .bg(dot),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{agent_order, project_order};
    use wake_core::models::{AgentId, ProjectInfo};

    fn project(name: &str, active: i64) -> ProjectInfo {
        ProjectInfo {
            path: format!("/src/{name}"),
            name: name.to_string(),
            session_count: 1,
            last_active: active,
        }
    }

    #[test]
    fn projects_keep_recent_three_then_names() {
        // list_projects 给的是按活动倒序
        let projects = vec![
            project("zeta", 9),
            project("beta", 8),
            project("Mu", 7),
            project("delta", 6),
            project("Alpha", 5),
            project("gamma", 4),
        ];
        let names: Vec<&str> = project_order(&projects)
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["zeta", "beta", "Mu", "Alpha", "delta", "gamma"]);
    }

    #[test]
    fn agents_without_sessions_drop_out_and_the_rest_sort_by_name() {
        let counts = vec![
            (AgentId::Codex, 4),
            (AgentId::ClaudeCode, 2),
            (AgentId::Cursor, 0),
            (AgentId::Antigravity, 1),
        ];
        let order: Vec<AgentId> = agent_order(&counts).into_iter().map(|(a, _)| a).collect();
        assert_eq!(
            order,
            [AgentId::Antigravity, AgentId::ClaudeCode, AgentId::Codex]
        );
    }
}
