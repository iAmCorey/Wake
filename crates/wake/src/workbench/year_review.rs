//! 年度总结(Year in review)的入口与弹窗(2026-12-20 用户定稿,规格见 DESIGN.md「年度总结」)。
//! 数字与出图都在 wake-core `wrapped`(`wake-cli wrapped` 出同一张图),这里只管三处:
//! - 首页卡片(主入口):没打开会话时的空白页、本周那几个数上面;缩略图 + 两行字 + 叉。年度数据
//!   在后台算,算好、缩略图也画好了卡片才出现,不卡首页;点叉后这一年不再出现(年份记在 Store 的
//!   prefs),点开看过不算点掉;
//! - Insights 内容列最上面的横幅(右端 Open):不带叉,首页卡片点掉后从这里找回;
//! - 弹窗:预览区、下面一排样式缩略图(Sunburst / Orbit / Flow 三张竖版海报与横版卡片 Heatmap,
//!   默认 Sunburst、记住上次选的)、Copy image / Save image… / Share on X。四种都只有深底。活动的
//!   天数不到 30 时只给卡片,两处入口的小图也退回卡片缩略图(平时是年轮海报中间那一块)。
//!
//! 都只在 12 月与次年 1 月出现(`wrapped::season_year`)。图上的字跟界面语言(`LocalWords`)

use super::*;
use gpui_component::Disableable as _;
use wake_core::wrapped::{
    self, CardWords, Numbers, Poster, YearReview, CARD_HEIGHT, CARD_WIDTH, POSTER_HEIGHT,
    POSTER_WIDTH,
};

/// 弹窗宽(设计稿像素,`open_closable_dialog` 按缩放放大)
const DIALOG_W: f32 = 752.;
/// 预览区高;窗口不够高时缩,最矮到 `STAGE_MIN_H`
const STAGE_H: f32 = 476.;
const STAGE_MIN_H: f32 = 240.;
/// 预览区与缩略图以外弹窗占的高(标题、样式的名字、上下边距)加上弹窗下面留的一点空,用来算窗口
/// 不够高时预览区缩到多少
const DIALOG_CHROME: f32 = 124.;
/// 样式一排的缩略图高。弹窗窄到放不下四张缩略图与右边三个按钮时(150% 缩放配窄窗口)换小一档,
/// 按钮与字号不动(`thumb_row_h`)
const THUMB_ROW_H: f32 = 60.;
const THUMB_ROW_SMALL_H: f32 = 44.;
/// 缩略图之间、按钮之间的距离
const ROW_ITEM_GAP: f32 = 12.;
/// 缩略图与按钮之间至少留这么多,留不出就换小一档
const ROW_SPLIT_MIN: f32 = 20.;
/// 缩略图底下名字的字号
const STYLE_LABEL: f32 = 11.;
/// 弹窗上次选的样式(Store 的 prefs KV)
const STYLE_KEY: &str = "year_review.style";
/// 首页卡片与 Insights 横幅上的小图:活动够画海报时是年轮那一块(50×50 方形),不够时退回横版
/// 卡片的缩略图(89×50)
const BADGE: f32 = 50.;
const THUMB_W: f32 = 89.;
const THUMB_H: f32 = 50.;
/// 点掉首页卡片的那一年(Store 的 prefs KV)
const DISMISSED_KEY: &str = "year_review.dismissed";
/// Share on X 打开的发帖页(文字经 `text=` 预先填好)
const POST_INTENT: &str = "https://x.com/intent/post?text=";
/// 发帖文字末尾空一行接的链接
const POST_LINK: &str = "https://wake.cool";
/// 发帖文字里原样留下的:字母数字与 `-._~`(RFC 3986 的 unreserved),其余按 UTF-8 百分号编码
const POST_TEXT_KEEP: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
/// 两次开算之间至少隔这么久。索引一变(刷新、远程同步收工、增删数据源,也包括监听到会话文件有
/// 写入)年度数据就旧了,但它要读整张 messages 表与输入历史,不跟着每一次变化重算;算失败了也隔
/// 这么久再试。工作台每分钟至少 render 一次(`_calendar_task`),到点了总会接上
const RECOMPUTE_GAP: std::time::Duration = std::time::Duration::from_secs(60);

/// 年度数据(后台算)与入口上的小图
pub(super) struct YearReviewState {
    year: i32,
    /// 按哪一天算的:这一年还没过完,跨过午夜重算
    day: NaiveDate,
    /// 这一年的首页卡片点掉了(Insights 的横幅不受它影响)
    dismissed: bool,
    review: Option<Arc<YearReview>>,
    /// `review` 换过几次:小图跟着它重画
    revision: u64,
    /// 索引在上次开算之后变过:`review` 可能旧了,扫描停下、离上次开算过了 `RECOMPUTE_GAP` 就重算
    stale: bool,
    /// 上次开算的时刻(成败都记):重算与失败后重试都按它隔开
    started: Option<std::time::Instant>,
    /// 小图与画它时的参数:参数变了就重画
    thumb: Option<(Thumb, Arc<gpui::Image>)>,
    /// 画失败过的那组参数:不再每帧重试(参数变了再画)
    thumb_failed: Option<Thumb>,
    task: Option<Task<()>>,
    thumb_task: Option<Task<()>>,
    /// 今天开过的弹窗:再开时接着用,画好的图都还在(跨过午夜随状态一起换掉;数据换了也换掉)
    dialog: Option<Entity<YearReviewDialog>>,
}

/// 按 2 倍屏、当前缩放画多少像素宽(gpui 把大图缩很小会起锯齿)。入口小图与弹窗共用
fn pixels(design: f32) -> u32 {
    (design * 2. * crate::ui_zoom::factor()).round() as u32
}

/// X 的发帖页,文字预先填好:`sentence` 是界面语言的那一句(调用方已把年份填进去),空一行接
/// `POST_LINK`。文字固定、**不带用户的任何数字**——进了网址就等于发给了外部服务
fn post_url(sentence: &str) -> String {
    let text = format!("{sentence}\n\n{POST_LINK}");
    let text = percent_encoding::utf8_percent_encode(&text, POST_TEXT_KEEP);
    format!("{POST_INTENT}{text}")
}

/// 画好的 PNG 在后台就解成 gpui 的图(解码要把整张图哈希一遍,别放在 UI 线程)
fn decoded(png: anyhow::Result<Vec<u8>>) -> anyhow::Result<Arc<gpui::Image>> {
    png.map(|png| Arc::new(gpui::Image::from_bytes(ImageFormat::Png, png)))
}

/// 入口上的小图画成什么样:年轮那一块还是卡片缩略图、画的是哪一版数据、画时的语言代次、像素宽
#[derive(Clone, Copy, PartialEq, Eq)]
struct Thumb {
    sunburst: bool,
    revision: u64,
    generation: u64,
    width: u32,
}

impl Thumb {
    fn want(review: &YearReview, revision: u64) -> Self {
        let sunburst = review.fits_posters();
        Self {
            sunburst,
            revision,
            generation: crate::i18n::generation(),
            width: pixels(if sunburst { BADGE } else { THUMB_W }),
        }
    }

    fn draw(self, review: &YearReview) -> anyhow::Result<Vec<u8>> {
        let words = LocalWords::new();
        match self.sunburst {
            true => wrapped::render_sunburst_badge(review, &words, self.width),
            false => wrapped::render_card(review, &words, self.width),
        }
    }
}

impl Workbench {
    /// 每帧 render 调:季节内在后台算年度数据,算好了画入口上的小图(跟着语言与缩放)。首页卡片
    /// 点掉了也算:Insights 的横幅还要用。索引变了(`year_review_stale`)就重算,旧的数与小图先留着,
    /// 新的到了再换,不闪;算失败了隔一阵再试。没事时只比一下日期
    pub(super) fn sync_year_review(&mut self, cx: &mut Context<Self>) {
        let today = Local::now().date_naive();
        let Some(year) = wrapped::season_year(today) else {
            self.year_review = None;
            return;
        };
        // 年份由日期定(`season_year`),比日期就够
        if !self.year_review.as_ref().is_some_and(|s| s.day == today) {
            self.year_review = Some(YearReviewState {
                year,
                day: today,
                dismissed: false,
                review: None,
                revision: 0,
                stale: false,
                started: None,
                thumb: None,
                thumb_failed: None,
                task: None,
                thumb_task: None,
                dialog: None,
            });
        }
        let scanning = self.scan.scanning;
        let Some(state) = &mut self.year_review else {
            return;
        };
        // 扫描进行中先不算(首次建库时数字还不全;扫描里的每一批变化也不必各算一遍),终态后再来
        let due = state.started.is_none_or(|at| at.elapsed() >= RECOMPUTE_GAP);
        if (state.review.is_none() || state.stale) && state.task.is_none() && !scanning && due {
            state.stale = false;
            state.started = Some(std::time::Instant::now());
            let (store, adapters) = (self.store.clone(), self.adapters.clone());
            // 点没点掉也在这儿读(prefs 走 Store 的写锁,首帧正赶上启动扫描时会等);卡片要等
            // 数据算好才出现,早读晚读一样
            let job = cx.background_spawn(async move {
                let dismissed = store
                    .pref_get(DISMISSED_KEY)
                    .and_then(|v| v.parse::<i32>().ok())
                    == Some(year);
                (
                    dismissed,
                    wrapped::year_review(&store, &adapters, year, today),
                )
            });
            state.task = Some(cx.spawn(async move |this, cx| {
                let (dismissed, review) = job.await;
                this.update(cx, |this, cx| {
                    let Some(state) = this.year_review.as_mut().filter(|s| s.day == today) else {
                        return;
                    };
                    state.task = None;
                    match review {
                        Ok(review) => {
                            // 只会从没点掉变成点掉:算的途中用户点了叉,这次读到的还是旧值
                            state.dismissed |= dismissed;
                            // 数没变(多半是监听到的写入不在这一年的数里)就什么都不换
                            if state.review.as_deref() != Some(&review) {
                                state.review = Some(Arc::new(review));
                                state.revision += 1;
                                // 弹窗里画好的图是旧数据的,下次开弹窗重画
                                state.dialog = None;
                            }
                        }
                        Err(e) => eprintln!("wake: couldn't add up the year: {e:#}"),
                    }
                    cx.notify();
                })
                .ok();
            }));
        }
        let Some(review) = state.review.clone() else {
            return;
        };
        let want = Thumb::want(&review, state.revision);
        if state.thumb_task.is_some()
            || state.thumb_failed == Some(want)
            || state.thumb.as_ref().is_some_and(|(t, _)| *t == want)
        {
            return;
        }
        let job = cx.background_spawn(async move { decoded(want.draw(&review)) });
        state.thumb_task = Some(cx.spawn(async move |this, cx| {
            let image = job.await;
            this.update(cx, |this, cx| {
                let Some(state) = &mut this.year_review else {
                    return;
                };
                state.thumb_task = None;
                match image {
                    Ok(image) => state.thumb = Some((want, image)),
                    Err(e) => {
                        eprintln!("wake: couldn't draw the year card: {e:#}");
                        state.thumb_failed = Some(want);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// 首页卡片与 Insights 横幅共用的一条:高 70、圆角 10、1px 边、`accents.card` 底,悬停换
    /// `reader_hover`;左边小图,中间两行字(14 semibold / 12 muted,行高 17 / 15、隔 3,同示意稿),
    /// 右端由调用方给(首页是叉,Insights 是 Open);整条点了开弹窗。数据与小图都好了才有
    fn year_review_strip(
        &self,
        id: &'static str,
        title_max: Zpx,
        trailing: AnyElement,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let state = self.year_review.as_ref()?;
        let (thumb, image) = state.thumb.as_ref()?;
        let theme = cx.theme();
        let hover = crate::theme::reader_hover(theme);
        let accents = crate::theme::accents(theme.mode.is_dark());
        // 年轮那一块:方形、圆角 6、不描边(深底的图自己有边);卡片缩略图圆角 5、1px 边
        let (w, h, radius) = match thumb.sunburst {
            true => (BADGE, BADGE, 6.),
            false => (THUMB_W, THUMB_H, 5.),
        };
        let picture = div()
            .flex_shrink_0()
            .w(zpx(w))
            .h(zpx(h))
            .rounded(zpx(radius))
            .when(!thumb.sunburst, |d| d.border_1().border_color(theme.border))
            .overflow_hidden()
            .child(img(image.clone()).size_full().rounded(zpx(radius)));
        Some(
            h_flex()
                .id(id)
                .h(zpx(70.))
                .px(zpx(10.))
                .gap(SPACE_MD)
                .items_center()
                .rounded(RADIUS_IMAGE)
                .border_1()
                .border_color(theme.border)
                .bg(accents.card)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _, window, cx| this.open_year_review(window, cx)))
                .child(picture)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(zpx(3.))
                        .child(
                            div()
                                .text_size(FONT_BODY)
                                .line_height(zpx(17.))
                                .font_semibold()
                                .text_color(theme.foreground)
                                .truncated_text(
                                    crate::tf!("Your {} with AI", state.year),
                                    FONT_BODY,
                                    title_max,
                                ),
                        )
                        .child(
                            div()
                                .text_size(FONT_CAPTION)
                                .line_height(zpx(15.))
                                .text_color(theme.muted_foreground)
                                .truncated_text(
                                    t("See your year and share it"),
                                    FONT_CAPTION,
                                    title_max,
                                ),
                        ),
                )
                .child(trailing),
        )
    }

    /// 首页卡片(会话页空白处、本周那几个数上面):右端一个叉,点掉后这一年不再出现
    pub(super) fn year_review_card(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let state = self.year_review.as_ref().filter(|s| !s.dismissed)?;
        let year = state.year;
        let theme = cx.theme();
        let dismiss = div()
            .id("year-review-dismiss")
            .flex_shrink_0()
            .size(zpx(24.))
            .rounded(RADIUS_BUTTON)
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .hover(move |s| s.bg(theme.secondary_hover))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new(t("Hide")).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, _window, cx| {
                cx.stop_propagation();
                this.dismiss_year_review(year, cx);
            }))
            .child(icon("icons/close.svg").with_size(zpx(14.)));
        self.year_review_strip(
            "year-review-card",
            Zpx(300.),
            dismiss.into_any_element(),
            cx,
        )
    }

    /// Insights 内容列最上面的横幅(2026-12-21 用户定,取代页头角落的小按钮):阅读宽,右端一个
    /// 主按钮 Open;不带叉,不受首页点掉的影响。窄窗口下标题截断,按钮不换行
    pub(super) fn year_review_banner(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let open = action_button(Button::new("year-review-open").primary())
            .h(zpx(28.))
            .text_size(FONT_ROW_TITLE)
            .flex_shrink_0()
            .mr(zpx(4.))
            .label(t("Open"))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.open_year_review(window, cx);
            }));
        self.year_review_strip(
            "year-review-banner",
            WIDE_LINE_MAX,
            open.into_any_element(),
            cx,
        )
    }

    /// 索引变了(扫描终态、会话变更):年度数据旧了,下一帧按 `RECOMPUTE_GAP` 重算
    pub(super) fn year_review_stale(&mut self) {
        if let Some(state) = &mut self.year_review {
            state.stale = true;
        }
    }

    /// 点掉这一年的首页卡片(明年 12 月新一年的照常出现;Insights 的横幅还在)
    fn dismiss_year_review(&mut self, year: i32, cx: &mut Context<Self>) {
        if let Some(state) = &mut self.year_review {
            state.dismissed = true;
        }
        if let Err(e) = self.store.pref_set(DISMISSED_KEY, &year.to_string()) {
            eprintln!("wake: couldn't remember the dismissed year card: {e:#}");
        }
        cx.notify();
    }

    /// 开弹窗。首页那份今天算好的数据直接拿来用,没有就弹窗自己算
    pub(super) fn open_year_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let today = Local::now().date_naive();
        let Some(year) = wrapped::season_year(today) else {
            return;
        };
        let (store, adapters) = (self.store.clone(), self.adapters.clone());
        // 弹窗内容是独立的 entity:builder 在 Workbench 的 render 里跑,读 Workbench 会 double lease。
        // 今天开过的就接着用:画好的四种图都留在它里面,再开不用重画
        let today_state = self.year_review.as_mut().filter(|s| s.day == today);
        let ready = today_state.as_ref().and_then(|s| s.review.clone());
        let view = match today_state {
            Some(state) => state
                .dialog
                .get_or_insert_with(|| {
                    cx.new(|cx| YearReviewDialog::new(year, today, store, adapters, ready, cx))
                })
                .clone(),
            None => cx.new(|cx| YearReviewDialog::new(year, today, store, adapters, ready, cx)),
        };
        open_closable_dialog(window, cx, DIALOG_W, move |dialog, _, _| {
            dialog
                .title(crate::tf!("Your {} with AI", year))
                .child(view.clone())
        });
    }
}

/// 弹窗里能选的四种样式,顺序就是缩略图的顺序(用户点名横版卡片放最后)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    Sunburst,
    Orbit,
    Flow,
    /// 横版卡片(`wrapped::render_card`)
    Heatmap,
}

impl Look {
    const ALL: [Look; 4] = [Look::Sunburst, Look::Orbit, Look::Flow, Look::Heatmap];

    /// 记在 prefs 里的名字(海报同 `Poster::slug`)
    fn slug(self) -> &'static str {
        self.poster().map_or("heatmap", Poster::slug)
    }

    /// prefs 里记的名字认回样式。0.11.0 与 0.11.1 记的是改名前的旧名,照样认;再选一次就记成新名
    fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "ring" => Some(Look::Sunburst),
            "wake" => Some(Look::Orbit),
            "stream" => Some(Look::Flow),
            "card" => Some(Look::Heatmap),
            _ => Self::ALL.into_iter().find(|look| look.slug() == slug),
        }
    }

    fn poster(self) -> Option<Poster> {
        match self {
            Look::Sunburst => Some(Poster::Sunburst),
            Look::Orbit => Some(Poster::Orbit),
            Look::Flow => Some(Poster::Flow),
            Look::Heatmap => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Look::Sunburst => t("Sunburst"),
            Look::Orbit => t("Orbit"),
            Look::Flow => t("Flow"),
            Look::Heatmap => t("Heatmap"),
        }
    }

    /// 在预览区里显示多大(设计像素,预览区 720×476 时)
    fn preview_size(self) -> (f32, f32) {
        match self.poster() {
            Some(_) => (357., 446.),
            None => (688., 387.),
        }
    }

    /// 缩略图高 `h` 时的宽
    fn thumb_w(self, h: f32) -> f32 {
        let (width, height) = match self.poster() {
            Some(_) => (POSTER_WIDTH, POSTER_HEIGHT),
            None => (CARD_WIDTH, CARD_HEIGHT),
        };
        h * width as f32 / height as f32
    }

    /// 要分享的那张多宽
    fn full_w(self) -> u32 {
        match self.poster() {
            Some(_) => POSTER_WIDTH,
            None => CARD_WIDTH,
        }
    }
}

/// 样式一排的缩略图多高:四格、`ROW_SPLIT_MIN` 与右边的按钮(宽 `buttons`)在 `room` 里放得下就照常,
/// 放不下换小一档。都是设计像素;`label_w` 给名字的宽,名字比缩略图宽的那一格按名字算
fn thumb_row_h(room: f32, buttons: f32, label_w: impl Fn(Look) -> f32) -> f32 {
    let cells: f32 = Look::ALL
        .into_iter()
        .map(|look| look.thumb_w(THUMB_ROW_H).max(label_w(look)))
        .sum();
    let gaps = ROW_ITEM_GAP * (Look::ALL.len() - 1) as f32;
    match cells + gaps + ROW_SPLIT_MIN + buttons <= room {
        true => THUMB_ROW_H,
        false => THUMB_ROW_SMALL_H,
    }
}

/// 弹窗里画的一张图:哪种样式、多少像素宽、画的时候界面是哪种语言(换语言要重画)。四种都只有
/// 深底(2026-12-21 用户定)
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Shot {
    look: Look,
    width: u32,
    generation: u64,
}

impl Shot {
    fn new(look: Look, width: u32) -> Self {
        Self {
            look,
            width,
            generation: crate::i18n::generation(),
        }
    }

    fn draw(self, review: &YearReview) -> anyhow::Result<Vec<u8>> {
        let words = LocalWords::new();
        match self.look.poster() {
            Some(poster) => wrapped::render_poster(review, poster, &words, self.width),
            None => wrapped::render_card(review, &words, self.width),
        }
    }
}

/// 弹窗:上面预览区,下面一排四个样式的缩略图,右边 Copy image、Save image…、Share on X。图都在
/// 后台画、一次一张、画过的留着:先画选中样式的预览,再画四张缩略图,再画选中样式要分享的整张(三个按钮
/// 都等它),最后把别的样式的预览也备好,切过去不用等。有活动的日子不到
/// `wrapped::POSTER_MIN_DAYS` 天时只有卡片:没有样式那一排,记住的样式不生效也不改写
struct YearReviewDialog {
    year: i32,
    store: Arc<Store>,
    review: Option<Arc<YearReview>>,
    /// 用户选的(或记住的)样式;实际显示哪种看 `look()`
    chosen: Look,
    images: HashMap<Shot, Arc<gpui::Image>>,
    /// 画失败过的:不再重试(参数变了算另一张)
    failed: HashSet<Shot>,
    error: Option<SharedString>,
    drawing: Option<Shot>,
    _task: Option<Task<()>>,
}

impl YearReviewDialog {
    fn new(
        year: i32,
        today: NaiveDate,
        store: Arc<Store>,
        adapters: SharedAdapters,
        ready: Option<Arc<YearReview>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let chosen = store
            .pref_get(STYLE_KEY)
            .and_then(|slug| Look::from_slug(&slug))
            .unwrap_or(Look::Sunburst);
        let mut this = Self {
            year,
            store: store.clone(),
            review: ready,
            chosen,
            images: HashMap::new(),
            failed: HashSet::new(),
            error: None,
            drawing: None,
            _task: None,
        };
        if this.review.is_none() {
            let job =
                cx.background_spawn(
                    async move { wrapped::year_review(&store, &adapters, year, today) },
                );
            this._task = Some(cx.spawn(async move |this, cx| {
                let review = job.await;
                this.update(cx, |this, cx| {
                    match review {
                        Ok(review) => this.review = Some(Arc::new(review)),
                        Err(e) => this.error = Some(format!("{e:#}").into()),
                    }
                    cx.notify();
                })
                .ok();
            }));
        }
        this
    }

    /// 活动的天数够画海报(数据还没算好时先当不够:样式那一排等算好了再出)
    fn posters(&self) -> bool {
        self.review.as_ref().is_some_and(|r| r.fits_posters())
    }

    /// 实际显示的样式:天数不够时只有卡片
    fn look(&self) -> Look {
        match self.posters() {
            true => self.chosen,
            false => Look::Heatmap,
        }
    }

    fn preview(look: Look) -> Shot {
        Shot::new(look, pixels(look.preview_size().0))
    }

    fn thumb(look: Look) -> Shot {
        Shot::new(look, pixels(look.thumb_w(THUMB_ROW_H)))
    }

    fn full(&self) -> Shot {
        let look = self.look();
        Shot::new(look, look.full_w())
    }

    /// 要画的图,先要的在前
    fn wanted(&self) -> Vec<Shot> {
        let look = self.look();
        if !self.posters() {
            return vec![Self::preview(look), self.full()];
        }
        let mut shots = vec![Self::preview(look)];
        shots.extend(Look::ALL.map(Self::thumb));
        shots.push(self.full());
        shots.extend(
            Look::ALL
                .into_iter()
                .filter(|other| *other != look)
                .map(Self::preview),
        );
        shots
    }

    /// 没在画就接着画下一张还没有的图(render 每帧调;缩放、语言、选中样式变了,要的图也跟着变)
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.drawing.is_some() {
            return;
        }
        let Some(review) = self.review.clone() else {
            return;
        };
        let Some(shot) = self
            .wanted()
            .into_iter()
            .find(|shot| !self.images.contains_key(shot) && !self.failed.contains(shot))
        else {
            return;
        };
        self.drawing = Some(shot);
        let job = cx.background_spawn(async move { decoded(shot.draw(&review)) });
        self._task = Some(cx.spawn(async move |this, cx| {
            let image = job.await;
            this.update(cx, |this, cx| {
                this.drawing = None;
                match image {
                    Ok(image) => {
                        this.images.insert(shot, image);
                    }
                    Err(e) => {
                        eprintln!("wake: couldn't draw the year in review: {e:#}");
                        this.failed.insert(shot);
                        this.error = Some(format!("{e:#}").into());
                    }
                }
                this.pump(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn select(&mut self, look: Look, cx: &mut Context<Self>) {
        if self.chosen == look {
            return;
        }
        self.chosen = look;
        if let Err(e) = self.store.pref_set(STYLE_KEY, look.slug()) {
            eprintln!("wake: couldn't remember the year in review style: {e:#}");
        }
        self.pump(cx);
        cx.notify();
    }

    /// 把要分享的整张拷进剪贴板;还没画好(或画失败了)就什么都不做,返回 false
    fn put_on_clipboard(&self, cx: &mut Context<Self>) -> bool {
        let Some(image) = self.images.get(&self.full()) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_image(image));
        true
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.put_on_clipboard(cx) {
            window.push_notification(Notification::success(t("Image copied")), cx);
        }
    }

    /// 拷图(同 Copy image)→ 提示 → 用系统浏览器打开 X 的发帖页。提示在打开浏览器之前弹:
    /// Wake 随后失焦,gpui-component 的通知在窗口失活时停表,用户切回来时提示还在、再过 5 秒
    /// 自己收起
    fn share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.put_on_clipboard(cx) {
            return;
        }
        window.push_notification(
            Notification::success(t("Image copied. Paste it into your post.")),
            cx,
        );
        cx.open_url(&post_url(&crate::tf!(
            "My {} AI Wrapped, made with Wake.",
            self.year
        )));
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(image) = self.images.get(&self.full()).cloned() else {
            return;
        };
        let name = wrapped::file_name(self.year, self.look().poster());
        save_as(
            window,
            cx,
            self.store.clone(),
            name,
            t("Saved"),
            t("Couldn't save the image"),
            move |path| Ok(std::fs::write(path, &image.bytes)?),
        )
        .detach();
    }

    /// 一个样式的缩略图(高 `thumb_h`)与名字;选中的外面一圈 2px 深色描边(与图隔 2px 弹窗底色)、
    /// 名字用前景色。小一档也用按 `THUMB_ROW_H` 画的那张:拖窗口跨过分界时不用重画
    fn style_choice(&self, look: Look, thumb_h: f32, cx: &Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let selected = look == self.look();
        let ring = |spread: f32, color: Hsla| BoxShadow {
            color,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: zpx(spread),
            inset: false,
        };
        let rings = match selected {
            true => vec![ring(4., theme.foreground), ring(2., theme.background)],
            false => vec![ring(1., theme.border)],
        };
        let picture = div()
            .w(zpx(look.thumb_w(thumb_h)))
            .h(zpx(thumb_h))
            .rounded(zpx(5.))
            .bg(theme.muted)
            .shadow(rings)
            .children(
                self.images
                    .get(&Self::thumb(look))
                    .map(|image| img(image.clone()).size_full().rounded(zpx(5.))),
            );
        v_flex()
            .id(SharedString::from(format!("year-review-{}", look.slug())))
            .items_center()
            .gap(zpx(6.))
            .cursor_pointer()
            .child(picture)
            .child(
                div()
                    .text_size(zpx(STYLE_LABEL))
                    .line_height(zpx(14.))
                    .font_medium()
                    .text_color(match selected {
                        true => theme.foreground,
                        false => theme.muted_foreground,
                    })
                    .child(look.label()),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.select(look, cx)))
    }
}

impl Render for YearReviewDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.pump(cx);
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let accents = crate::theme::accents(dark);

        // 预览区:宽占满弹窗内宽;窗口不够高时跟着缩(弹窗顶在视口 1/10 处,下面要放下标题、
        // 样式一行与上下边距),图按比例缩进去。都在设计像素里算,最后乘一次缩放
        let zoom = crate::ui_zoom::factor();
        let viewport = window.viewport_size();
        let design = |length: Pixels| f32::from(length) / zoom;
        let stage_w = design(crate::ui::dialog_content_width(DIALOG_W, window));
        let labels = [t("Copy image"), t("Save image…"), t("Share on X")];
        let posters = self.posters();
        let thumb_h = match posters {
            true => {
                let buttons = labels.map(|label| design(action_button_width(label, window)));
                let gaps = ROW_ITEM_GAP * (labels.len() - 1) as f32;
                thumb_row_h(stage_w, buttons.iter().sum::<f32>() + gaps, |look| {
                    design(text_width(look.label(), zpx(STYLE_LABEL), window))
                })
            }
            false => THUMB_ROW_H,
        };
        let below_top = 1. - crate::ui::DIALOG_TOP;
        let stage_h = (design(viewport.height) * below_top - DIALOG_CHROME - thumb_h)
            .clamp(STAGE_MIN_H, STAGE_H);
        let look = self.look();
        let (w, h) = look.preview_size();
        let fit = ((stage_w - 32.) / w).min((stage_h - 30.) / h).min(1.);
        let shadow = vec![
            BoxShadow {
                color: gpui::black().opacity(0.18),
                offset: point(px(0.), zpx(6.)),
                blur_radius: zpx(24.),
                spread_radius: px(0.),
                inset: false,
            },
            BoxShadow {
                color: match dark {
                    true => gpui::white().opacity(0.08),
                    false => gpui::black().opacity(0.06),
                },
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: zpx(1.),
                inset: false,
            },
        ];
        let image = self.images.get(&Self::preview(look)).cloned();
        let shown = match (&image, &self.error) {
            (Some(image), _) => div()
                .w(zpx(w * fit))
                .h(zpx(h * fit))
                .rounded(zpx(6.))
                .shadow(shadow)
                .child(img(image.clone()).size_full().rounded(zpx(6.)))
                .into_any_element(),
            (None, Some(error)) => div()
                .p(SPACE_LG)
                .text_size(FONT_CAPTION)
                .text_color(theme.muted_foreground)
                .child(error.clone())
                .into_any_element(),
            (None, None) => Spinner::new().into_any_element(),
        };
        let stage = div()
            .w(zpx(stage_w))
            .h(zpx(stage_h))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(zpx(8.))
            .bg(accents.stage)
            .child(shown);

        // 右边:拷贝、存储、分享到 X(一排只有一个主按钮)。三个都等要分享的整张画好
        let ready = self.images.contains_key(&self.full());
        let [copy, save, share] = labels;
        // 有样式那一排时,按钮底下留 20(名字那一行与它上面的间距),与缩略图底边齐平
        let actions = h_flex()
            .gap(zpx(ROW_ITEM_GAP))
            .when(posters, |row| row.pb(zpx(20.)))
            .items_center()
            .child(
                action_button(Button::new("year-review-copy").outline())
                    .label(copy)
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
            )
            .child(
                action_button(Button::new("year-review-save").outline())
                    .label(save)
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                action_button(Button::new("year-review-share").primary())
                    .label(share)
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.share(window, cx))),
            );
        // 天数不够画海报时没有样式那一排,只有卡片
        let choices = h_flex()
            .gap(zpx(ROW_ITEM_GAP))
            .items_end()
            .when(posters, |row| {
                row.children(Look::ALL.map(|look| self.style_choice(look, thumb_h, cx)))
            });
        v_flex().gap(zpx(14.)).child(stage).child(
            h_flex()
                .justify_between()
                .items_end()
                .child(choices)
                .child(actions),
        )
    }
}

/// 图上的几个标签与首页那几个是同一句英文、中文不同(首页 "sessions" 是"会话",图上是
/// "个会话"):key 带这个消歧后缀(i18n.rs 头注说的办法),没有译文时去掉它显示英文
const CARD_KEY: &str = " (year in review)";

fn card_t(key: &'static str) -> &'static str {
    let text = t(key);
    text.strip_suffix(CARD_KEY).unwrap_or(text)
}

/// 图上的字,按界面语言(wake-core 自己只给英文)。每画一张图建一份:月份名一次取好(一张图要
/// 十几次)
struct LocalWords {
    months: [SharedString; 12],
}

impl LocalWords {
    fn new() -> Self {
        Self {
            months: month_short(),
        }
    }
}

/// 图上的单复数标签(key 带 " (year in review)" 消歧后缀,见 `card_t`)
fn card_plural(n: i64, one: &'static str, many: &'static str) -> String {
    card_t(if n == 1 { one } else { many }).into()
}

impl CardWords for LocalWords {
    fn headline(&self, year: i32, tokens: bool) -> String {
        match tokens {
            true => crate::tf!("tokens in {}", year),
            false => crate::tf!("sessions in {}", year),
        }
    }
    fn sessions(&self, n: i64) -> String {
        card_plural(n, "session (year in review)", "sessions (year in review)")
    }
    fn prompts(&self, n: i64) -> String {
        card_plural(n, "prompt (year in review)", "prompts (year in review)")
    }
    fn active_days(&self, n: i64) -> String {
        card_plural(
            n,
            "active day (year in review)",
            "active days (year in review)",
        )
    }
    fn day_streak(&self) -> String {
        card_t("day streak (year in review)").into()
    }
    fn top_model(&self) -> String {
        t("top model").into()
    }
    fn more_agents(&self, count: usize) -> String {
        crate::tf!("{} more", count)
    }
    fn month(&self, month0: u32) -> String {
        self.months[month0 as usize % 12].to_string()
    }
    fn numbers(&self) -> Numbers {
        // 中文按万 / 亿缩写,别的语言按 K / M / B
        match crate::i18n::active() {
            Some(tag) if tag.starts_with("zh") => Numbers::Chinese,
            _ => Numbers::Western,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        post_url, thumb_row_h, Look, ROW_ITEM_GAP, ROW_SPLIT_MIN, THUMB_ROW_H, THUMB_ROW_SMALL_H,
    };
    use std::collections::HashMap;
    use wake_core::wrapped::file_name;

    const INTENT: &str = "https://x.com/intent/post?text=";
    const LINK: &str = "%0A%0Ahttps%3A%2F%2Fwake.cool";

    /// 发帖文字的英文 key 与中文译文(从语言包里读,不经全局的当前语言)
    fn sentence(zh: bool, year: i32) -> String {
        let key = "My {} AI Wrapped, made with Wake.";
        let template = match zh {
            true => {
                let table: HashMap<String, String> =
                    serde_json::from_str(include_str!("../../locales/zh-Hans.json")).unwrap();
                table[key].clone()
            }
            false => key.to_string(),
        };
        template.replace("{}", &year.to_string())
    }

    #[test]
    fn a_style_saved_under_its_old_name_is_still_found() {
        // 0.11.0 与 0.11.1 记在 prefs 里的名字
        let old = ["ring", "wake", "stream", "card"].map(Look::from_slug);
        assert_eq!(old, Look::ALL.map(Some));
        // 现在记的名字存得进、认得回,界面上的顺序也钉在这里
        let now = Look::ALL.map(Look::slug);
        assert_eq!(now, ["sunburst", "orbit", "flow", "heatmap"]);
        assert_eq!(now.map(Look::from_slug), Look::ALL.map(Some));
        assert_eq!(Look::from_slug("poster"), None);
    }

    /// 150% 缩放下弹窗内宽:窗口 940 宽(最小)时约 547、1000 时约 587,1200 起与 100% 一样是 720;
    /// 三个按钮连间距英文约 296、中文约 253(2026-12-22 截图上量的)
    #[test]
    fn thumbnails_shrink_only_when_the_buttons_would_not_fit() {
        let (en, zh) = (296., 253.);
        let height = |room, buttons| thumb_row_h(room, buttons, |_| 45.);
        assert_eq!(height(720., en), THUMB_ROW_H);
        assert_eq!(height(720., zh), THUMB_ROW_H);
        assert_eq!(height(587., en), THUMB_ROW_SMALL_H);
        assert_eq!(height(587., zh), THUMB_ROW_H);
        assert_eq!(height(547., en), THUMB_ROW_SMALL_H);
        assert_eq!(height(547., zh), THUMB_ROW_SMALL_H);
        // 小一档在最窄的那种情形也留得出间距(英文的名字比缩略图宽,那几格按名字算)
        let label = |look| match look {
            Look::Sunburst | Look::Heatmap => 45_f32,
            Look::Orbit | Look::Flow => 25.,
        };
        let cells: f32 = Look::ALL
            .map(|look| look.thumb_w(THUMB_ROW_SMALL_H).max(label(look)))
            .iter()
            .sum();
        assert!(cells + ROW_ITEM_GAP * 3. + ROW_SPLIT_MIN + en <= 547.);
    }

    #[test]
    fn saved_images_are_named_after_the_style() {
        // 横版卡片不带样式名:`wake-cli wrapped` 写的也是它
        assert_eq!(
            Look::ALL.map(|look| file_name(2026, look.poster())),
            [
                "wake-2026-sunburst.png",
                "wake-2026-orbit.png",
                "wake-2026-flow.png",
                "wake-2026.png",
            ]
        );
    }

    #[test]
    fn post_on_x_fills_in_the_sentence_and_the_link() {
        assert_eq!(
            post_url(&sentence(false, 2026)),
            format!("{INTENT}My%202026%20AI%20Wrapped%2C%20made%20with%20Wake.{LINK}"),
        );
        // 中文:每个字按 UTF-8 编码,全角逗号句号也是;年份跟着弹窗那一年
        assert_eq!(
            post_url(&sentence(true, 2025)),
            format!(
                "{INTENT}%E6%88%91%E7%9A%84%202025%20AI%20%E5%B9%B4%E5%BA%A6%E6%80%BB%E7%BB%93\
                 %EF%BC%8C%E7%94%A8%20Wake%20%E7%94%9F%E6%88%90%E3%80%82{LINK}"
            ),
        );
    }

    #[test]
    fn post_on_x_encodes_whatever_means_something_in_a_url() {
        // 空格、换行、逗号与 & # % = + ? / 都编码,只留字母数字与 -._~
        assert_eq!(
            post_url("a&b=c#d%e+f?g/h, -._~\ni"),
            format!("{INTENT}a%26b%3Dc%23d%25e%2Bf%3Fg%2Fh%2C%20-._~%0Ai{LINK}"),
        );
        // 解回来是原文,后面空一行接链接
        let url = post_url(&sentence(true, 2026));
        let text = percent_encoding::percent_decode_str(&url[INTENT.len()..])
            .decode_utf8()
            .unwrap();
        assert_eq!(
            text,
            "我的 2026 AI 年度总结，用 Wake 生成。\n\nhttps://wake.cool"
        );
        assert!(!url[INTENT.len()..].contains(['&', '#', ' ', '\n', ',', '+', '?']));
    }
}
