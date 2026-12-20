//! Memory 页:agent 自己写下的记忆文档(Claude Code 的 auto-memory、Codex 的
//! memories)的只读浏览。侧栏底部入口,整页目的地——与 Insights 同形制:替换中栏与
//! 阅读区、与导航行互斥(`Workbench::page`)。左列按项目分组的文件列表,右侧阅读面
//! 渲染 Markdown。数据来自 memories 表(scanner 每轮扫描收尾刷新),正文阅读时先读
//! 磁盘、读不到用库里那份。只看不改:动作只有 Reveal 与 Copy path——写别家的记忆
//! 是别家的事(用户 2026-09-17 定:整页目的地、只读;MCP 面另有 wake_list_memories)

use super::*;
use wake_core::adapters::memory_body;
use wake_core::models::{
    MemoryCounts, MemoryDoc, MemoryFilter, MemoryGroup, MemoryScope, UserMemories,
};

/// 左列的一行:时间分组头(带该组第一份文档的下标,标签从它的时间算)或一份文档
#[derive(Clone, Copy)]
enum MemoryRow {
    Group(usize),
    Doc(usize),
}

/// 选中文档在后台读好的部分:正文(SharedString——TextView 每帧要一份,Arc 一拨就够),
/// 以及解析过的来源路径(SQLite 型的虚拟路径落到库文件本体——解析要 stat,不能在
/// render 里每帧做)
struct LoadedMemory {
    body: SharedString,
    source_path: String,
}

/// 侧栏导航的筛选(单选互斥,与会话侧栏同一模型:再点当前项回到 All)
#[derive(Debug, Clone, PartialEq, Eq)]
enum MemoryNav {
    All,
    /// 筛选面板 Projects 页的 User memory 行:只列用户记忆
    User,
    Agent(AgentId),
    /// 空串是没归属的一组(侧栏的 Unknown project 行)
    Project(String),
}

pub(super) struct MemoryState {
    /// 按更新时间倒序(GUI 自己排;store 给 MCP 的序是按项目、用户级最后);行里**不带
    /// 正文**(列表列给的是空串),选中时按 key 另取
    docs: Vec<MemoryDoc>,
    /// 组头 + 文档扁平成行,交 gpui::list 虚拟化——只画看得见的几行,行文案在画
    /// 的时候现算(译文与相对时间都不缓存,换语言不会留旧串)
    rows: Vec<MemoryRow>,
    list: gpui::ListState,
    loading: bool,
    selected: Option<String>,
    /// 选中后后台读,读到前是 None(转圈)
    loaded: Option<LoadedMemory>,
    /// 筛选面板的计数(User memory / Agents / Projects),与 docs 同一次
    /// 查询刷新
    counts: MemoryCounts,
    nav: MemoryNav,
    /// 筛选刚换过(进页归零、点了导航行):下一次重载必须查(扫描进行中也不按住)并把
    /// 列表拉回顶部、不恢复旧滚动位置
    scope_changed: bool,
    /// 进行中的列表/正文任务;新任务覆盖旧值即取消
    load_task: Option<Task<()>>,
    body_task: Option<Task<()>>,
    /// 页头 Refresh 起的记忆同步(只同步记忆,不重扫会话)进行中;期间再来的请求
    /// (Settings 改了 Memory locations)记 `sync_pending`,跑完补一次。任务本身 detach:
    /// 有 `syncing` 守着就不会重叠,不必再攥着句柄
    pub(super) syncing: bool,
    sync_pending: bool,
    /// ⌘K 打开的那一份:下一次重载落定后选中它、滚到它那一行
    reveal: Option<String>,
}

impl MemoryState {
    /// 换过缩放档位:行高按旧倍数量过,按比例重量(见 Workbench::sync_zoom)
    pub(super) fn remeasure(&self) {
        self.list.remeasure();
    }
}

impl Default for MemoryState {
    fn default() -> Self {
        Self {
            docs: Vec::new(),
            rows: Vec::new(),
            list: gpui::ListState::new(0, gpui::ListAlignment::Top, zpx(200.)),
            loading: false,
            selected: None,
            loaded: None,
            counts: MemoryCounts::default(),
            nav: MemoryNav::All,
            scope_changed: false,
            load_task: None,
            body_task: None,
            syncing: false,
            sync_pending: false,
            reveal: None,
        }
    }
}

impl Workbench {
    /// 用户记忆要不要置顶单列一组:侧栏选了 User memory 行时整页都是它,组头没意义、照时间分
    fn memory_pins_user(&self) -> bool {
        self.memory.nav != MemoryNav::User
    }

    /// 进 Memory 页时从"全部"开始
    pub(super) fn reset_memory_scope(&mut self) {
        self.memory.nav = MemoryNav::All;
        self.memory.scope_changed = true;
    }

    /// ⌘K 打开一条记忆命中:落到 Memory 页、清掉筛选(哪一份都列得出来),重载落定后选中它、
    /// 把它那一行滚到顶上(会话命中也是钉顶)
    pub(super) fn reveal_memory(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.memory.reveal = Some(key);
        if self.page == Page::Memory {
            self.set_memory_scope(MemoryNav::All, cx);
        } else {
            // 切页清筛选、重载(`show_page` → refresh → reload_memories)
            self.show_page(Page::Memory, window, cx);
        }
    }

    /// 侧栏导航行的唯一写入点(与会话侧栏的 set_scope 同形)
    fn set_memory_scope(&mut self, nav: MemoryNav, cx: &mut Context<Self>) {
        self.memory.nav = nav;
        self.memory.scope_changed = true;
        self.reload_memories(cx);
    }

    /// Memory 页页头的 Refresh:只同步记忆来源——读设置里当下的 Memory locations,不重扫
    /// 会话、不碰远程、不弹进度框;会话页的 Refresh 是整库重扫(用户 2026-09-22 定各刷
    /// 各的)。进行中侧栏状态行转圈 + 不定值进度条,跑完弹 "Memory refreshed"(会话那边是
    /// "Sessions refreshed")——同步只要几十毫秒,没有这两样就是"点了没反应"
    pub(super) fn refresh_memories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_memory_sync(
            Some((
                window.window_handle(),
                Notification::success(t("Memory refreshed")),
            )),
            cx,
        );
    }

    /// Settings → Memory locations 变更的收尾:同一条同步,不另弹通知(变更本身已提示)
    pub(super) fn sync_memories_quietly(&mut self, cx: &mut Context<Self>) {
        self.start_memory_sync(None, cx);
    }

    /// 扫描终态:扫描期间排队的记忆同步补上(`on_bg_event` 的终态分支调)
    pub(super) fn drain_pending_memory_sync(&mut self, cx: &mut Context<Self>) {
        if !self.memory.syncing && std::mem::take(&mut self.memory.sync_pending) {
            self.sync_memories_quietly(cx);
        }
    }

    /// 同步或扫描进行中都排队(`sync_pending`),跑完 / 扫描终态再补一次:扫描收尾的
    /// sync_memories 跑完到 UI 收到终态事件之间有空档,那时落库的 Memory locations 变更
    /// 会被漏掉(2026-09-22 review);按钮那时是禁用的,能撞上的只有 Settings 变更。
    /// 跑完重载列表并 notify,Settings 的 Memory locations 页据此重读计数;`done` 的通知
    /// 经窗口句柄投递——同步本身不依赖窗口,终态补跑那条路手里没有窗口
    fn start_memory_sync(
        &mut self,
        done: Option<(gpui::AnyWindowHandle, Notification)>,
        cx: &mut Context<Self>,
    ) {
        if self.memory.syncing || self.scan.scanning {
            self.memory.sync_pending = true;
            return;
        }
        self.memory.syncing = true;
        cx.notify();
        let adapters = self.adapters.clone();
        let store = self.store.clone();
        let lock = self.index_lock.clone();
        let task = cx.background_spawn(async move {
            let _lock = lock;
            wake_core::scanner::run_memory_sync(&adapters, &store)
        });
        cx.spawn(async move |this, cx| {
            task.await;
            this.update(cx, |this, cx| {
                this.memory.syncing = false;
                if std::mem::take(&mut this.memory.sync_pending) {
                    this.sync_memories_quietly(cx);
                }
                this.reload_memories(cx);
                cx.notify();
            })
            .ok();
            if let Some((window, note)) = done {
                cx.update_window(window, |_, window, cx| window.push_notification(note, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// refresh 顺带重载(与 reload_insights 同规矩):扫描进行中且已有数据就按住,
    /// 终态 Progress 补最后一次——**筛选刚换过除外**:这里也是侧栏导航的唯一落点,
    /// 按住就是点了没反应、标题换了列表没换(2026-09-21 review)。选中项还在就保留,
    /// 否则落到第一份
    pub(super) fn reload_memories(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Memory {
            return;
        }
        if self.scan.scanning && !self.memory.docs.is_empty() && !self.memory.scope_changed {
            return;
        }
        self.memory.loading = self.memory.docs.is_empty();
        let store = self.store.clone();
        // 侧栏的 "Unknown project" 行是 `Project("")`:筛的是没归属的一组,不是路径为空串
        // 的项目。项目行只列项目记忆——用户记忆有自己的 User memory 行(用户 2026-09-22
        // 定);MCP 问一个项目仍连用户记忆一起给(`UserMemories` 的默认值 Alongside)
        let filter = match &self.memory.nav {
            MemoryNav::All => MemoryFilter::default(),
            MemoryNav::User => MemoryFilter {
                user: UserMemories::Only,
                ..Default::default()
            },
            MemoryNav::Agent(agent) => MemoryFilter {
                agents: vec![*agent],
                ..Default::default()
            },
            MemoryNav::Project(path) => MemoryFilter {
                project_paths: if path.is_empty() {
                    Vec::new()
                } else {
                    vec![path.clone()]
                },
                unattributed: path.is_empty(),
                user: UserMemories::Excluded,
                ..Default::default()
            },
        };
        let task = cx.background_spawn(async move {
            let docs = store.list_memories(&filter)?;
            let counts = store.memory_counts()?;
            anyhow::Ok((docs, counts))
        });
        self.memory.load_task = Some(cx.spawn(async move |this, cx| {
            let loaded = task.await;
            this.update(cx, |this, cx| {
                // 读失败也收掉:留着的话,之后哪一次重载都会突然跳过去选中它
                let reveal = this.memory.reveal.take();
                if let Ok((mut docs, counts)) = loaded {
                    this.memory.counts = counts;
                    // 用户记忆对每个项目都成立、没有"发生时间"的意义,像会话列表的 Pinned
                    // 那样单独一组置顶;其余按更新时间倒序进时间桶
                    docs.sort_by(|a, b| {
                        (a.scope != MemoryScope::User)
                            .cmp(&(b.scope != MemoryScope::User))
                            .then_with(|| b.updated_at.cmp(&a.updated_at))
                            .then_with(|| a.key.cmp(&b.key))
                    });
                    let pin_user = this.memory_pins_user();
                    let rows = memory_rows(&docs, Local::now().date_naive(), pin_user);
                    // 重载来自每轮扫描,滚动位置要留住;筛选刚换过则回到顶部
                    replace_list_rows(
                        &this.memory.list,
                        this.memory.rows.len(),
                        rows.len(),
                        std::mem::take(&mut this.memory.scope_changed),
                    );
                    // 选中项:还在且没变就不动;正文被 agent 改过(时间或大小变了)
                    // 重读,否则新标题配旧正文;没了就落到第一份
                    let stamp = |docs: &[MemoryDoc], key: &str| {
                        docs.iter()
                            .find(|d| d.key == key)
                            .map(|d| (d.updated_at, d.size_bytes))
                    };
                    let selected = this.memory.selected.clone();
                    let before = selected
                        .as_deref()
                        .and_then(|k| stamp(&this.memory.docs, k));
                    let after = selected.as_deref().and_then(|k| stamp(&docs, k));
                    this.memory.docs = docs;
                    this.memory.rows = rows;
                    let revealed = reveal.and_then(|key| Some((this.memory_row_of(&key)?, key)));
                    match (revealed, selected, after) {
                        // ⌘K 打开的那一份:选中它,它那一行(连同上面的组头)滚到顶上
                        (Some((row, key)), ..) => {
                            pin_list_row(&this.memory.list, row);
                            this.select_memory(key, cx);
                        }
                        (None, Some(key), Some(now)) if before != Some(now) => {
                            this.select_memory(key, cx);
                        }
                        (None, Some(_), Some(_)) => {}
                        _ => {
                            this.memory.selected = None;
                            this.memory.loaded = None;
                            if let Some(first) = this.memory.docs.first().map(|d| d.key.clone()) {
                                this.select_memory(first, cx);
                            }
                        }
                    }
                }
                this.memory.loading = false;
                cx.notify();
            })
            .ok();
        }));
    }

    /// 一份记忆在列表里的行;紧挨着它的上一行是组头时给组头,滚到顶上时连组头一起露出来
    fn memory_row_of(&self, key: &str) -> Option<usize> {
        let rows = &self.memory.rows;
        let docs = &self.memory.docs;
        let row = rows
            .iter()
            .position(|r| matches!(r, MemoryRow::Doc(di) if docs[*di].key == key))?;
        Some(if row > 0 && matches!(rows[row - 1], MemoryRow::Group(_)) {
            row - 1
        } else {
            row
        })
    }

    fn select_memory(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(path) = self
            .memory
            .docs
            .iter()
            .find(|d| d.key == key)
            .map(|d| d.path.clone())
        else {
            return;
        };
        self.memory.selected = Some(key.clone());
        self.memory.loaded = None;
        // 列表行不带正文,选中时按 key 另取一行;正文与来源路径都在后台算:两者都要
        // stat(虚拟路径解析、现场读文件),自定义 location 挂在慢盘上时不能卡 UI 线程
        let store = self.store.clone();
        let task = {
            let key = key.clone();
            cx.background_spawn(async move {
                let doc = store
                    .get_memory(&key)?
                    .ok_or_else(|| anyhow::anyhow!("memory {key} is no longer indexed"))?;
                anyhow::Ok(LoadedMemory {
                    source_path: session_source_path(&doc.path).to_string(),
                    body: memory_body(&doc).into(),
                })
            })
        };
        self.memory.body_task = Some(cx.spawn(async move |this, cx| {
            let loaded = task.await;
            this.update(cx, |this, cx| {
                // 只写回仍然选中的那份,快速切换时旧任务不覆盖新选择
                if this.memory.selected.as_deref() != Some(key.as_str()) {
                    return;
                }
                // 读不出(刚被扫描清掉、库读错)也得收场,不能让阅读面一直转圈;来源路径
                // 同样要解析过(虚拟路径落到库文件),Copy path 才不会给出 `<db>#<id>`
                this.memory.loaded = Some(loaded.unwrap_or_else(|e| LoadedMemory {
                    source_path: session_source_path(&path).to_string(),
                    body:
                        crate::tf!("Could not read this memory file: {}", format!("{e:#}")).into(),
                }));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// 记忆页的列表列:筛选栏 + 记忆流(与会话页同一形制,右侧是阅读面)
    pub(super) fn render_memory_column(&self, cx: &Context<Self>) -> AnyElement {
        let body: AnyElement = if self.memory.docs.is_empty() {
            div().flex_1().into_any_element()
        } else {
            self.render_memory_list(cx)
        };
        v_flex()
            // 宽度由外层面板给(窄栏 + 列表 = 左列宽,面板左边那条线占 1px)
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_memory_filters(cx))
            .child(body)
            .into_any_element()
    }

    /// 记忆页的阅读面:选中的那份;列表非空时选中项恒有(reload 落到第一份),空库给空态卡
    pub(super) fn render_memory_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self
            .memory
            .selected
            .as_ref()
            .and_then(|k| self.memory.docs.iter().find(|d| &d.key == k))
            .cloned();
        match selected {
            Some(doc) => {
                let loaded = self
                    .memory
                    .loaded
                    .as_ref()
                    .map(|l| (l.body.clone(), l.source_path.clone()));
                self.render_memory_reader(&doc, loaded, cx)
            }
            None => reader_placeholder(
                self.memory.loading,
                "icons/file-text.svg",
                t("No memory files yet"),
                t("Agents write these as they work: Claude Code's auto-memory, Codex's memories, ZCode's project memory. They show up here once they exist."),
                cx,
            ),
        }
    }

    /// 记忆页列表上方的筛选栏:Memory + 当前列表里的记忆文件数,右端只有筛选钮。记忆的筛选
    /// 仍是单选互斥(选了 agent 就顶掉项目),所以标签最多一颗
    fn render_memory_filters(&self, cx: &Context<Self>) -> AnyElement {
        self.render_filter_bar(
            filter_bar::BarPage::Memory,
            t("Memory"),
            i64::try_from(self.memory.docs.len()).unwrap_or(i64::MAX),
            Vec::new(),
            cx,
        )
    }

    /// 记忆页的标签:User memory(user 图标)、项目(文件夹)或 agent(品牌图);叉回到全部
    pub(super) fn memory_filter_tags(&self, cx: &App) -> Vec<filter_bar::FilterTag> {
        use filter_bar::{FilterKind, FilterTag, TAG_BRAND, TAG_ICON};
        let clear: Rc<dyn Fn(&mut Self, &mut Context<Self>)> =
            Rc::new(|this, cx| this.set_memory_scope(MemoryNav::All, cx));
        let tag = match &self.memory.nav {
            MemoryNav::All => return Vec::new(),
            MemoryNav::User => FilterTag {
                kind: FilterKind::Project,
                lead: filter_bar::muted_icon("icons/user.svg", TAG_ICON.get(), cx),
                label: t("User memory").into(),
                shrinks: false,
                on_remove: clear,
            },
            MemoryNav::Project(path) => FilterTag {
                kind: FilterKind::Project,
                lead: filter_bar::folder_icon(TAG_ICON.get(), cx),
                label: self.memory_project_label(path).into(),
                shrinks: true,
                on_remove: clear,
            },
            MemoryNav::Agent(agent) => FilterTag {
                kind: FilterKind::Agent,
                lead: brand_img(*agent, TAG_BRAND, cx.theme().mode.is_dark()).into_any_element(),
                label: agent.display_name().into(),
                shrinks: false,
                on_remove: clear,
            },
        };
        vec![tag]
    }

    /// 面板的选项。Projects 页:User memory 一行、分隔线、各项目(含 Unknown project,顺序与
    /// 数量同改版前的项目菜单);Agents 页:各家按显示名字母序。没有 All memory 一行——点已选中
    /// 的行或标签上的叉回到全部
    pub(super) fn memory_filter_options(
        &self,
        kind: filter_bar::FilterKind,
        cx: &App,
    ) -> Vec<Vec<filter_bar::FilterOption>> {
        use filter_bar::{FilterKind, FilterOption, ROW_ICON};
        let counts = &self.memory.counts;
        let current = &self.memory.nav;
        let dark = cx.theme().mode.is_dark();
        let option = |lead: AnyElement, label: SharedString, count: i64, nav: MemoryNav| {
            let active = *current == nav;
            FilterOption {
                lead,
                label,
                tip: match &nav {
                    MemoryNav::Project(path) if !path.is_empty() => Some(path.clone().into()),
                    _ => None,
                },
                count: Some(count),
                active,
                on_pick: Rc::new(move |this: &mut Self, cx: &mut Context<Self>| {
                    let next = if active { MemoryNav::All } else { nav.clone() };
                    this.set_memory_scope(next, cx)
                }),
            }
        };
        match kind {
            FilterKind::Project => {
                let user = option(
                    filter_bar::muted_icon("icons/user.svg", ROW_ICON.get(), cx),
                    t("User memory").into(),
                    counts.user,
                    MemoryNav::User,
                );
                let projects = counts
                    .projects
                    .iter()
                    .map(|p| {
                        let label = if p.path.is_empty() {
                            t("Unknown project").into()
                        } else {
                            p.name.clone().into()
                        };
                        option(
                            filter_bar::folder_icon(ROW_ICON.get(), cx),
                            label,
                            p.count,
                            MemoryNav::Project(p.path.clone()),
                        )
                    })
                    .collect();
                vec![vec![user], projects]
            }
            FilterKind::Agent => {
                // 与会话页同一个排法:显示名字母序
                let agents = filter_bar::agent_order(&counts.agents)
                    .into_iter()
                    .map(|(agent, count)| {
                        option(
                            brand_img(agent, ROW_ICON, dark).into_any_element(),
                            agent.display_name().into(),
                            count,
                            MemoryNav::Agent(agent),
                        )
                    })
                    .collect();
                vec![agents]
            }
        }
    }

    /// 项目筛选在标签上的名字:没归属的一组叫 Unknown project;项目已不在计数里(刚被清掉)
    /// 取路径最后一段
    fn memory_project_label(&self, path: &str) -> String {
        if path.is_empty() {
            return t("Unknown project").to_string();
        }
        self.memory
            .counts
            .projects
            .iter()
            .find(|p| p.path == path)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| shell::project_name_of(path))
    }

    /// 记忆流:gpui::list 虚拟化(行高不等:分组头与两行的文档行)
    fn render_memory_list(&self, cx: &Context<Self>) -> AnyElement {
        library_list(&self.memory.list, Self::render_memory_row, cx)
    }

    /// 一行:分组头(会话流的时间分割线同款),或两行的文档行(会话行同一套行件:13 medium
    /// 标题一行;11 muted 的品牌图 + 纯文字归属 + 右对齐时间)
    fn render_memory_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(row) = self.memory.rows.get(ix).copied() else {
            return div().into_any_element();
        };
        match row {
            MemoryRow::Group(first) => {
                // 组头 = 置顶的 User memory,或会话流同一套时间分割线(Today / Yesterday / …);
                // 文案画的时候现算
                let pin_user = self.memory_pins_user();
                let label = self
                    .memory
                    .docs
                    .get(first)
                    .map(|d| memory_section_label(d, Local::now().date_naive(), pin_user))
                    .unwrap_or_default();
                // 条数 = 到下一个组头之前的文档行
                let count = self
                    .memory
                    .rows
                    .iter()
                    .skip(ix + 1)
                    .take_while(|r| matches!(r, MemoryRow::Doc(_)))
                    .count();
                let top = if ix == 0 {
                    SECTION_FIRST_TOP
                } else {
                    SECTION_TOP
                };
                section_header_row(("memory-section", ix), label, count, top, &theme)
                    .into_any_element()
            }
            MemoryRow::Doc(di) => {
                let Some(d) = self.memory.docs.get(di) else {
                    return div().into_any_element();
                };
                let selected = self.memory.selected.as_deref() == Some(d.key.as_str());
                let key = d.key.clone();
                // 不缩进、不画竖线(树的子行形制试过,用户 2026-09-21 定没必要)。元信息行与会话行
                // 同一套(用户 2026-12-19):品牌图 + 纯文字的项目名(用户级 / 没归属的也用组头同一套
                // 文案),session memory、@host 也是纯文字,都不套底
                let pin_user = self.memory_pins_user();
                // 置顶的 User memory 组不说日期,那里的行照旧写 Yesterday;其余按时间分组
                let in_yesterday_group = !(pin_user && d.scope == MemoryScope::User);
                let meta = row_meta(&theme)
                    .child(brand_img(d.agent, ROW_BRAND, theme.mode.is_dark()))
                    .child(row_meta_text(memory_group_label(d)))
                    .children(memory_tags(d))
                    .child(div().flex_1())
                    .child(row_time(
                        ("memory-time", ix),
                        d.updated_at,
                        list_time(d.updated_at, in_yesterday_group),
                    ));
                library_row(
                    ("memory-row", ix),
                    selected,
                    cx.listener(move |this, _, _window, cx| this.select_memory(key.clone(), cx)),
                    [
                        row_title(("memory-title", ix), &d.title, shell::LIST_WIDTH, &theme)
                            .w_full()
                            .into_any_element(),
                        meta.into_any_element(),
                    ],
                    &theme,
                )
            }
        }
    }

    /// 阅读面,详情页同款头部(`detail_header_frame`):品牌图 + 文件标题 + "更多"(拷贝路径、在
    /// Finder 中显示),右端信息区开关;agent、项目、文件与更新时间进右边栏;正文与消息正文同一套
    /// Markdown 渲染
    fn render_memory_reader(
        &self,
        doc: &MemoryDoc,
        loaded: Option<(SharedString, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let dark = theme.mode.is_dark();
        // SQLite 型的虚拟路径落到库文件本体,Reveal 与 Copy 才有东西可指;解析在
        // select_memory 的后台任务里做好,读到之前按 scope 剥虚拟后缀顶一下(不 stat)
        let source_path = loaded
            .as_ref()
            .map(|(_, source)| source.clone())
            .unwrap_or_else(|| memory_display_path(doc));
        // 相对链接按记忆文件所在目录解析(MEMORY.md 链接的是同目录的主题文件),
        // 不是项目根;SQLite 型没有目录,退项目路径
        let link_base = if source_path == doc.path {
            std::path::Path::new(&doc.path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            doc.project_path.clone()
        };
        let (more, file_rows) = file_reader_parts(&source_path, doc.updated_at);
        // 归属、项目、远程主机、文件与更新时间进右边栏(2026-12-17)
        let mut details = vec![side::SideRow::lead(
            brand_img(doc.agent, zpx(15.), dark).into_any_element(),
            doc.agent.display_name(),
        )
        .sub(if doc.scope == MemoryScope::Thread {
            t("session memory")
        } else {
            ""
        })];
        let scope = side::SideRow::icon("icons/folder.svg", memory_group_label(doc));
        details.push(if doc.project_path.is_empty() {
            scope
        } else {
            scope
                .sub(tilde_path(&doc.project_path))
                .tooltip(show_in_fm())
                .copy(doc.project_path.clone())
                .action(side::SideAction::Reveal {
                    path: doc.project_path.clone(),
                    select: false,
                })
        });
        if !doc.host.is_empty() {
            details.push(
                side::SideRow::icon("icons/server.svg", format!("@{}", doc.host))
                    .sub(t("Remote host")),
            );
        }
        details.extend(file_rows);
        // 头部与会话同形:标题后紧跟"更多"(拷贝路径、在 Finder 中显示),右端信息区开关
        let header = detail_header_frame(
            "memory-detail-header",
            brand_img(doc.agent, zpx(16.), dark).into_any_element(),
            doc.title.clone().into(),
            Some(more),
            vec![self.side_toggle_button(cx)],
            self.header_width(),
            &theme,
        );
        let content: AnyElement = match loaded {
            Some((body, _)) => markdown_body(
                format!("memory-{}", doc.key).into(),
                body,
                &doc.host,
                &link_base,
                FONT_MSG_BODY,
                spacing::paragraph_gap(),
                dark,
                cx,
            )
            .into_any_element(),
            None => reader_loading(),
        };
        self.reader_frame(
            header,
            reader_body("memory-reader", content, &theme),
            vec![side::SideSection::new(t("Details"), details)],
            cx,
        )
    }
}

/// 组头 + 文档扁平成行:`docs` 已排成"用户记忆在前,其余按更新时间倒序",用户记忆
/// 自成一组置顶(会话列表的 Pinned 同位),其余按会话列表同一套时间桶
/// (`session_group_label`)切组。按项目分组的形制(树、平铺组头)都试过,行上有了
/// 项目徽章之后用户 2026-09-21 定与会话列表完全一致;用户记忆混进时间线"有点奇怪",
/// 同日再定置顶单列;侧栏选了 User memory 行时整页都是它(`pin_user` 为假),那个
/// 组头就没意义,照时间分
fn memory_rows(docs: &[MemoryDoc], today: NaiveDate, pin_user: bool) -> Vec<MemoryRow> {
    let mut rows = Vec::with_capacity(docs.len() + 8);
    let mut current: Option<SharedString> = None;
    for (ix, d) in docs.iter().enumerate() {
        let label = memory_section_label(d, today, pin_user);
        if current.as_ref() != Some(&label) {
            rows.push(MemoryRow::Group(ix));
            current = Some(label);
        }
        rows.push(MemoryRow::Doc(ix));
    }
    rows
}

/// 一份文档落在哪个组头下:用户记忆 = "User memory"(`pin_user`),其余按更新时间进
/// 会话列表的时间桶
fn memory_section_label(d: &MemoryDoc, today: NaiveDate, pin_user: bool) -> SharedString {
    if pin_user && d.scope == MemoryScope::User {
        t("User memory").into()
    } else {
        session_group_label(d.updated_at, today)
    }
}

/// 读到 LoadedMemory 之前阅读面要显示的来源路径:线程记忆(Codex 的逐会话摘要)的
/// 虚拟路径 `<db>#<id>` 只剥后缀、不 stat(render 每帧调);文件型就是它自己
fn memory_display_path(d: &MemoryDoc) -> String {
    if d.scope == MemoryScope::Thread {
        wake_core::adapters::split_virtual_path(&d.path)
            .map_or_else(|| d.path.clone(), |(db, _)| db.to_string())
    } else {
        d.path.clone()
    }
}

/// 组头 / 归属徽章的文案:项目名;用户级记忆一组、没有项目的一组(⌘K 面板的记忆行也用它)
pub(super) fn memory_group_label(d: &MemoryDoc) -> SharedString {
    match d.group() {
        MemoryGroup::User => t("User memory").into(),
        MemoryGroup::Unknown => t("Unknown project").into(),
        MemoryGroup::Project { name, .. } => name.to_string().into(),
    }
}

/// 记忆行元信息里的附加信息(纯文字):线程记忆(Codex 的逐会话摘要)写 session memory,远程
/// 的写 @host。指令文件不另标——文件名(CLAUDE.md、AGENTS.md)已说明身份,用户 2026-09-21 定不分
fn memory_tags(d: &MemoryDoc) -> Vec<Div> {
    let mut out = Vec::with_capacity(2);
    if d.scope == MemoryScope::Thread {
        out.push(row_meta_tag(t("session memory")));
    }
    if !d.host.is_empty() {
        out.push(row_meta_tag(format!("@{}", d.host)));
    }
    out
}
