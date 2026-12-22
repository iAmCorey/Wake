//! 年度总结的三张竖版海报(2026-12-21 定稿,规格与理由见 DESIGN.md「年度总结」):年轮(Sunburst)、
//! 轨道(Orbit)、河流(Flow),1600×2000,只有深底。画面由每天每家的提问数画出来,字的内容
//! 与卡片一致(大数字、四个小数、各家占比)。
//!
//! 几何照示意稿 poster/index.html 里 `ring()` / `wake()` / `stream()` 三个函数抄来(那里还是
//! 2026-12-22 改名前的旧名,顺序对应)。数值一个没改,只有两处是规格另定的:年轮的射线按有活动的
//! 日子的第 95 百分位归一,轨道的弧距按弧数算。
//! 字的位置从示意稿的 CSS 算成基线:基线 = 行顶 + 半个行高 + 0.385 em(WakeCard 的 ascent
//! 1.09、descent 0.32),行高 normal 时就是行顶 + 1.09 em。
//!
//! 画面里只给前三家各自的颜色(`AgentId::glow_color`,卡片的条也用它),其余一律灰;"前三家"与占比条、图例是
//! 同一个名次(`ranked`)

use std::f32::consts::PI;

use super::*;

pub const POSTER_WIDTH: u32 = 1600;
pub const POSTER_HEIGHT: u32 = 2000;

/// 三张海报
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Poster {
    /// 年轮:一天一根射线,围一圈
    Sunburst,
    /// 轨道:一周一道弧,越早越远越大
    Orbit,
    /// 河流:前三家各一条色带,宽窄是那一周的提问数
    Flow,
}

impl Poster {
    pub const ALL: [Poster; 3] = [Poster::Sunburst, Poster::Orbit, Poster::Flow];

    /// 存储时文件名里的那段:`wake-2026-sunburst.png`
    pub fn slug(self) -> &'static str {
        match self {
            Poster::Sunburst => "sunburst",
            Poster::Orbit => "orbit",
            Poster::Flow => "flow",
        }
    }
}

const BG: &str = "#121216";
const FG: &str = "#f4f4f6";
const MUTED: &str = "#a6a6b0";
const DIM: &str = "#7d7d88";
const TRACK: &str = "#26262c";
/// 画面里的月份名
const MONTH_INK: &str = "#6c6c76";
/// 年轮上没有活动的那天
const IDLE_DOT: &str = "#3a3a42";
/// 年轮的圆心、内半径、最长的射线;月份名写在内半径往里 `MONTH_INSET` 处
const SUNBURST_CENTER: (f32, f32) = (800.0, 640.0);
const SUNBURST_R0: f32 = 318.0;
const SUNBURST_RAY: f32 = 262.0;
const MONTH_INSET: f32 = 30.0;
/// 前三家以外的几家
const REST: u32 = 0xC9C9D2;
/// 画面与占比条分几个桶:前三家各一个,其余并一个
const BUCKETS: usize = 4;

/// 河流下面的月份名:基线 850、24px,字顶在基线上 0.729 em(WakeCard 的 cap height)
const MONTH_BASELINE: f32 = 850.0;
const MONTH_SIZE: f32 = 24.0;
const MONTH_TOP: f32 = MONTH_BASELINE - 0.729 * MONTH_SIZE;
/// 河流的色带(连同收尾那段、辉光的实心部分)最低到这里:月份名的字顶再往上空一行字。原来按
/// 520 ± 300 画,中线往右下斜,最宽那周落在右端时会盖住 "Dec" / "Nov"(2026-12-21)
const RIVER_FLOOR: f32 = MONTH_TOP - MONTH_SIZE;
/// 河流可用区域的上沿(不算中线的起伏):就是原来 520 - 300,画面上半截不动
const RIVER_TOP: f32 = 220.0;
/// 中线(`river_mid`)比可用区域的正中最多往下偏多少:斜坡加起伏,一年最多 53 周时(测试里核对)
const RIVER_DRIFT: f32 = 78.0;
/// 可用区域的高,最宽那周撑满它:上沿不动,下沿加上中线往下偏的那一截也到不了 `RIVER_FLOOR`。
/// 比原来的 600 矮了约 90,收的都在下面
const RIVER_HEIGHT: f32 = RIVER_FLOOR - RIVER_TOP - RIVER_DRIFT;

/// 画一张海报:拼 SVG、按 `width` 像素宽出 PNG(高按 4:5)
pub fn render_poster(
    r: &YearReview,
    poster: Poster,
    w: &dyn CardWords,
    width: u32,
) -> Result<Vec<u8>> {
    let scale = width as f32 / POSTER_WIDTH as f32;
    let svg = poster_svg(r, poster, w, scale, true);
    let area = (0.0, 0.0, POSTER_WIDTH as f32, POSTER_HEIGHT as f32);
    rasterize(&svg, area, width)
}

/// 首页卡片与 Insights 横幅上的小图:年轮海报里 (200, 40) 起 1200×1200 那一块,出成 `size` 像素
/// 见方。只画年轮与圆心的大数字、那句话;左上的字标会被裁进这一块的角上,不画(2026-12-21)
pub fn render_sunburst_badge(r: &YearReview, w: &dyn CardWords, size: u32) -> Result<Vec<u8>> {
    let scale = size as f32 / 1200.0;
    let svg = poster_svg(r, Poster::Sunburst, w, scale, false);
    rasterize(&svg, (200.0, 40.0, 1200.0, 1200.0), size)
}

/// 这一年的几家:名次与每个桶的颜色
struct Cast {
    tokens: bool,
    /// 按大数字的口径排好的各家与量
    ranked: Vec<(AgentId, i64)>,
    /// 桶 0..3 是前三家(按名次),3 是其余
    colors: [u32; BUCKETS],
}

impl Cast {
    /// 前三名各自的颜色是 `glow_color`(卡片的条也用它)
    fn of(r: &YearReview) -> Self {
        let tokens = r.tokens > 0;
        let ranked = ranked(r, tokens);
        let mut colors = [REST; BUCKETS];
        for (i, (agent, _)) in ranked.iter().take(3).enumerate() {
            colors[i] = agent.glow_color();
        }
        Self {
            tokens,
            ranked,
            colors,
        }
    }

    /// 前三家画几条(河流的色带数)
    fn leaders(&self) -> usize {
        self.ranked.len().min(3)
    }

    fn bucket(&self, agent: AgentId) -> usize {
        self.rank(agent).min(3)
    }

    /// 一家的名次(0 起;排不上的在最后)
    fn rank(&self, agent: AgentId) -> usize {
        self.ranked
            .iter()
            .position(|(a, _)| *a == agent)
            .unwrap_or(usize::MAX)
    }

    fn color(&self, bucket: usize) -> String {
        format!("#{:06x}", self.colors[bucket])
    }
}

/// 这一年每天各桶的提问数,下标是当年第几天(0 起)。截止日之后都是 0
struct Days {
    year: i32,
    days: Vec<[f32; BUCKETS]>,
    /// 每天画哪个桶的颜色(`winner`):年轮的射线
    day_top: Vec<usize>,
    /// 每周各桶之和,已在第 95 百分位封顶(`capped`):轨道与河流按它画
    weeks: Vec<[f32; BUCKETS]>,
    /// 每周画哪个桶的颜色:轨道的弧
    week_top: Vec<usize>,
    /// 截止日是第几天(这一年过完了是最后一天)
    last: usize,
}

impl Days {
    fn of(r: &YearReview, cast: &Cast) -> Self {
        let count =
            NaiveDate::from_ymd_opt(r.year, 1, 1).map_or(365, |d| d.leap_year() as usize + 365);
        let mut days = vec![[0.0; BUCKETS]; count];
        // 每天各家的提问数,不并组:定那天画谁的颜色
        let mut each: Vec<Vec<(AgentId, f32)>> = vec![Vec::new(); count];
        for (day, agent, n) in &r.daily_agents {
            if day.year() == r.year {
                let d = day.ordinal0() as usize;
                days[d][cast.bucket(*agent)] += *n as f32;
                add(&mut each[d], *agent, *n as f32);
            }
        }
        let last = match r.through.year().cmp(&r.year) {
            std::cmp::Ordering::Equal => r.through.ordinal0() as usize,
            std::cmp::Ordering::Greater => count - 1,
            std::cmp::Ordering::Less => 0,
        };
        let weeks = capped(weekly(&days, last));
        // 每周各家之和,周的分法同 `weekly`(截止日那一周不满 7 天时并进前一周)
        let mut each_week: Vec<Vec<(AgentId, f32)>> = vec![Vec::new(); weeks.len()];
        for (d, agents) in each.iter().enumerate().take(last + 1) {
            for (agent, n) in agents {
                add(&mut each_week[(d / 7).min(weeks.len() - 1)], *agent, *n);
            }
        }
        Self {
            year: r.year,
            days,
            day_top: each.iter().map(|day| winner(cast, day)).collect(),
            weeks,
            week_top: each_week.iter().map(|week| winner(cast, week)).collect(),
            last,
        }
    }
}

/// 周数到截止日那一周为止(`周 = 当年第几天 / 7` 取整),每周各桶之和。截止日那一周不满 7 天时
/// 并进前一周(最后一个点是"前一周 + 这几天"),不单独成一周:只有一两天的量,河流右端会往下收、
/// 最近那道弧会特别细(2026-12-21 用户定)。截止日正好是一周最后一天时不受影响
fn weekly(days: &[[f32; BUCKETS]], last: usize) -> Vec<[f32; BUCKETS]> {
    let mut weeks: Vec<[f32; BUCKETS]> = (0..=last / 7)
        .map(|w| {
            let mut sum = [0.0; BUCKETS];
            for day in &days[w * 7..(w * 7 + 7).min(last + 1).min(days.len())] {
                for (s, n) in sum.iter_mut().zip(day) {
                    *s += n;
                }
            }
            sum
        })
        .collect();
    if last % 7 != 6 && weeks.len() > 1 {
        if let Some(partial) = weeks.pop() {
            if let Some(prev) = weeks.last_mut() {
                prev.iter_mut().zip(partial).for_each(|(p, n)| *p += n);
            }
        }
    }
    weeks
}

/// 按周的总量在有活动的周的第 95 百分位封顶,超过的那一周各家按比例缩:一周特别多,河流不该
/// 在那儿冲成一个尖、其余各周被压扁,轨道的其余弧也不该全变细(2026-12-21 用户定,同年轮的思路)
fn capped(mut weeks: Vec<[f32; BUCKETS]>) -> Vec<[f32; BUCKETS]> {
    let cap = p95(&weeks);
    for week in &mut weeks {
        let n = total(week);
        if n > cap {
            week.iter_mut().for_each(|v| *v *= cap / n);
        }
    }
    weeks
}

fn total(day: &[f32; BUCKETS]) -> f32 {
    day.iter().sum()
}

fn add(list: &mut Vec<(AgentId, f32)>, agent: AgentId, n: f32) {
    match list.iter_mut().find(|(a, _)| *a == agent) {
        Some(slot) => slot.1 += n,
        None => list.push((agent, n)),
    }
}

/// 一天(或一周)画哪个桶的颜色:先在各家之间比出问得最多的那一家(一样多时名次靠前的,同示意稿
/// 的 reduce),再看它在不在前三,不在就是灰色。不能先把前三以外的并成一组再比:第四、五名加起来
/// 多过第一名,那天就画成灰色了
fn winner(cast: &Cast, agents: &[(AgentId, f32)]) -> usize {
    agents
        .iter()
        .filter(|(_, n)| *n > 0.0)
        .min_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then(cast.rank(a.0).cmp(&cast.rank(b.0)))
        })
        .map_or(BUCKETS - 1, |(agent, _)| cast.bucket(*agent))
}

/// 有活动的那些天(或周)里第 95 百分位的提问数(最近秩):年轮的射线按它归一,轨道与河流的
/// 周在这里封顶——一天或一周特别多,不该把其余全压短
fn p95(days: &[[f32; BUCKETS]]) -> f32 {
    let mut active: Vec<f32> = days.iter().map(total).filter(|n| *n > 0.0).collect();
    if active.is_empty() {
        return 1.0;
    }
    active.sort_by(f32::total_cmp);
    let rank = (active.len() as f32 * 0.95).ceil() as usize;
    active[rank.clamp(1, active.len()) - 1]
}

/// 模糊一层用的 filter(区域照示意稿放大到 160%)
fn glow(id: &str, deviation: f32) -> String {
    format!(
        r#"<filter id="{id}" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="{deviation}"/></filter>"#
    )
}

/// 以 (cx, cy) 为圆心、从角 a0 顺时针到 a1 的一段弧
fn arc_path(cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> String {
    let (x0, y0) = (cx + r * a0.cos(), cy + r * a0.sin());
    let (x1, y1) = (cx + r * a1.cos(), cy + r * a1.sin());
    let large = i32::from(a1 - a0 > PI);
    format!("M{x0:.1} {y0:.1}A{r:.1} {r:.1} 0 {large} 1 {x1:.1} {y1:.1}")
}

/// 拼出整张海报的 SVG。`scale` 只决定品牌图先缩到多小再嵌进去。`whole` 为假时只画画面与
/// 大数字(年轮小图用):没有字标、四个小数、占比条、图例与页脚
fn poster_svg(
    r: &YearReview,
    poster: Poster,
    w: &dyn CardWords,
    scale: f32,
    whole: bool,
) -> String {
    let cast = Cast::of(r);
    let days = Days::of(r, &cast);
    let mut c = Canvas::new();
    let _ = write!(
        c.svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{POSTER_WIDTH}" height="{POSTER_HEIGHT}" viewBox="0 0 {POSTER_WIDTH} {POSTER_HEIGHT}"><rect width="{POSTER_WIDTH}" height="{POSTER_HEIGHT}" fill="{BG}"/>"#
    );
    match poster {
        Poster::Sunburst => sunburst(&mut c, &days, &cast, w),
        Poster::Orbit => orbit(&mut c, &days, &cast),
        Poster::Flow => flow(&mut c, &days, &cast, w),
    }

    hero(&mut c, r, w, poster, cast.tokens);
    if !whole {
        c.svg.push_str("</svg>");
        return c.svg;
    }
    // 左上:60px 的 app 图标,隔 20 是 44px 的 "Wake"(行高 62.04,图标在行里居中)
    wake_icon(&mut c.svg, 100.0, 93.02, 60.0);
    c.text(
        180.0,
        139.96,
        Anchor::Start,
        "Wake",
        Style::new(44.0, Face::W650, 0.0, FG),
    );
    facts_row(&mut c, r, w, cast.tokens);
    share(&mut c, w, &cast, scale);
    // 页脚:右下角 wake.cool(左下角的日期范围 2026-12-21 用户说不要)
    let foot = Style::new(34.0, Face::W500, 0.0, DIM);
    c.text(1500.0, 1909.06, Anchor::End, "wake.cool", foot);
    c.svg.push_str("</svg>");
    c.svg
}

/// 年轮:一天一根射线,1 月 1 日在正上方、顺时针,颜色是当天问得最多的那家;没有活动的日子
/// (含截止日之后)在内圈点一个小灰点;两层模糊叠在下面做辉光;月份名写在圈内侧
fn sunburst(c: &mut Canvas, days: &Days, cast: &Cast, w: &dyn CardWords) {
    let ((cx, cy), r0, max_len) = (SUNBURST_CENTER, SUNBURST_R0, SUNBURST_RAY);
    let norm = p95(&days.days);
    let count = days.days.len() as f32;
    let (mut sharp, mut soft, mut dots) = (String::new(), String::new(), String::new());
    for (d, day) in days.days.iter().enumerate() {
        let a = -PI / 2.0 + d as f32 / count * PI * 2.0;
        let (cos, sin) = (a.cos(), a.sin());
        let n = total(day);
        if n <= 0.0 {
            let _ = write!(
                dots,
                r#"<circle cx="{:.1}" cy="{:.1}" r="1.6" fill="{IDLE_DOT}"/>"#,
                cx + cos * (r0 + 3.0),
                cy + sin * (r0 + 3.0)
            );
            continue;
        }
        let len = 10.0 + max_len * (n / norm).min(1.0).powf(0.75);
        let line = format!(
            r#"x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{}""#,
            cx + cos * r0,
            cy + sin * r0,
            cx + cos * (r0 + len),
            cy + sin * (r0 + len),
            cast.color(days.day_top[d])
        );
        let _ = write!(sharp, r#"<line {line} stroke-width="3.4"/>"#);
        let _ = write!(soft, r#"<line {line} stroke-width="8"/>"#);
    }
    let _ = write!(
        c.svg,
        r#"<defs>{}{}</defs><g stroke-linecap="round"><g filter="url(#g2)" opacity=".45">{soft}</g><g filter="url(#g)" opacity=".75">{soft}</g>{sharp}</g>{dots}"#,
        glow("g", 12.0),
        glow("g2", 70.0)
    );
    let label = Style::new(22.0, Face::W500, 0.0, MONTH_INK);
    for m in 0..12u32 {
        let Some(start) = NaiveDate::from_ymd_opt(days.year, m + 1, 1) else {
            continue;
        };
        let a = -PI / 2.0 + (start.ordinal0() as f32 + 2.0) / count * PI * 2.0;
        let rr = r0 - MONTH_INSET;
        c.text(
            cx + a.cos() * rr,
            cy + a.sin() * rr + 8.0,
            Anchor::Middle,
            &w.month(m),
            label,
        );
    }
}

/// 轨道:右上角的亮点是"今天",身后每一周一道弧,越早的越远越大,只画背向亮点的那段,所有弧的
/// 包络是一个 V 形;线宽与不透明度随那一周的提问数,颜色是那一周问得最多的那家;整组用竖向渐变
/// mask 在 40%–60% 高度之间淡出
fn orbit(c: &mut Canvas, days: &Days, cast: &Cast) {
    let (ox, oy) = (1340.0, 214.0);
    let ang = 157.0 * PI / 180.0;
    let (ux, uy) = (ang.cos(), ang.sin());
    let weeks = &days.weeks;
    let last = weeks.len() - 1;
    // 弧距按弧数算:示意稿 51 道、28px;1 月看去年整年是 53 道
    let s = 1430.0 / weeks.len() as f32;
    let (spread, half) = ((23.0 * PI / 180.0).sin(), 119.0 * PI / 180.0);
    let peak = weeks.iter().map(total).fold(0.0, f32::max);
    let (mut sharp, mut soft) = (String::new(), String::new());
    for (w, week) in weeks.iter().enumerate() {
        let n = total(week);
        if n <= 0.0 {
            continue;
        }
        let k = (last - w) as f32;
        let (cx, cy) = (ox + ux * (k + 1.0) * s, oy + uy * (k + 1.0) * s);
        let r = (k + 1.0) * s * spread + 4.0;
        let a = (n / peak).powf(0.8);
        let color = cast.color(days.week_top[w]);
        let (width, opacity) = (1.4 + 6.5 * a, 0.3 + 0.7 * a);
        let d = arc_path(cx, cy, r, ang - half, ang + half);
        let _ = write!(
            sharp,
            r#"<path d="{d}" stroke="{color}" stroke-width="{width:.1}" stroke-opacity="{opacity:.2}"/>"#
        );
        let _ = write!(
            soft,
            r#"<path d="{d}" stroke="{color}" stroke-width="{:.1}" stroke-opacity="{:.2}"/>"#,
            width * 2.2,
            opacity * 0.6
        );
    }
    let _ = write!(
        c.svg,
        r##"<defs>{}{}<linearGradient id="fade" x1="0" y1="0" x2="0" y2="1"><stop offset=".4" stop-color="#fff"/><stop offset=".6" stop-color="#000"/></linearGradient><mask id="m"><rect width="1600" height="2000" fill="url(#fade)"/></mask><radialGradient id="spark"><stop offset="0" stop-color="#fff"/><stop offset=".16" stop-color="#e9e2ff" stop-opacity=".9"/><stop offset="1" stop-color="#a996ff" stop-opacity="0"/></radialGradient></defs><g mask="url(#m)" fill="none" stroke-linecap="round"><g filter="url(#g2)" opacity=".4">{soft}</g><g filter="url(#g)" opacity=".7">{soft}</g>{sharp}</g><circle cx="{ox}" cy="{oy}" r="110" fill="url(#spark)" opacity=".9"/><circle cx="{ox}" cy="{oy}" r="8" fill="#fff"/>"##,
        glow("g", 10.0),
        glow("g2", 70.0)
    );
}

/// Catmull-Rom 过这些点的三次贝塞尔(接在一个 M 后面)。控制点不低过 `floor`:点都在它上面时,
/// 曲线落在控制点围出的凸包里,整条也就不低过它(两周一高一低时 Catmull-Rom 会往外冲一点)
fn smooth(points: &[(f32, f32)], floor: f32) -> String {
    let mut d = String::new();
    for i in 0..points.len().saturating_sub(1) {
        let p0 = points[i.saturating_sub(1)];
        let (p1, p2) = (points[i], points[i + 1]);
        let p3 = *points.get(i + 2).unwrap_or(&p2);
        let _ = write!(
            d,
            "C{:.1} {:.1} {:.1} {:.1} {:.1} {:.1}",
            p1.0 + (p2.0 - p0.0) / 6.0,
            (p1.1 + (p2.1 - p0.1) / 6.0).min(floor),
            p2.0 - (p3.0 - p1.0) / 6.0,
            (p2.1 - (p3.1 - p1.1) / 6.0).min(floor),
            p2.0,
            p2.1
        );
    }
    d
}

/// 河流:前三家各一条色带,从 1 月流到今天,宽窄是那一周的提问数(先做 1-2-1 平滑),最宽那周撑满
/// 可用区域(`RIVER_HEIGHT`),以中线上下对称堆叠,最低不过月份名上面那一行空(`RIVER_FLOOR`);
/// 从上到下是第三家、第一家、第二家。右端收成一点、点上亮点;
/// 每条带五根细的流线、上沿一条亮线;左半边罩一层由底色到透明的渐变(越早越暗)
fn flow(c: &mut Canvas, days: &Days, cast: &Cast, w: &dyn CardWords) {
    let weeks = &days.weeks;
    let last = weeks.len() - 1;
    let smoothed: Vec<[f32; BUCKETS]> = (0..weeks.len())
        .map(|i| {
            let mut out = [0.0; BUCKETS];
            let mut weight = 0.0;
            for (j, week) in weeks
                .iter()
                .enumerate()
                .take(i + 2)
                .skip(i.saturating_sub(1))
            {
                let wt = if j == i { 2.0 } else { 1.0 };
                for (slot, n) in out.iter_mut().zip(week) {
                    *slot += n * wt;
                }
                weight += wt;
            }
            out.map(|n| n / weight)
        })
        .collect();
    let order: Vec<usize> = [2, 0, 1]
        .into_iter()
        .filter(|b| *b < cast.leaders())
        .collect();
    let step = 1560.0 / last.max(1) as f32;
    let x = |i: f32| -30.0 + i * step;
    if let Some(edges) = band_edges(&smoothed, &order) {
        let tip = (
            x(last as f32) + 46.0,
            (edges[0][last] + edges[order.len()][last]) / 2.0,
        );
        let line = |f: f32, j: usize| -> Vec<(f32, f32)> {
            (0..smoothed.len())
                .map(|i| {
                    (
                        x(i as f32),
                        edges[j][i] + f * (edges[j + 1][i] - edges[j][i]),
                    )
                })
                .collect()
        };
        let (mut bands, mut soft, mut flow, mut grads) =
            (String::new(), String::new(), String::new(), String::new());
        for (j, bucket) in order.iter().enumerate() {
            let color = cast.color(*bucket);
            let top_edge = line(0.0, j);
            let mut bottom = line(1.0, j);
            bottom.reverse();
            let d = format!(
                "M{:.1} {:.1}{}L{:.1} {:.1}L{:.1} {:.1}{}Z",
                top_edge[0].0,
                top_edge[0].1,
                smooth(&top_edge, RIVER_FLOOR),
                tip.0,
                tip.1,
                bottom[0].0,
                bottom[0].1,
                smooth(&bottom, RIVER_FLOOR)
            );
            let _ = write!(bands, r#"<path d="{d}" fill="url(#f{bucket})"/>"#);
            let _ = write!(soft, r#"<path d="{d}" fill="{color}"/>"#);
            for f in [0.16, 0.33, 0.5, 0.67, 0.84] {
                let l = line(f, j);
                let _ = write!(
                    flow,
                    r##"<path d="M{:.1} {:.1}{}L{:.1} {:.1}" stroke="#fff" stroke-opacity=".09" stroke-width="1.4" fill="none"/>"##,
                    l[0].0,
                    l[0].1,
                    smooth(&l, RIVER_FLOOR),
                    tip.0,
                    tip.1
                );
            }
            let _ = write!(
                flow,
                r##"<path d="M{:.1} {:.1}{}L{:.1} {:.1}" stroke="#fff" stroke-opacity=".42" stroke-width="1.6" fill="none"/>"##,
                top_edge[0].0,
                top_edge[0].1,
                smooth(&top_edge, RIVER_FLOOR),
                tip.0,
                tip.1
            );
            let _ = write!(
                grads,
                r#"<linearGradient id="f{bucket}" gradientUnits="userSpaceOnUse" x1="0" y1="180" x2="0" y2="840"><stop offset="0" stop-color="{color}"/><stop offset="1" stop-color="{color}" stop-opacity=".5"/></linearGradient>"#
            );
        }
        let _ = write!(
            c.svg,
            r##"<defs>{}{grads}<linearGradient id="age" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="{BG}" stop-opacity=".55"/><stop offset=".5" stop-color="{BG}" stop-opacity="0"/></linearGradient><radialGradient id="spark"><stop offset="0" stop-color="#fff"/><stop offset=".2" stop-color="#e4dcff" stop-opacity=".8"/><stop offset="1" stop-color="#a996ff" stop-opacity="0"/></radialGradient></defs><g filter="url(#g2)" opacity=".7">{soft}</g>{bands}{flow}<rect width="1600" height="900" fill="url(#age)"/><circle cx="{:.1}" cy="{:.1}" r="70" fill="url(#spark)"/><circle cx="{:.1}" cy="{:.1}" r="6" fill="#fff"/>"##,
            glow("g2", 46.0),
            tip.0,
            tip.1,
            tip.0,
            tip.1
        );
    }
    // 月份名在 y=850,落在这个月 1 号那一周的位置;一月不写(示意稿从二月写起),截止日之后的不写
    let label = Style::new(MONTH_SIZE, Face::W500, 0.0, MONTH_INK);
    for m in 1..12u32 {
        let Some(start) = NaiveDate::from_ymd_opt(days.year, m + 1, 1) else {
            continue;
        };
        let at = start.ordinal0() as usize;
        if at > days.last {
            break;
        }
        c.text(
            x(at as f32 / 7.0) + 8.0,
            MONTH_BASELINE,
            Anchor::Start,
            &w.month(m),
            label,
        );
    }
}

/// 大数字与它下面那句,三张的位置不同:年轮放圆心居中(210px),轨道右对齐、落在轨道右下的
/// 空处,河流左对齐。单位 0.56 em(中文"亿""万"是 0.5 em 的细体)。字距 -0.02 em 是在大数字上
/// 定的,单位继承的是同一个像素值。万一长得超出能放的宽度,整体按比例缩(同卡片)
fn hero(c: &mut Canvas, r: &YearReview, w: &dyn CardWords, poster: Poster, tokens: bool) {
    // (数字字号, 能放多宽, 对齐到哪、怎么对齐, 那句的字号、位置与对齐)。年轮的大数字别碰到圈
    // 内侧的月份名(左右各留出一个月份名的宽)
    let (size, room, at, anchor, line_size, line_at, line_anchor) = match poster {
        Poster::Sunburst => (
            210.0,
            2.0 * (SUNBURST_R0 - MONTH_INSET - 30.0),
            (SUNBURST_CENTER.0, 666.95),
            Anchor::Middle,
            42.0,
            (SUNBURST_CENTER.0, 737.98),
            Anchor::Middle,
        ),
        Poster::Orbit => (
            330.0,
            1400.0,
            (1500.0, 1062.35),
            Anchor::End,
            62.0,
            (1494.0, 1172.18),
            Anchor::End,
        ),
        Poster::Flow => (
            330.0,
            1408.0,
            (92.0, 1162.35),
            Anchor::Start,
            62.0,
            (102.0, 1272.18),
            Anchor::Start,
        ),
    };
    let numbers = w.numbers();
    let number = big(r, tokens, numbers);
    // 单位:拉丁 0.56 em、隔 0.03 em;中文 0.5 em 的细体、隔 0.06 em
    let (ratio, gap, cjk_weight) = match number.unit.chars().any(is_wide) {
        true => (0.5, 0.06, 300),
        false => (0.56, 0.03, Face::Wide800.weight()),
    };
    let u = size * ratio;
    let look = BigNumber {
        digits: Style::new(size, Face::Wide800, -0.02, FG),
        unit: Style::new(u, Face::Wide800, -0.02 * size / u, FG).cjk_weight(cjk_weight),
        gap: gap * u,
    };
    c.big_number(at, anchor, &number, look, room);
    let line = Style::new(line_size, Face::W500, 0.0, MUTED);
    c.text(
        line_at.0,
        line_at.1,
        line_anchor,
        &w.headline(r.year, tokens),
        line,
    );
}

/// 四个小数一行:左 100、上 1366,一个隔一个 84;数字 80px,标签 36px。模型名放不下就缩字
/// (最小 55px,与卡片 26/38 同比例),再不行截断,整行不出 1400 宽
fn facts_row(c: &mut Canvas, r: &YearReview, w: &dyn CardWords, tokens: bool) {
    let value = Style::new(80.0, Face::W700, 0.0, FG);
    let label = Style::new(36.0, Face::W400, 0.0, MUTED);
    let mut x = 100.0;
    for (v, l) in &facts(r, w, tokens) {
        c.text(x, 1436.8, Anchor::Start, v, value);
        c.text(x, 1501.24, Anchor::Start, l, label);
        x += c.width(v, value).max(c.width(l, label)) + 84.0;
    }
    if let Some(model) = &r.top_model {
        let (st, text) = c.fit(model, value, 55.0, 1500.0 - x);
        c.text(x, 1436.8, Anchor::Start, &text, st);
        c.text(x, 1501.24, Anchor::Start, &w.top_model(), label);
    }
}

/// 占比条与图例。条:左 100、上 1612,1400×26、圆角 13,段间距 5,前三家各一段、其余并一段(灰)。
/// 图例:上 1680,四项两端对齐(图标 44 + 名字 + 数值,隔 16);第四项是 "+N" 小方块 + "N more",
/// 恰好四家时四家全列;少于四家有几家列几家、靠左排
fn share(c: &mut Canvas, w: &dyn CardWords, cast: &Cast, scale: f32) {
    let numbers = w.numbers();
    let list = &cast.ranked;
    if list.is_empty() {
        return;
    }

    // 条
    let mut parts: Vec<(i64, usize)> = list
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, (_, v))| (*v, i))
        .collect();
    let rest: i64 = list.iter().skip(3).map(|(_, v)| v).sum();
    if rest > 0 {
        parts.push((rest, 3));
    }
    let sum: i64 = parts.iter().map(|(v, _)| v).sum();
    let room = 1400.0 - 5.0 * (parts.len() - 1) as f32;
    let mut x = 100.0;
    for (v, bucket) in &parts {
        let width = room * *v as f32 / sum.max(1) as f32;
        let _ = write!(
            c.svg,
            r#"<rect x="{x:.2}" y="1612" width="{width:.2}" height="26" rx="{:.2}" fill="{}"/>"#,
            (width / 2.0).min(13.0),
            cast.color(*bucket)
        );
        x += width + 5.0;
    }

    // 图例
    let entries = leaders(list, 4);
    let names: Vec<String> = entries.iter().map(|e| e.name(w)).collect();
    let values: Vec<String> = entries
        .iter()
        .map(|e| amount(e.value, cast.tokens, numbers))
        .collect();
    let Legend {
        name,
        value,
        item_w,
        gap,
    } = legend(c, &names, &values);
    let chip = Style::new(22.0, Face::W700, 0.0, MUTED);
    let mut x = 100.0;
    for (((e, n), v), width) in entries.iter().zip(&names).zip(&values).zip(&item_w) {
        match e.lead {
            Lead::Agent(agent) => brand_image(&mut c.svg, agent, x, 1683.38, 44.0, scale),
            Lead::More(count) => {
                let _ = write!(
                    c.svg,
                    r#"<rect x="{x:.2}" y="1683.38" width="44" height="44" rx="10" fill="{TRACK}"/>"#
                );
                c.text(
                    x + 22.0,
                    1713.85,
                    Anchor::Middle,
                    &format!("+{count}"),
                    chip,
                );
            }
        }
        let name_x = x + 60.0;
        c.text(name_x, 1719.24, Anchor::Start, n, name);
        let value_x = name_x + c.width(n, name) + 16.0;
        c.text(value_x, 1719.24, Anchor::Start, v, value);
        x += width + gap;
    }
}

/// 河流第 i 周的中线(一共 `last + 1` 周):可用区域的正中,从左往右缓缓往下,带一点起伏
fn river_mid(i: usize, last: usize) -> f32 {
    RIVER_TOP + RIVER_HEIGHT / 2.0 + river_drift(i, last)
}

/// 中线比可用区域的正中偏多少(往下为正)
fn river_drift(i: usize, last: usize) -> f32 {
    (i as f32 - last as f32 / 2.0) * 2.2 + (i as f32 / 7.5).sin() * 34.0
}

/// 河流各条带的边:`edges[j][i]` 是第 i 周第 j 条边的 y,从上往下。只画 `order` 里那几个桶(前三家):
/// 中线两边对称、最宽那周撑满 `RIVER_HEIGHT`,都按画出来的这几条带算——其余那组(灰色)不画,算进去的话它越多,
/// 河流越偏离中线,只有它们的那几周色带会挤成一条线、跑到中线外面。一条带都没得画时给 None
fn band_edges(smoothed: &[[f32; BUCKETS]], order: &[usize]) -> Option<Vec<Vec<f32>>> {
    let drawn = |week: &[f32; BUCKETS]| order.iter().map(|b| week[*b]).sum::<f32>();
    let peak = smoothed.iter().map(drawn).fold(0.0, f32::max);
    if peak <= 0.0 || order.is_empty() {
        return None;
    }
    let height = RIVER_HEIGHT;
    let last = smoothed.len().saturating_sub(1);
    let mut edges = vec![Vec::with_capacity(smoothed.len()); order.len() + 1];
    for (i, week) in smoothed.iter().enumerate() {
        let mut y = river_mid(i, last) - drawn(week) / peak * height / 2.0;
        edges[0].push(y);
        for (j, bucket) in order.iter().enumerate() {
            y += week[*bucket] / peak * height;
            edges[j + 1].push(y);
        }
    }
    Some(edges)
}

/// 图例的字与排法
struct Legend {
    name: Style,
    value: Style,
    /// 每项多宽(图标 44 + 16 + 名字 + 16 + 数值)
    item_w: Vec<f32>,
    /// 项与项之间
    gap: f32,
}

/// 图例怎么排进 1400 宽:四项两端对齐;少于四项靠左、项距 84,放不下就缩项距。项距缩到 32 还放不下
/// (名字都长),就把名字与数值的字一起缩(最小 0.6 倍)
fn legend(c: &mut Canvas, names: &[String], values: &[String]) -> Legend {
    let mut name = Style::new(36.0, Face::W600, 0.0, FG);
    let mut value = Style::new(36.0, Face::W500, 0.0, MUTED);
    let widths = |c: &mut Canvas, name: Style, value: Style| -> Vec<f32> {
        names
            .iter()
            .zip(values)
            .map(|(n, v)| 44.0 + 16.0 + c.width(n, name) + 16.0 + c.width(v, value))
            .collect()
    };
    let mut item_w = widths(c, name, value);
    let n = item_w.len();
    let gaps = n.saturating_sub(1) as f32;
    let used: f32 = item_w.iter().sum();
    if used + 32.0 * gaps > 1400.0 {
        let text: f32 = item_w.iter().map(|w| w - 76.0).sum();
        let k = ((1400.0 - 32.0 * gaps - 76.0 * n as f32) / text).max(0.6);
        name = name.sized(36.0 * k);
        value = value.sized(36.0 * k);
        item_w = widths(c, name, value);
    }
    let room = 1400.0 - item_w.iter().sum::<f32>();
    let gap = match n {
        4 => room / 3.0,
        _ => (room / gaps.max(1.0)).min(84.0),
    };
    Legend {
        name,
        value,
        item_w,
        gap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, m, d).unwrap()
    }

    /// 1 月 1 日到截止日每天都问过,几家轮着来
    fn review(through: NaiveDate, agents: &[AgentId]) -> YearReview {
        let start = day(through.year(), 1, 1);
        let mut daily = Vec::new();
        let mut daily_agents = Vec::new();
        for (i, date) in start.iter_days().take_while(|d| *d <= through).enumerate() {
            let n = 1 + (i % 7) as i64;
            daily.push((date, n));
            if !agents.is_empty() {
                daily_agents.push((date, agents[i % agents.len()], n));
            }
        }
        YearReview {
            year: through.year(),
            through,
            prompts: daily.iter().map(|(_, n)| n).sum(),
            sessions: 120,
            tokens: 2_400_000_000,
            daily,
            daily_agents,
            top_model: Some("claude-fable-5".into()),
            agents: agents
                .iter()
                .enumerate()
                .map(|(i, agent)| AgentYear {
                    agent: *agent,
                    sessions: 10,
                    tokens: 1_000_000_000 / (i as i64 + 1),
                })
                .collect(),
        }
    }

    fn svg(r: &YearReview, poster: Poster) -> String {
        let svg = poster_svg(r, poster, &English, 1.0, true);
        usvg::Tree::from_str(&svg, &options()).expect("the poster parses as SVG");
        svg
    }

    /// 只看画面那段:左上角嵌进来的 app 图标自己也有 path 与渐变
    fn art(svg: &str) -> &str {
        &svg[..svg.find("<svg x=").unwrap()]
    }

    const MANY: [AgentId; 5] = [
        AgentId::ClaudeCode,
        AgentId::Codex,
        AgentId::Cursor,
        AgentId::Gemini,
        AgentId::Kimi,
    ];

    #[test]
    fn every_poster_is_valid_svg_and_the_png_is_1600_by_2000() {
        let r = review(day(2026, 12, 20), &MANY);
        for poster in Poster::ALL {
            let svg = svg(&r, poster);
            assert!(svg.contains(">2 more<"), "五家:前三家 + 并成一项的两家");
            assert!(
                svg.contains(">wake.cool<") && !svg.contains("Jan 1"),
                "页脚只有 wake.cool"
            );
        }
        let png = render_poster(&r, Poster::Flow, &English, POSTER_WIDTH).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let dim = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        assert_eq!((dim(16), dim(20)), (POSTER_WIDTH, POSTER_HEIGHT));
    }

    #[test]
    fn rays_and_arcs_follow_the_through_date() {
        // 年轮一天一根:截止日之前是射线,之后是小灰点,加起来是这一年的天数
        let rays = |svg: &str| svg.matches(r#"stroke-width="3.4""#).count();
        let dots = |svg: &str| svg.matches(r#"r="1.6""#).count();
        let sunburst = svg(&review(day(2026, 12, 20), &MANY), Poster::Sunburst);
        assert_eq!((rays(&sunburst), dots(&sunburst)), (354, 11));
        let leap = svg(&review(day(2028, 12, 31), &MANY), Poster::Sunburst);
        assert_eq!((rays(&leap), dots(&leap)), (366, 0));

        // 轨道一周一道弧(每道三条 path:两层辉光各一条、实线一条)。截止日那一周不满 7 天时并进
        // 前一周:12 月 9 日是一周最后一天(第 49 周),12 月 10 日多出的一天并进去,仍是 49 道;
        // 12 月 20 日是 50 道,看去年整年(12 月 31 日单出一天)是 52 道
        let arcs = |through| {
            let svg = svg(&review(through, &MANY), Poster::Orbit);
            art(&svg).matches("<path d=\"M").count() / 3
        };
        assert_eq!(arcs(day(2026, 12, 9)), 49);
        assert_eq!(arcs(day(2026, 12, 10)), 49);
        assert_eq!(arcs(day(2026, 12, 20)), 50);
        assert_eq!(arcs(day(2025, 12, 31)), 52);
    }

    #[test]
    fn one_agent_or_none_still_draws() {
        let one = review(day(2026, 12, 20), &[AgentId::Codex]);
        for poster in Poster::ALL {
            svg(&one, poster);
        }
        let flow = svg(&one, Poster::Flow);
        assert_eq!(
            art(&flow).matches(r#"fill="url(#f"#).count(),
            1,
            "一家只有一条色带"
        );
        assert!(!flow.contains("more<"), "一家不出 \"N more\"");

        let mut no_tokens = review(day(2026, 12, 20), &MANY);
        no_tokens.tokens = 0;
        no_tokens.agents.iter_mut().for_each(|a| a.tokens = 0);
        assert!(svg(&no_tokens, Poster::Sunburst).contains(">prompts<"));

        let empty = YearReview {
            year: 2026,
            through: day(2026, 12, 20),
            ..Default::default()
        };
        for poster in Poster::ALL {
            svg(&empty, poster);
            svg(&YearReview::default(), poster);
        }
    }

    #[test]
    fn a_busy_week_does_not_flatten_the_rest() {
        // 40 周每周 10 次,一周 1000 次:封顶后那一周与其余各周一样多,各家按比例缩
        let mut weeks = vec![[10.0, 0.0, 0.0, 0.0]; 40];
        weeks[20] = [600.0, 400.0, 0.0, 0.0];
        let weeks = capped(weeks);
        assert_eq!(total(&weeks[3]), 10.0);
        assert_eq!(total(&weeks[20]), 10.0);
        assert_eq!(weeks[20][0] / weeks[20][1], 1.5);

        // 画出来:每天 1 次、有一天 500 次,轨道其余各周的弧仍是最粗的那档(1.4 + 6.5)
        let mut r = review(day(2026, 12, 20), &MANY);
        r.daily_agents.iter_mut().for_each(|d| d.2 = 1);
        r.daily_agents[100].2 = 500;
        let orbit = svg(&r, Poster::Orbit);
        assert!(art(&orbit).matches(r#"stroke-width="7.9""#).count() >= 48);
    }

    #[test]
    fn a_short_last_week_joins_the_one_before() {
        // 每天 1 次:截止日 12 月 20 日(第 353 天)那一周只有 4 天,并进前一周成 11;
        // 一周最后一天(第 342 天,12 月 9 日)截止时最后一周就是满的 7
        let days = vec![[1.0, 0.0, 0.0, 0.0]; 365];
        let weeks = weekly(&days, 353);
        assert_eq!(weeks.len(), 50);
        assert_eq!(total(&weeks[49]), 11.0);
        assert!(weeks[..49].iter().all(|w| total(w) == 7.0));
        let weeks = weekly(&days, 342);
        assert_eq!((weeks.len(), total(&weeks[48])), (49, 7.0));
        // 1 月头几天截止,没有前一周可并
        assert_eq!(weekly(&days, 2).len(), 1);
    }

    #[test]
    fn the_sunburst_badge_is_square_and_has_no_wordmark() {
        let r = review(day(2026, 12, 20), &MANY);
        let svg = poster_svg(&r, Poster::Sunburst, &English, 1.0, false);
        usvg::Tree::from_str(&svg, &options()).unwrap();
        assert!(
            !svg.contains(">Wake<") && !svg.contains("<svg x="),
            "不带字标与图标"
        );
        assert!(svg.contains(">tokens in 2026<"), "圆心那句话留着");
        let png = render_sunburst_badge(&r, &English, 100).unwrap();
        let dim = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        assert_eq!((dim(16), dim(20)), (100, 100));
    }

    /// 前三家按 token 是 Claude Code / Codex / OpenClaw;Cursor、Gemini 不记 token,并进灰色那组
    fn crowd(days: &[(AgentId, i64)]) -> YearReview {
        let through = day(2026, 1, 7);
        let daily_agents: Vec<_> = days
            .iter()
            .map(|(a, n)| (day(2026, 1, 1), *a, *n))
            .collect();
        YearReview {
            year: 2026,
            through,
            daily: vec![(day(2026, 1, 1), days.iter().map(|(_, n)| n).sum())],
            daily_agents,
            tokens: 300,
            agents: [AgentId::ClaudeCode, AgentId::Codex, AgentId::Openclaw]
                .into_iter()
                .enumerate()
                .map(|(i, agent)| AgentYear {
                    agent,
                    sessions: 1,
                    tokens: 100 - i as i64,
                })
                .chain([AgentId::Cursor, AgentId::Gemini].map(|agent| AgentYear {
                    agent,
                    sessions: 1,
                    tokens: 0,
                }))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_color_of_a_day_is_its_busiest_single_agent() {
        // 第一名问了 10 次,前三以外的两家各 6 次:合起来 12 次,但当天最多的还是 Claude Code
        let r = crowd(&[
            (AgentId::ClaudeCode, 10),
            (AgentId::Cursor, 6),
            (AgentId::Gemini, 6),
        ]);
        let cast = Cast::of(&r);
        let days = Days::of(&r, &cast);
        assert_eq!(days.day_top[0], 0);
        assert_eq!(days.week_top[0], 0);
        assert_eq!(days.days[0], [10.0, 0.0, 0.0, 12.0], "射线长短仍按当天总数");
        // 前三以外的一家自己最多,才是灰色
        let r = crowd(&[(AgentId::ClaudeCode, 5), (AgentId::Cursor, 6)]);
        let cast = Cast::of(&r);
        assert_eq!(Days::of(&r, &cast).day_top[0], 3);
        // 一样多时名次靠前的
        let r = crowd(&[(AgentId::Codex, 4), (AgentId::ClaudeCode, 4)]);
        let cast = Cast::of(&r);
        assert_eq!(Days::of(&r, &cast).day_top[0], 0);
    }

    #[test]
    fn the_river_stays_on_its_midline_whatever_the_rest_did() {
        // 第 0 周只有前三家,第 1 周前三家加不少灰色那组,第 2 周只有灰色那组
        let smoothed = [
            [30.0, 20.0, 10.0, 0.0],
            [30.0, 20.0, 10.0, 90.0],
            [0.0, 0.0, 0.0, 50.0],
        ];
        let order = [2, 0, 1];
        let edges = band_edges(&smoothed, &order).unwrap();
        for i in 0..smoothed.len() {
            let (top, bottom) = (edges[0][i], edges[order.len()][i]);
            assert!(
                ((top + bottom) / 2.0 - river_mid(i, 2)).abs() < 1e-3,
                "第 {i} 周以中线对称"
            );
        }
        // 最宽的那周正好撑满可用区域:灰色那组不画,也不占高度
        assert!((edges[3][0] - edges[0][0] - RIVER_HEIGHT).abs() < 1e-3);
        assert_eq!(edges[0][2], edges[3][2], "只有灰色那组的一周收成一条线");
        assert!(band_edges(&[[0.0, 0.0, 0.0, 9.0]], &order).is_none());
    }

    #[test]
    fn the_river_never_reaches_the_month_names() {
        // 规矩本身:色带最低处离月份名的字顶空一行字;中线往下偏得再多(一年最多 53 周)也在
        // `RIVER_DRIFT` 以内,最宽那周的下沿就到不了 `RIVER_FLOOR`
        assert!(MONTH_TOP - RIVER_FLOOR >= MONTH_SIZE - 1e-3);
        for weeks in 1..=53 {
            for i in 0..weeks {
                assert!(
                    river_drift(i, weeks - 1) <= RIVER_DRIFT,
                    "{weeks} 周的第 {i} 周"
                );
            }
        }
        // 画出来的:色带、辉光、流线每条 path 的每个点与控制点都不低过 `RIVER_FLOOR`(控制点在
        // 上面,贝塞尔曲线就在上面)。几种最容易往下冲的数据:越往后越多、隔几周一高一低、
        // 一整年、闰年、刚到 3 月、只有一家
        let shaped = |through: NaiveDate, shape: &dyn Fn(usize) -> i64| {
            let mut r = review(through, &MANY);
            for (i, d) in r.daily_agents.iter_mut().enumerate() {
                d.2 = shape(i);
            }
            r
        };
        let cases = [
            shaped(day(2026, 12, 20), &|i| 1 + (i / 7) as i64),
            shaped(day(2026, 12, 20), &|i| ((i / 14) % 2 * 40) as i64),
            shaped(day(2026, 12, 20), &|i| 1 + 59 * i64::from((i / 7) % 3 == 0)),
            shaped(day(2025, 12, 31), &|i| 1 + (i / 7) as i64),
            shaped(day(2028, 12, 31), &|i| if i > 300 { 50 } else { 2 }),
            shaped(day(2026, 3, 1), &|i| 1 + i as i64),
            review(day(2026, 12, 20), &[AgentId::Codex]),
        ];
        for r in &cases {
            let svg = svg(r, Poster::Flow);
            let mut paths = 0;
            for d in art(&svg).split(" d=\"").skip(1) {
                let d = &d[..d.find('"').unwrap()];
                let numbers: Vec<f32> = d
                    .split(|c: char| c.is_ascii_alphabetic() || c == ' ')
                    .filter(|n| !n.is_empty())
                    .map(|n| n.parse().unwrap())
                    .collect();
                for y in numbers.iter().skip(1).step_by(2) {
                    assert!(*y <= RIVER_FLOOR + 0.05, "y = {y},截止 {}", r.through);
                }
                paths += 1;
            }
            assert!(paths > 0);
        }
    }

    #[test]
    fn a_legend_of_three_long_names_still_fits() {
        let mut c = Canvas::new();
        let names: Vec<String> = ["DeepSeek Harness", "Hermes Agent", "Claude Code"]
            .map(String::from)
            .into();
        let values = vec!["9999 万".to_string(); 3];
        let l = legend(&mut c, &names, &values);
        let right = 100.0 + l.item_w.iter().sum::<f32>() + 2.0 * l.gap;
        assert!(right <= 1500.5, "右缘 {right} 出了画布");
        assert!(l.gap >= 32.0 - 1e-3);
        assert!(
            l.gap < 84.0 || l.name.size < 36.0,
            "原来的排法(字 36、项距 84)放不下这三项"
        );
        // 放得下的照旧:字 36、项距 84
        let short: Vec<String> = ["Codex", "Cursor"].map(String::from).into();
        let l = legend(&mut c, &short, &["1.2B".into(), "3M".into()]);
        assert_eq!((l.gap, l.name.size), (84.0, 36.0));
    }

    #[test]
    fn a_busy_day_does_not_shorten_the_rest() {
        // 年轮按第 95 百分位归一:一天 1000 次,其余照样有长有短
        let mut days = vec![[0.0; BUCKETS]; 365];
        for (i, d) in days.iter_mut().enumerate().take(100) {
            d[0] = (i % 10 + 1) as f32;
        }
        days[50][0] = 1000.0;
        assert_eq!(p95(&days), 10.0);
    }
}
