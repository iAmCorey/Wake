//! 清理页的筛选面板(2026-12-19 用户定,稿子 app-ui/pages-mock/cleanup-filter.png):挂在 Filter 钮下、
//! 右缘与 Sort 钮对齐,样式与三页共用的筛选面板一致——两组日期五段切换、Exclude 三颗开关胶囊、
//! Sources(Agents / Projects 两段 + 查找框 + 多选行)、底部 Clear / Done。点一下就生效(与改版前
//! 同),Done 只是关面板
use super::*;
use crate::workbench::filter_bar::{
    self, panel_row, panel_search, panel_segment, segment_track, FilterKind, FilterOption, BAR_BTN,
    BAR_BTN_GAP, ROW_ICON,
};
use std::collections::BTreeSet;

/// 面板宽 330;列表栏窄到放不下(312 窄栏)时收窄,左缘不越出列表栏(不盖窄栏)
const FILTER_WIDTH: Zpx = Zpx(330.);
/// 面板左缘离列表栏左边至少留这么多
const FILTER_MARGIN: Zpx = Zpx(8.);
/// 面板里非行的内容(小标题、切换条、胶囊、查找框)的左右缩进
const FILTER_INSET: Zpx = Zpx(16.);

fn source_choices(
    inventory: &CleanupInventory,
    options: &CleanupOptions,
) -> (BTreeSet<AgentId>, Vec<(String, String)>) {
    // Sidebar counts omit archived sessions. Choices must cover the entire
    // cleanup inventory, including unavailable entries and currently hidden rows.
    let mut roots: Vec<_> = inventory
        .candidates
        .iter()
        .map(|candidate| (&candidate.root, candidate.updated_at))
        .chain(
            inventory
                .unavailable
                .iter()
                .map(|item| (&item.session, item.updated_at())),
        )
        .collect();
    roots.sort_by(|(a, a_time), (b, b_time)| b_time.cmp(a_time).then_with(|| a.key.cmp(&b.key)));
    let mut agents = options.agents.clone();
    let mut projects = Vec::new();
    let mut paths = HashSet::new();
    for (session, _) in roots {
        agents.insert(session.agent);
        if paths.insert(session.project_path.clone()) {
            projects.push((session.project_path.clone(), session.project_name.clone()));
        }
    }
    // A selected source may disappear after a refresh; keep it removable.
    for path in &options.projects {
        if paths.insert(path.clone()) {
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path)
                .to_string();
            projects.push((path.clone(), name));
        }
    }
    (agents, projects)
}

fn has_filters(options: &CleanupOptions) -> bool {
    options.created_days > 0
        || options.updated_days > 0
        || !options.agents.is_empty()
        || !options.projects.is_empty()
        || options.exclude_starred
        || options.exclude_pinned
        || options.only_cleanable
}

/// 各 agent、各项目在清理清单里有几条(可清理的与不可用的都算,与 Sources 的选项同一批)
/// 面板开着时每帧都算:项目路径借用清单里的,不逐条复制
fn source_counts(inventory: &CleanupInventory) -> (HashMap<AgentId, i64>, HashMap<&str, i64>) {
    let mut agents = HashMap::new();
    let mut projects = HashMap::new();
    let roots = inventory
        .candidates
        .iter()
        .map(|c| &c.root)
        .chain(inventory.unavailable.iter().map(|u| &u.session));
    for session in roots {
        *agents.entry(session.agent).or_insert(0) += 1;
        *projects.entry(session.project_path.as_str()).or_insert(0) += 1;
    }
    (agents, projects)
}

/// 面板里一组的小标题:12 medium muted
fn filter_label(text: &'static str, cx: &App) -> Div {
    div()
        .px(FILTER_INSET)
        .mb(zpx(6.))
        .text_size(FONT_CAPTION)
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// Exclude 的一颗开关胶囊(高 24、圆角 12):关 = 悬停灰底 muted 字,开 = 中性深色实底反色字
fn toggle_pill(
    entity: &Entity<Workbench>,
    id: &'static str,
    label: &'static str,
    tip: &'static str,
    on: bool,
    change: fn(&mut CleanupOptions, bool),
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let accents = crate::theme::accents(theme.mode.is_dark());
    let entity = entity.clone();
    let muted = theme.muted_foreground;
    let fg = theme.foreground;
    div()
        .id(id)
        .flex_shrink_0()
        .h(zpx(24.))
        .px(zpx(11.))
        .flex()
        .items_center()
        .rounded(zpx(12.))
        .text_size(FONT_CAPTION)
        .cursor_pointer()
        .when(on, |pill| pill.bg(accents.ink).text_color(accents.on_ink))
        .when(!on, |pill| {
            pill.bg(crate::theme::reader_hover(theme))
                .text_color(muted)
                .hover(move |s| s.text_color(fg))
        })
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
        .on_click(move |_, _, cx| {
            entity.update(cx, |this, cx| {
                change(&mut this.cleanup.options, !on);
                this.apply_cleanup_options(true, cx);
            })
        })
        .child(label)
        .into_any_element()
}

impl Workbench {
    /// 打开面板前:查找框清空(没有就建一个),占位按 Sources 停的那一页
    pub(super) fn prepare_cleanup_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = filter_bar::placeholder(self.cleanup.filter_tab);
        if let Some(input) = &self.cleanup.filter_input {
            input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.set_placeholder(placeholder, window, cx);
            });
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            cx.subscribe_in(&input, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.cleanup.filter_query = input.read(cx).value().trim().to_lowercase();
                    this.cleanup.filter_scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            })
            .detach();
            self.cleanup.filter_input = Some(input);
        }
        self.cleanup.filter_query.clear();
        self.cleanup.filter_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn set_cleanup_source_tab(
        &mut self,
        tab: FilterKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cleanup.filter_tab == tab {
            return;
        }
        self.cleanup.filter_tab = tab;
        self.prepare_cleanup_filter(window, cx);
    }

    /// 一组日期的五段切换(轨道与选中段用共用那对颜色,段高 24、11.5px,五段等宽、文字居中;
    /// 文案是短写法 Any / 30 days / … / 1 year)
    fn cleanup_date_filter(entity: &Entity<Self>, field: TimeField, cx: &App) -> AnyElement {
        let options = &entity.read(cx).cleanup.options;
        let (id, selected) = match field {
            TimeField::Created => ("cleanup-created-age", options.created_days),
            TimeField::Updated => ("cleanup-updated-age", options.updated_days),
        };
        v_flex()
            .child(filter_label(age_heading(field), cx))
            .child(
                segment_track(cx).mx(FILTER_INSET).children(
                    [0, 30, 90, 180, 365]
                        .into_iter()
                        .enumerate()
                        .map(|(i, value)| {
                            let entity = entity.clone();
                            let on = selected == value;
                            panel_segment(
                                (id, i),
                                age_label(value).into(),
                                on,
                                false,
                                zpx(11.5),
                                cx,
                            )
                            // 等宽(共用段的 flex_1),段内不另留左右空:窄栏里五段各约 51 宽
                            .on_click(move |_, _, cx| {
                                if on {
                                    return;
                                }
                                entity.update(cx, |this, cx| {
                                    match field {
                                        TimeField::Created => {
                                            this.cleanup.options.created_days = value
                                        }
                                        TimeField::Updated => {
                                            this.cleanup.options.updated_days = value
                                        }
                                    }
                                    this.apply_cleanup_options(true, cx);
                                })
                            })
                        }),
                ),
            )
            .into_any_element()
    }

    /// Sources:Agents / Projects 两段(有选中时段名后写 "· N")、查找框、多选行(与共用筛选面板的
    /// 行同款,点了不关面板)
    fn cleanup_filter_sources(entity: &Entity<Self>, cx: &App) -> AnyElement {
        let this = entity.read(cx);
        let options = &this.cleanup.options;
        let tab = this.cleanup.filter_tab;
        let query = &this.cleanup.filter_query;
        let dark = cx.theme().mode.is_dark();
        let (available_agents, available_projects) =
            source_choices(&this.cleanup.inventory, options);
        let (agent_counts, project_counts) = source_counts(&this.cleanup.inventory);
        let segment = |kind: FilterKind, label: &'static str, n: usize| {
            let entity = entity.clone();
            let text: SharedString = if n > 0 {
                format!("{label} · {n}").into()
            } else {
                label.into()
            };
            panel_segment(
                match kind {
                    FilterKind::Agent => "cleanup-sources-agents",
                    FilterKind::Project => "cleanup-sources-projects",
                },
                text,
                tab == kind,
                false,
                FONT_CAPTION.get(),
                cx,
            )
            .on_click(move |_, window, cx| {
                entity.update(cx, |this, cx| this.set_cleanup_source_tab(kind, window, cx))
            })
        };
        let rows: Vec<FilterOption> = match tab {
            FilterKind::Agent => {
                let mut agents: Vec<AgentId> = available_agents.into_iter().collect();
                agents.sort_by_cached_key(|a| a.display_name().to_lowercase());
                agents
                    .into_iter()
                    .filter(|a| query.is_empty() || a.display_name().to_lowercase().contains(query))
                    .map(|agent| {
                        let active = options.agents.contains(&agent);
                        FilterOption {
                            lead: brand_img(agent, ROW_ICON, dark).into_any_element(),
                            label: agent.display_name().into(),
                            tip: None,
                            count: Some(agent_counts.get(&agent).copied().unwrap_or(0)),
                            active,
                            on_pick: Rc::new(move |this: &mut Self, cx: &mut Context<Self>| {
                                if active {
                                    this.cleanup.options.agents.remove(&agent);
                                } else {
                                    this.cleanup.options.agents.insert(agent);
                                }
                                this.apply_cleanup_options(true, cx);
                            }),
                        }
                    })
                    .collect()
            }
            FilterKind::Project => available_projects
                .into_iter()
                .filter(|(path, name)| {
                    query.is_empty()
                        || name.to_lowercase().contains(query)
                        || path.to_lowercase().contains(query)
                })
                .map(|(path, name)| {
                    let active = options.projects.contains(&path);
                    let count = project_counts.get(path.as_str()).copied().unwrap_or(0);
                    FilterOption {
                        lead: filter_bar::folder_icon(ROW_ICON.get(), cx),
                        label: name.into(),
                        tip: Some(path.clone().into()),
                        count: Some(count),
                        active,
                        on_pick: Rc::new(move |this: &mut Self, cx: &mut Context<Self>| {
                            if active {
                                this.cleanup.options.projects.remove(&path);
                            } else {
                                this.cleanup.options.projects.insert(path.clone());
                            }
                            this.apply_cleanup_options(true, cx);
                        }),
                    }
                })
                .collect(),
        };
        let list: AnyElement = if rows.is_empty() {
            filter_bar::no_matches(cx)
        } else {
            v_flex()
                .children(
                    rows.into_iter()
                        .enumerate()
                        .map(|(ix, option)| panel_row(ix, option, entity, None, cx)),
                )
                .into_any_element()
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(filter_label(t("Sources"), cx))
            .child(
                segment_track(cx)
                    .mx(FILTER_INSET)
                    .mb(SPACE_SM)
                    .child(segment(
                        FilterKind::Agent,
                        t("Agents"),
                        options.agents.len(),
                    ))
                    .child(segment(
                        FilterKind::Project,
                        t("Projects"),
                        options.projects.len(),
                    )),
            )
            .when_some(this.cleanup.filter_input.as_ref(), |col, input| {
                col.child(panel_search(input, cx).mx(FILTER_INSET).mb(zpx(6.)))
            })
            .child(
                div()
                    .id("cleanup-filter-sources")
                    .flex_shrink(1.)
                    // 空间紧(放大档 + 矮窗口)时行区跟着收、在区内滚;别设最小高度,否则会伸到底栏下面
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&this.cleanup.filter_scroll)
                    .child(list),
            )
            .into_any_element()
    }

    /// 面板宽:330,列表栏放不下时收窄到"列表栏宽 - 右缘内缩 12 - 左边留 8",左缘不越出列表栏
    fn cleanup_filter_width(&self) -> Pixels {
        let room = self.columns().1 - SPACE_MD.get() - FILTER_MARGIN.get();
        FILTER_WIDTH.get().min(room)
    }

    /// Filter 钮与它的面板(受控:标签行末尾的 "+N" 也能打开它)
    pub(super) fn cleanup_filter(&self, cx: &Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let on_open = entity.clone();
        let theme = cx.theme();
        let filtered = has_filters(&self.cleanup.options);
        // 右缘挪过 Sort 钮(一颗钮 + 间距),与它的右缘对齐
        filter_bar::bar_panel(
            &CLEANUP_BAR_IDS,
            filtered,
            BAR_BTN + BAR_BTN_GAP,
            self.cleanup_filter_width(),
            SPACE_MD,
            theme,
        )
        .open(self.cleanup.filter_open)
        .on_open_change(move |open, window, cx| {
            let open = *open;
            on_open.update(cx, |this, cx| {
                if open && this.cleanup.busy {
                    return;
                }
                if open {
                    this.prepare_cleanup_filter(window, cx);
                }
                this.cleanup.filter_open = open;
                cx.notify();
            });
        })
        .content(move |_, window, cx| {
            let popover = cx.entity();
            let this = entity.read(cx);
            let options = &this.cleanup.options;
            let room = this.filter_panel_room(window).min(zpx(560.));
            let clear_entity = entity.clone();
            let clearable = has_filters(options) || !this.cleanup.filter_query.is_empty();
            let muted = cx.theme().muted_foreground;
            let fg = cx.theme().foreground;
            let accents = crate::theme::accents(cx.theme().mode.is_dark());
            let footer = h_flex()
                .flex_shrink_0()
                .mt(SPACE_SM)
                .pt(SPACE_MD)
                .px(FILTER_INSET)
                .border_t_1()
                .border_color(cx.theme().border)
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id("cleanup-clear-filters")
                        .h(zpx(28.))
                        .flex()
                        .items_center()
                        .text_size(FONT_CAPTION)
                        .text_color(muted)
                        .when(!clearable, |b| b.opacity(0.5))
                        .when(clearable, |b| {
                            b.cursor_pointer()
                                .hover(move |s| s.text_color(fg))
                                .on_click(move |_, window, cx| {
                                    clear_entity.update(cx, |this, cx| {
                                        let o = &mut this.cleanup.options;
                                        o.created_days = 0;
                                        o.updated_days = 0;
                                        o.agents.clear();
                                        o.projects.clear();
                                        o.exclude_starred = false;
                                        o.exclude_pinned = false;
                                        o.only_cleanable = false;
                                        if let Some(input) = &this.cleanup.filter_input {
                                            input.update(cx, |input, cx| {
                                                input.set_value("", window, cx)
                                            });
                                        }
                                        this.cleanup.filter_query.clear();
                                        this.cleanup
                                            .filter_scroll
                                            .set_offset(point(px(0.), px(0.)));
                                        this.apply_cleanup_options(true, cx);
                                    })
                                })
                        })
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(t("Clear filters"))
                                .build(window, cx)
                        })
                        .child(t("Clear")),
                )
                .child(
                    div()
                        .id("cleanup-filter-done")
                        .h(zpx(28.))
                        .px(zpx(14.))
                        .flex()
                        .items_center()
                        .rounded(zpx(7.))
                        .bg(accents.ink)
                        .text_color(accents.on_ink)
                        .text_size(FONT_CAPTION)
                        .font_medium()
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.88))
                        .on_click(move |_, window, cx| {
                            popover.update(cx, |state, cx| state.dismiss(window, cx))
                        })
                        .child(t("Done")),
                );
            v_flex()
                .w_full()
                // 外框的上下内边距与 1px 描边不算在内容里
                .max_h(room - SPACE_MD * 2. - px(2.))
                .child(Self::cleanup_date_filter(&entity, TimeField::Updated, cx))
                .child(div().mt(SPACE_MD).child(Self::cleanup_date_filter(
                    &entity,
                    TimeField::Created,
                    cx,
                )))
                .child(
                    v_flex()
                        .mt(SPACE_MD)
                        .child(filter_label(t("Exclude"), cx))
                        .child(
                            h_flex()
                                .px(FILTER_INSET)
                                .gap(zpx(6.))
                                .flex_wrap()
                                .child(toggle_pill(
                                    &entity,
                                    "cleanup-exclude-starred",
                                    t("Starred"),
                                    t("Applies to the session and its nested sessions."),
                                    options.exclude_starred,
                                    |o, on| o.exclude_starred = on,
                                    cx,
                                ))
                                .child(toggle_pill(
                                    &entity,
                                    "cleanup-exclude-pinned",
                                    t("Pinned"),
                                    t("Applies to the session and its nested sessions."),
                                    options.exclude_pinned,
                                    |o, on| o.exclude_pinned = on,
                                    cx,
                                ))
                                .child(toggle_pill(
                                    &entity,
                                    "cleanup-exclude-unavailable",
                                    t("Unavailable"),
                                    t("Hide sessions that cannot be deleted."),
                                    options.only_cleanable,
                                    |o, on| o.only_cleanable = on,
                                    cx,
                                )),
                        ),
                )
                .child(
                    div()
                        .mt(SPACE_MD)
                        .flex()
                        .flex_col()
                        .flex_shrink(1.)
                        .min_h_0()
                        .child(Self::cleanup_filter_sources(&entity, cx)),
                )
                .child(footer)
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::source_choices;
    use std::collections::BTreeSet;
    use wake_core::{
        cleanup::{self, CleanupOptions},
        db::Store,
        models::{AgentId, SessionMeta},
    };

    #[test]
    fn sources_include_archived_unavailable_and_selected_missing_entries() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("index.db")).unwrap();
        for (agent, project, archived, updated_at) in [
            (AgentId::Codex, "archive-only", true, 100),
            (AgentId::ClaudeCode, "current", false, 200),
        ] {
            let meta = SessionMeta {
                key: format!("{}:{project}", agent.as_str()),
                id: project.into(),
                host: String::new(),
                agent,
                title: project.into(),
                project_path: format!("/synthetic/{project}"),
                project_name: project.into(),
                file_path: format!("/synthetic/{project}/session.jsonl"),
                created_at: 0,
                updated_at,
                message_count: 1,
                size_bytes: 0,
                git_branch: None,
                model: None,
                tokens_used: None,
                archived,
                source: None,
                spawned: false,
                favorite: false,
                pinned: false,
            };
            store.write_session(&meta, updated_at, &[]).unwrap();
        }
        // The old sidebar-based source omitted the archived agent and project.
        assert_eq!(store.agent_counts().unwrap().len(), 1);
        assert_eq!(store.list_projects(false).unwrap().len(), 1);
        let inventory = cleanup::inventory(&store, &[]).unwrap();
        assert_eq!(inventory.unavailable.len(), 2);
        let options = CleanupOptions {
            agents: BTreeSet::from([AgentId::Gemini]),
            projects: BTreeSet::from(["/synthetic/missing".into()]),
            only_cleanable: true,
            ..Default::default()
        };
        let (agents, projects) = source_choices(&inventory, &options);
        assert_eq!(
            agents,
            BTreeSet::from([AgentId::Codex, AgentId::ClaudeCode, AgentId::Gemini])
        );
        assert_eq!(
            projects,
            vec![
                ("/synthetic/current".into(), "current".into()),
                ("/synthetic/archive-only".into(), "archive-only".into()),
                ("/synthetic/missing".into(), "missing".into()),
            ]
        );
        // Clearing the selection keeps all real sources, even with unavailable
        // rows excluded. Options never determine which real sources are offered.
        let (_, projects) = source_choices(&inventory, &CleanupOptions::default());
        assert_eq!(projects.len(), 2);
    }
}
