//! 年度总结(Year in review):一年里在各家 coding agent 上的用量,画成一张 1600×900 的卡片或三张
//! 1600×2000 的竖版海报之一(`poster`),让用户自己拿去分享。
//!
//! **数字只来自本机**:索引(`Store::year_activity`)加上 Claude Code 的输入历史
//! (`<Claude home>/history.jsonl`)。Claude Code 默认约 30 天清一次旧转录,Wake 跟着磁盘删行,
//! 只看索引会把一年的提问少算一半——2026-12 在作者机器上,索引里 8,884 次提问,补上输入历史是
//! 18,184 次。输入历史只记命令行里敲的话(桌面端不写它),每行 display / timestamp / project /
//! sessionId:补得回提问、天数与会话数,补不回 token 与模型。
//!
//! **出图也在本机**:按固定版式拼 SVG,用 resvg(gpui 画图标用的同一份)转成 PNG。界面与
//! `wake-cli wrapped` 出的是同样的四种图(`Look`)。wake-core 不做 i18n:图上的字由调用方
//! 经 `CardWords` 给,界面按界面语言,wake-cli 用 `English`。版式的出处是 2026-12-20(卡片)与
//! 12-21(海报)定稿的示意稿,规格与理由在 DESIGN.md「年度总结」

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context as _, Result};
use base64::Engine as _;
use chrono::{Datelike as _, NaiveDate, TimeZone as _};
use resvg::{tiny_skia, usvg};

use crate::adapters::parse_utils::{epoch_ms, jsonl_rows};
use crate::adapters::AgentAdapter;
use crate::db::{Store, YearActivity};
use crate::models::{local_ms, AgentId};
use crate::text::{plural, thousands};

mod poster;
use poster::{render_poster, POSTER_HEIGHT, POSTER_WIDTH};
pub use poster::{render_sunburst_badge, Poster};

/// 一年的用量
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct YearReview {
    pub year: i32,
    /// 数到哪一天:这一年还没过完时是今天
    pub through: NaiveDate,
    /// 主线用户提问(索引 + 从输入历史补回的)
    pub prompts: i64,
    /// 这一年新开的会话(自己开的;从输入历史补回的按 sessionId 计)
    pub sessions: i64,
    /// 这一年新开的会话用掉的 token(子代理的也算)。补回的会话没有 token,这个数只会偏低
    pub tokens: i64,
    /// (日, 提问数),升序。热力图、活跃天数、最长连续都从它来
    pub daily: Vec<(NaiveDate, i64)>,
    /// (日, agent, 提问数),按日、agent 升序:海报的画面(每天、每周哪家问得最多)从它来。
    /// 从输入历史补回的提问算 Claude Code
    pub daily_agents: Vec<(NaiveDate, AgentId, i64)>,
    /// 这一年新开的会话里 token 用得最多的模型(没有 token 就按会话数),日期后缀已去掉
    pub top_model: Option<String>,
    /// 这一年开过会话的每家 agent,按 token 降序(同 token 按会话数)
    pub agents: Vec<AgentYear>,
}

/// 一家 agent 这一年的量
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentYear {
    pub agent: AgentId,
    /// 自己开的会话(子代理不算)
    pub sessions: i64,
    /// 会话用掉的 token(子代理的也算)
    pub tokens: i64,
}

/// 有活动的日子不到这么多天,三张海报都画不成样子(一圈几乎全是灰点、轨道只剩两三道弧、河流
/// 一根细线):弹窗只给卡片,首页与 Insights 的小图退回卡片缩略图(2026-12-21 用户定)
pub const POSTER_MIN_DAYS: i64 = 30;

impl YearReview {
    /// 活动的天数够不够画海报(`POSTER_MIN_DAYS`)
    pub fn fits_posters(&self) -> bool {
        self.active_days() >= POSTER_MIN_DAYS
    }

    /// 实际画哪种:天数不够画海报时只有卡片
    pub fn look(&self, wanted: Look) -> Look {
        match self.fits_posters() {
            true => wanted,
            false => Look::Heatmap,
        }
    }

    /// 问过东西的天数
    pub fn active_days(&self) -> i64 {
        self.daily.len() as i64
    }

    /// 最长的连续活跃天数
    pub fn longest_streak(&self) -> i64 {
        crate::db::compute_streaks(&self.daily, self.through).1
    }
}

/// 能选的四种样式,顺序就是弹窗里缩略图的顺序(用户点名横版卡片放最后)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Look {
    /// 没选过时就是它(弹窗与 wake-cli 一样)
    #[default]
    Sunburst,
    Orbit,
    Flow,
    /// 横版卡片(`render_card`)
    Heatmap,
}

impl Look {
    pub const ALL: [Look; 4] = [Look::Sunburst, Look::Orbit, Look::Flow, Look::Heatmap];

    /// 界面的 prefs、`wake-cli wrapped --style` 与存储时文件名里用的名字
    pub fn slug(self) -> &'static str {
        match self {
            Look::Sunburst => "sunburst",
            Look::Orbit => "orbit",
            Look::Flow => "flow",
            Look::Heatmap => "heatmap",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|look| look.slug() == slug)
    }

    /// `None` = 横版卡片
    pub fn poster(self) -> Option<Poster> {
        match self {
            Look::Sunburst => Some(Poster::Sunburst),
            Look::Orbit => Some(Poster::Orbit),
            Look::Flow => Some(Poster::Flow),
            Look::Heatmap => None,
        }
    }

    /// 按 `width` 像素宽出 PNG
    pub fn render(self, r: &YearReview, w: &dyn CardWords, width: u32) -> Result<Vec<u8>> {
        match self.poster() {
            Some(poster) => render_poster(r, poster, w, width),
            None => render_card(r, w, width),
        }
    }

    /// 分享用的那张的宽高
    pub fn size(self) -> (u32, u32) {
        match self.poster() {
            Some(_) => (POSTER_WIDTH, POSTER_HEIGHT),
            None => (CARD_WIDTH, CARD_HEIGHT),
        }
    }
}

/// 界面上的入口什么时候出现、总结哪一年:12 月总结今年,1 月总结去年,别的月份不出现
pub fn season_year(today: NaiveDate) -> Option<i32> {
    match today.month() {
        12 => Some(today.year()),
        1 => Some(today.year() - 1),
        _ => None,
    }
}

/// wake-cli 不分季节:1 月总结去年,其余月份总结今年(到今天为止)
pub fn default_year(today: NaiveDate) -> i32 {
    season_year(today).unwrap_or(today.year())
}

/// 算一年的用量:索引 + 各个本机 Claude Code 实例的输入历史。`today` 由调用方给(测试不依赖
/// 时钟),晚于今天的时间戳不算(时钟漂移的脏数据,同 Insights)。读整张 messages 表与输入历史,
/// 调用方走后台
pub fn year_review(
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
    year: i32,
    today: NaiveDate,
) -> Result<YearReview> {
    let start = NaiveDate::from_ymd_opt(year, 1, 1).context("year out of range")?;
    anyhow::ensure!(start <= today, "{year} hasn't started yet");
    let last = NaiveDate::from_ymd_opt(year, 12, 31).context("year out of range")?;
    let through = last.min(today);
    let midnight = |day: NaiveDate| {
        local_ms(day.and_time(chrono::NaiveTime::MIN)).context("no local midnight")
    };
    let from = midnight(start)?;
    let to = midnight(through.succ_opt().context("date out of range")?)?;

    let activity = store.year_activity(from, to)?;
    let mut indexed_ts: Vec<i64> = activity
        .prompts
        .iter()
        .filter(|p| p.agent == AgentId::ClaudeCode.as_str())
        .map(|p| p.ts)
        .collect();
    indexed_ts.sort_unstable();
    let mut history = HistoryScan::new(from, to, &activity.claude_ids, &indexed_ts);
    for path in claude_histories(adapters) {
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        history
            .read(std::io::BufReader::new(file))
            .with_context(|| format!("read {}", path.display()))?;
    }
    Ok(tally(year, through, &activity, &history.finish()))
}

/// 本机各个 Claude Code 实例的输入历史(远程实例的镜像里不同步它,文件不在就跳过)
fn claude_histories(adapters: &[Box<dyn AgentAdapter>]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    adapters
        .iter()
        .filter(|a| a.agent() == AgentId::ClaudeCode)
        .flat_map(|a| a.homes())
        .map(|home| home.join("history.jsonl"))
        .filter(|path| seen.insert(std::fs::canonicalize(path).unwrap_or_else(|_| path.clone())))
        .collect()
}

/// Claude Code 输入历史里的一行。只认这三个字段
#[derive(serde::Deserialize)]
struct HistoryLine {
    #[serde(default)]
    display: String,
    #[serde(default)]
    timestamp: Option<i64>,
    #[serde(default, rename = "sessionId")]
    session_id: Option<String>,
}

/// 从输入历史补回的(几个 Claude 实例的合在一起)
#[derive(Debug, Default, PartialEq, Eq)]
struct Restored {
    /// 补回的每一次提问的时间,都在窗内
    prompts: Vec<i64>,
    /// 补回的会话里这一年新开的:按会话第一次提问的时间归年(同索引按 created_at),跨年的
    /// 会话只算在它开始的那一年
    sessions: i64,
}

/// 索引里这么近有一条 Claude Code 提问,就当是同一条:老版本不写 sessionId 的行这么比;带
/// sessionId、会话却不在索引里的,只比它开头那一段(见 `HistoryScan::finish`)
const SAME_PROMPT_MS: i64 = 5_000;

/// 读输入历史时攒下的。几个 Claude 实例的历史可能是同一份的拷贝(复制过的 Claude home),
/// 同一条提问只算一次
struct HistoryScan<'a> {
    from: i64,
    to: i64,
    /// 索引里的 Claude Code 会话:它们的提问已经从转录数过了
    indexed: &'a HashSet<String>,
    /// 索引里窗内 Claude Code 提问的时间,升序
    indexed_ts: &'a [i64],
    /// 不在索引里的会话的每一次提问(窗外的也留着,定会话哪年开始):(时间, 内容的哈希)
    sessions: HashMap<String, Vec<(i64, u64)>>,
    /// 不带 sessionId 的老写法里补回的:(时间, 内容的哈希),跨文件去重
    loose: HashSet<(i64, u64)>,
}

impl<'a> HistoryScan<'a> {
    fn new(from: i64, to: i64, indexed: &'a HashSet<String>, indexed_ts: &'a [i64]) -> Self {
        Self {
            from,
            to,
            indexed,
            indexed_ts,
            sessions: HashMap::new(),
            loose: HashSet::new(),
        }
    }

    /// 读一份输入历史。会话在索引里的(按 sessionId)整段跳过——它的提问已经从转录数过了;
    /// 老写法没有 sessionId 的,窗内、离索引里一条提问不到 `SAME_PROMPT_MS` 就是同一条;
    /// `/命令` 与 `!` 开头的 shell 输入不是提问
    fn read(&mut self, reader: impl BufRead) -> std::io::Result<()> {
        for line in jsonl_rows::<HistoryLine, _>(reader) {
            let Some(line) = line? else { continue };
            // 一直是毫秒;万一哪个版本写成秒也认得出
            let Some(ts) = line.timestamp.map(|t| epoch_ms(t as f64)) else {
                continue;
            };
            let text = line.display.trim_start();
            if text.is_empty() || text.starts_with(['/', '!']) {
                continue;
            }
            match line.session_id {
                Some(id) if self.indexed.contains(&id) => {}
                Some(id) => self
                    .sessions
                    .entry(id)
                    .or_default()
                    .push((ts, text_hash(text))),
                None => {
                    if (self.from..self.to).contains(&ts)
                        && !near(self.indexed_ts, ts, SAME_PROMPT_MS)
                    {
                        self.loose.insert((ts, text_hash(text)));
                    }
                }
            }
        }
        Ok(())
    }

    /// 不在索引里的会话:窗内的提问补回来,但开头那一段若都在索引里找得到(离一条索引里的提问不到
    /// `SAME_PROMPT_MS`)就不补——原件的转录被清掉、分支还在时,分支重新入库了整段继承来的历史,
    /// 原件开头的那些提问已经从分支数过了;分支之后原件里再问的才是真丢了的。只比开头那一段,
    /// 别的会话恰好同一时刻的提问不会误伤。会话按第一次提问的时间归年(同索引按 created_at),
    /// 跨年的只算在它开始的那一年
    fn finish(self) -> Restored {
        let window = self.from..self.to;
        let mut out = Restored::default();
        for mut lines in self.sessions.into_values() {
            lines.sort_unstable();
            lines.dedup();
            let mut inherited = true;
            let mut any = false;
            for &(ts, _) in &lines {
                let inside = window.contains(&ts);
                if inherited && inside && near(self.indexed_ts, ts, SAME_PROMPT_MS) {
                    continue;
                }
                inherited = false;
                if inside {
                    out.prompts.push(ts);
                    any = true;
                }
            }
            if any && window.contains(&lines[0].0) {
                out.sessions += 1;
            }
        }
        out.prompts.extend(self.loose.into_iter().map(|(ts, _)| ts));
        out.prompts.sort_unstable();
        out
    }
}

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// 升序的 `sorted` 里有没有离 `ts` 不超过 `within` 的
fn near(sorted: &[i64], ts: i64, within: i64) -> bool {
    let i = sorted.partition_point(|t| *t < ts - within);
    sorted.get(i).is_some_and(|t| *t <= ts + within)
}

/// 把索引行与补回的提问分桶
fn tally(
    year: i32,
    through: NaiveDate,
    activity: &YearActivity,
    restored: &Restored,
) -> YearReview {
    let mut daily: BTreeMap<NaiveDate, i64> = BTreeMap::new();
    let mut daily_agents: BTreeMap<(NaiveDate, AgentId), i64> = BTreeMap::new();
    let mut prompts = 0;
    let stamps = activity
        .prompts
        .iter()
        .map(|p| (p.ts, AgentId::from_str(&p.agent)))
        .chain(
            restored
                .prompts
                .iter()
                .map(|ts| (*ts, Some(AgentId::ClaudeCode))),
        );
    for (ts, agent) in stamps {
        if let Some(at) = chrono::Local.timestamp_millis_opt(ts).single() {
            prompts += 1;
            let day = at.date_naive();
            *daily.entry(day).or_default() += 1;
            if let Some(agent) = agent {
                *daily_agents.entry((day, agent)).or_default() += 1;
            }
        }
    }

    let restored_sessions = restored.sessions;
    let mut agents: HashMap<AgentId, AgentYear> = HashMap::new();
    let mut models: HashMap<&str, (i64, i64)> = HashMap::new();
    let (mut sessions, mut tokens) = (restored_sessions, 0);
    fn year_of(agents: &mut HashMap<AgentId, AgentYear>, agent: AgentId) -> &mut AgentYear {
        agents.entry(agent).or_insert(AgentYear {
            agent,
            sessions: 0,
            tokens: 0,
        })
    }
    for session in &activity.sessions {
        sessions += i64::from(!session.spawned);
        if let Some(agent) = AgentId::from_str(&session.agent) {
            year_of(&mut agents, agent).sessions += i64::from(!session.spawned);
        }
        // 同一个模型带不带日期后缀算一个。子代理的 token 算、会话不算(同上面的总数与
        // Insights 的模型榜单):用户没直接用过的模型不该只因派出去的子代理多而当选
        if let Some(model) = session.model.as_deref().map(model_name) {
            if !model.is_empty() {
                models.entry(model).or_default().1 += i64::from(!session.spawned);
            }
        }
    }
    // token 按花掉的时间归年、按每次调用的模型归模型(`Store::year_activity`)
    for spent in &activity.tokens {
        tokens += spent.tokens;
        if let Some(agent) = AgentId::from_str(&spent.agent) {
            year_of(&mut agents, agent).tokens += spent.tokens;
        }
        let model = model_name(&spent.model);
        if !model.is_empty() {
            models.entry(model).or_default().0 += spent.tokens;
        }
    }
    if restored_sessions > 0 {
        agents
            .entry(AgentId::ClaudeCode)
            .or_insert(AgentYear {
                agent: AgentId::ClaudeCode,
                sessions: 0,
                tokens: 0,
            })
            .sessions += restored_sessions;
    }
    let mut agents: Vec<AgentYear> = agents.into_values().collect();
    agents.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then(b.sessions.cmp(&a.sessions))
            .then(a.agent.cmp(&b.agent))
    });
    YearReview {
        year,
        through,
        prompts,
        sessions,
        tokens,
        daily: daily.into_iter().collect(),
        daily_agents: daily_agents
            .into_iter()
            .map(|((day, agent), n)| (day, agent, n))
            .collect(),
        // token 最多的;一样多(多半是都没有 token)比会话数,再一样取名字靠前的
        top_model: models
            .into_iter()
            .filter(|(_, used)| *used != (0, 0))
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(model, _)| model.to_string()),
        agents,
    }
}

/// 模型名去掉日期后缀:`claude-sonnet-4-5-20250929`、`claude-3-5-sonnet@20240620`、
/// `gpt-4o-2024-08-06` 都只留前面那段
pub fn model_name(raw: &str) -> &str {
    let raw = raw.trim();
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let b = raw.as_bytes();
    let n = b.len();
    if n > 9 && matches!(b[n - 9], b'-' | b'@') && digits(&raw[n - 8..]) {
        return &raw[..n - 9];
    }
    if n > 11
        && b[n - 11] == b'-'
        && b[n - 6] == b'-'
        && b[n - 3] == b'-'
        && digits(&raw[n - 10..n - 6])
        && digits(&raw[n - 5..n - 3])
        && digits(&raw[n - 2..])
    {
        return &raw[..n - 11];
    }
    raw
}

// ---------------------------------------------------------------- 图上的字与数

/// 图上的字。wake-core 只给英文(`English`),界面按界面语言另给一份
pub trait CardWords {
    /// 大数字下面那句:大数字是 token 时 "tokens in 2026",没有 token 数据、退成会话数时
    /// "sessions in 2026"
    fn headline(&self, year: i32, tokens: bool) -> String;
    /// 四个小数的标签;给数是为了单复数。第一个小数平时是会话数,大数字退成会话数时
    /// 换成提问数,免得两处写同一个数
    fn sessions(&self, n: i64) -> String;
    fn prompts(&self, n: i64) -> String;
    fn active_days(&self, n: i64) -> String;
    fn day_streak(&self) -> String;
    fn top_model(&self) -> String;
    /// 前四家以外并成一行的那几家:"5 more" / "另外 5 家"
    fn more_agents(&self, count: usize) -> String;
    /// 热力图上的月份名,0 是一月
    fn month(&self, month0: u32) -> String;
    /// 大数怎么缩写
    fn numbers(&self) -> Numbers {
        Numbers::Western
    }
}

/// 大数的缩写习惯
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numbers {
    /// K / M / B / T,数字与单位之间不空格:3.2B
    Western,
    /// 万 / 亿 / 万亿,数字与单位之间空一格:17 亿(最大的那个数例外,单位小一号、紧贴着)
    Chinese,
}

/// wake-cli 用的英文
pub struct English;

impl CardWords for English {
    fn headline(&self, year: i32, tokens: bool) -> String {
        match tokens {
            true => format!("tokens in {year}"),
            false => format!("sessions in {year}"),
        }
    }
    fn sessions(&self, n: i64) -> String {
        format!("session{}", plural(n))
    }
    fn prompts(&self, n: i64) -> String {
        format!("prompt{}", plural(n))
    }
    fn active_days(&self, n: i64) -> String {
        format!("active day{}", plural(n))
    }
    fn day_streak(&self) -> String {
        "day streak".into()
    }
    fn top_model(&self) -> String {
        "top model".into()
    }
    fn more_agents(&self, count: usize) -> String {
        format!("{count} more")
    }
    fn month(&self, month0: u32) -> String {
        const NAMES: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        NAMES[month0 as usize % 12].into()
    }
}

/// 缩写后的数:数字与单位分开给,图上最大的那个数单位小一号
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Short {
    pub number: String,
    pub unit: &'static str,
}

impl Short {
    /// 一行里写的样子:3.2B / 17 亿
    pub fn inline(&self, numbers: Numbers) -> String {
        match (self.unit, numbers) {
            ("", _) => self.number.clone(),
            (unit, Numbers::Western) => format!("{}{unit}", self.number),
            (unit, Numbers::Chinese) => format!("{} {unit}", self.number),
        }
    }
}

/// 大数缩写:不到 10 的留一位小数(3.2B、2.9 亿),10 以上取整(290M、8400 万)。单位按原值取
/// 够得着的最大一级(960M 不写成 1B、9600 万不写成 1 亿),舍入后到了下一级才交给下一级
/// (999.7M → 1B、9999.6 万 → 1 亿);比最小的单位还小就写全
pub fn short(n: i64, numbers: Numbers) -> Short {
    // 从小到大
    let units: &[(f64, &'static str)] = match numbers {
        Numbers::Western => &[(1e3, "K"), (1e6, "M"), (1e9, "B"), (1e12, "T")],
        Numbers::Chinese => &[(1e4, "万"), (1e8, "亿"), (1e12, "万亿")],
    };
    let v = n as f64;
    let Some(mut i) = units.iter().rposition(|(scale, _)| v >= *scale) else {
        return Short {
            number: thousands(n),
            unit: "",
        };
    };
    loop {
        let (scale, unit) = units[i];
        let s = v / scale;
        let number = if s < 9.95 {
            let text = format!("{s:.1}");
            text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
        } else {
            format!("{s:.0}")
        };
        match units.get(i + 1) {
            Some((next, _)) if number.parse::<f64>().is_ok_and(|r| r * scale >= *next) => i += 1,
            _ => return Short { number, unit },
        }
    }
}

/// 没有 token 数据时最大的那个数(会话数):一万以内写全、不打千分位(220px 的逗号尾巴会戳到
/// 下面那句话),再大才缩写
fn count(n: i64, numbers: Numbers) -> Short {
    if n < 10_000 {
        Short {
            number: n.to_string(),
            unit: "",
        }
    } else {
        short(n, numbers)
    }
}

// ---------------------------------------------------------------- 出图
//
// 版式照 2026-12-20 定稿的示意稿(一张 1600×900 的 HTML),下面的坐标都是从它的 CSS 算出来的:
// 字的 y 是基线,Mona Sans 的 ascent 1.09 em、descent 0.32 em、行高 normal = 1.41 em。左上 Wake
// 图标与字;左半是全年 token(没有 token 数据时是会话数)做最大的数,下面一句话与四个小数;右半
// 每家 agent 一行;底部全年热力图;右下角 wake.cool。没有任何说明文字

/// 图的尺寸:16:9,X 单图不裁
const CARD_WIDTH: u32 = 1600;
const CARD_HEIGHT: u32 = 900;

/// 卡片的颜色(示意稿的 `:root`)。只有深底:2026-12-21 用户定四种样式都只给深色("统一一点"),
/// 浅底那套连同弹窗里的 Light / Dark 开关一起删了
struct Palette {
    bg: &'static str,
    /// 热力图里没用的那天
    cell: &'static str,
    fg: &'static str,
    muted: &'static str,
    dim: &'static str,
    /// agent 条的轨道、"+N" 小方块
    track: &'static str,
    /// 并成一行的那几家的条
    rest: &'static str,
    heat: u32,
    /// 热力图四档的不透明度
    alpha: [f32; 4],
}

const CARD: Palette = Palette {
    bg: "#1a1a1e",
    cell: "#27272c",
    fg: "#f4f4f6",
    muted: "#a6a6b0",
    dim: "#7d7d88",
    track: "#25252a",
    rest: "#c9c9d2",
    heat: 0xA996FF,
    alpha: [0.5, 0.68, 0.84, 1.0],
};

/// 左右边距;左半(大数与四个小数)到哪为止
const MARGIN: f32 = 72.0;
const RIGHT: f32 = CARD_WIDTH as f32 - MARGIN;
const HERO_RIGHT: f32 = MARGIN + 800.0;

/// 拉丁字母与数字用的字:Mona Sans 按图上用到的字重 / 字宽切出来的静态实例(resvg 不认可变
/// 字体的轴),改名 WakeCard(Mona 是保留字体名),随二进制带着;生成脚本 scripts/make-card-fonts.py,
/// 许可证 assets/fonts/OFL.txt。中日韩字符交给系统字体(`CJK`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    /// 只给海报的指标标签(示意稿没写字重,是浏览器默认的 400)
    W400,
    W500,
    W550,
    W600,
    W650,
    W700,
    /// 字宽 112%,只给最大的那个数与它的单位
    Wide750,
    Wide800,
}

impl Face {
    fn family(self) -> &'static str {
        match self {
            Face::W400 => "WakeCard 400",
            Face::W500 => "WakeCard 500",
            Face::W550 => "WakeCard 550",
            Face::W600 => "WakeCard 600",
            Face::W650 => "WakeCard 650",
            Face::W700 => "WakeCard 700",
            Face::Wide750 => "WakeCard 750 Wide",
            Face::Wide800 => "WakeCard 800 Wide",
        }
    }

    /// 中日韩字符按这个字重找系统字体
    fn weight(self) -> u16 {
        match self {
            Face::W400 => 400,
            Face::W500 => 500,
            Face::W550 => 550,
            Face::W600 => 600,
            Face::W650 => 650,
            Face::W700 => 700,
            Face::Wide750 => 750,
            Face::Wide800 => 800,
        }
    }
}

const FONT_FILES: [&[u8]; 8] = [
    include_bytes!("../assets/fonts/WakeCard-400.ttf"),
    include_bytes!("../assets/fonts/WakeCard-500.ttf"),
    include_bytes!("../assets/fonts/WakeCard-550.ttf"),
    include_bytes!("../assets/fonts/WakeCard-600.ttf"),
    include_bytes!("../assets/fonts/WakeCard-650.ttf"),
    include_bytes!("../assets/fonts/WakeCard-700.ttf"),
    include_bytes!("../assets/fonts/WakeCard-750-Wide.ttf"),
    include_bytes!("../assets/fonts/WakeCard-800-Wide.ttf"),
];

/// 中文按平台依次找系统字体
const CJK: &str = "'PingFang SC', 'Hiragino Sans GB', 'Microsoft YaHei', 'Noto Sans CJK SC', \
                   'Noto Sans SC', 'Source Han Sans SC', sans-serif";

/// Wake 的 app 图标。源文件留在 app 那边:打包脚本(scripts/update-icon.sh、make-app.sh、
/// make-linux.sh)从那里读它
const WAKE_ICON: &str = include_str!("../../wake/assets/icon.svg");

/// 一段字的样子。`spacing` 是字距,单位 em(同示意稿的 letter-spacing)
#[derive(Debug, Clone, Copy)]
struct Style {
    size: f32,
    face: Face,
    spacing: f32,
    fill: &'static str,
    /// 中日韩字符找系统字体用的字重,平时跟着 `face`
    cjk_weight: u16,
}

impl Style {
    fn new(size: f32, face: Face, spacing: f32, fill: &'static str) -> Self {
        Self {
            size,
            face,
            spacing,
            fill,
            cjk_weight: face.weight(),
        }
    }

    fn sized(self, size: f32) -> Self {
        Self { size, ..self }
    }

    /// 中文另用一个字重(海报大数字的"亿"是细体)
    fn cjk_weight(self, cjk_weight: u16) -> Self {
        Self { cjk_weight, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    Start,
    Middle,
    End,
}

/// 字体库在进程里只建一次(系统字体 + WakeCard;macOS 上首次要几百毫秒)
fn options() -> usvg::Options<'static> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            for data in FONT_FILES {
                db.load_font_data(data.to_vec());
            }
            Arc::new(db)
        })
        .clone();
    usvg::Options {
        fontdb,
        ..Default::default()
    }
}

/// 一段同一种字体的字(拉丁 / 中日韩之一)的 `<text>`
fn text_element(x: f32, y: f32, run: &str, cjk: bool, st: Style) -> String {
    // 名字里带数字,不加引号的话按 CSS 不是合法的字体名,resvg 会静默退到默认字体
    let family = match cjk {
        true => CJK.to_string(),
        false => format!("'{}'", st.face.family()),
    };
    let weight = match cjk {
        true => st.cjk_weight,
        false => st.face.weight(),
    };
    let mut out = format!(
        r#"<text x="{x:.2}" y="{y:.2}" xml:space="preserve" font-family="{family}" font-size="{:.2}" font-weight="{weight}" fill="{}""#,
        st.size, st.fill
    );
    if st.spacing != 0.0 {
        let _ = write!(out, r#" letter-spacing="{:.3}""#, st.spacing * st.size);
    }
    let _ = write!(out, ">{}</text>", esc(run));
    out
}

/// 一段字排出来多宽:按真实排版量(resvg 自己排一遍,读字的度量框),比例字体与字距都算准。
/// resvg 不给最后一个字加字距,浏览器(示意稿)加,这里补上——不补的话大数字后面的单位要往右
/// 错开 7.7px
fn run_width(run: &str, cjk: bool, st: Style) -> f32 {
    measured_width(run, cjk, st) + st.spacing * st.size
}

fn measured_width(run: &str, cjk: bool, st: Style) -> f32 {
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">{}</svg>"#,
        text_element(0.0, 0.0, run, cjk, st)
    );
    fn first_text(group: &usvg::Group) -> Option<f32> {
        group.children().iter().find_map(|node| match node {
            usvg::Node::Text(text) => Some(text.bounding_box().width()),
            usvg::Node::Group(group) => first_text(group),
            _ => None,
        })
    }
    usvg::Tree::from_str(&svg, &options())
        .ok()
        .and_then(|tree| first_text(tree.root()))
        .unwrap_or(0.0)
}

/// 拼 SVG 的画布。字按"是不是中日韩字符"切段,每段一个 `<text>`、自己算位置:不能把中文包进
/// `<tspan>` 或指望一个 `<text>` 里的字体回退——resvg 回退到的字体只要盖得住整行,就把整行
/// (连数字字母)都换成它排(2026-12-10 试出来的,usvg 的 shape_text 就是这么写的)
struct Canvas {
    svg: String,
}

/// 量过的字宽:(字, 是不是中日韩, 字体, 中文字重, 字号, 字距)。整个进程共用一份——卡片、三张
/// 海报与它们的缩略图量的是同一批字,每量一次要让 usvg 排一遍
type WidthKey = (String, bool, Face, u16, u32, u32);

fn measured_widths() -> &'static Mutex<HashMap<WidthKey, f32>> {
    static WIDTHS: OnceLock<Mutex<HashMap<WidthKey, f32>>> = OnceLock::new();
    WIDTHS.get_or_init(Default::default)
}

/// 一个大数字的样子:数字、单位,与两者的间距(卡片与海报各给一份)
#[derive(Clone, Copy)]
struct BigNumber {
    digits: Style,
    unit: Style,
    gap: f32,
}

impl Canvas {
    fn new() -> Self {
        Self {
            svg: String::with_capacity(96 * 1024),
        }
    }

    fn width(&mut self, text: &str, st: Style) -> f32 {
        script_runs(text)
            .into_iter()
            .map(|(cjk, run)| {
                let key = (
                    run.to_string(),
                    cjk,
                    st.face,
                    st.cjk_weight,
                    st.size.to_bits(),
                    st.spacing.to_bits(),
                );
                if let Some(width) = measured_widths()
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&key).copied())
                {
                    return width;
                }
                let width = run_width(run, cjk, st);
                if let Ok(mut m) = measured_widths().lock() {
                    m.insert(key, width);
                }
                width
            })
            .sum()
    }

    /// 最大的那个数:数字后面隔 `gap` 跟单位,整组按 `anchor` 对齐到 `at`(x, 基线);放不下
    /// `room` 就整体按比例缩
    fn big_number(
        &mut self,
        at: (f32, f32),
        anchor: Anchor,
        big: &Short,
        look: BigNumber,
        room: f32,
    ) {
        let number_w = self.width(&big.number, look.digits);
        let unit_w = match big.unit {
            "" => 0.0,
            u => look.gap + self.width(u, look.unit),
        };
        let k = (room / (number_w + unit_w)).min(1.0);
        let width = (number_w + unit_w) * k;
        let x = match anchor {
            Anchor::Start => at.0,
            Anchor::Middle => at.0 - width / 2.0,
            Anchor::End => at.0 - width,
        };
        let digits = look.digits.sized(look.digits.size * k);
        self.text(x, at.1, Anchor::Start, &big.number, digits);
        if !big.unit.is_empty() {
            let unit = look.unit.sized(look.unit.size * k);
            self.text(
                x + (number_w + look.gap) * k,
                at.1,
                Anchor::Start,
                big.unit,
                unit,
            );
        }
    }

    fn text(&mut self, x: f32, y: f32, anchor: Anchor, text: &str, st: Style) {
        let mut cursor = match anchor {
            Anchor::Start => x,
            Anchor::Middle => x - self.width(text, st) / 2.0,
            Anchor::End => x - self.width(text, st),
        };
        let runs = script_runs(text);
        let last = runs.len().saturating_sub(1);
        for (i, (cjk, run)) in runs.into_iter().enumerate() {
            let element = text_element(cursor, y, run, cjk, st);
            self.svg.push_str(&element);
            // 最后一段后面没有字了,不用量
            if i < last {
                cursor += self.width(run, st);
            }
        }
    }

    /// 放不下 `room` 就先把字缩到 `min_size`,还放不下再截短、补省略号;回字号与字。容半个
    /// 像素:字宽随字号不是严格成比例(字偶距取整),按比例缩一次可能还差零点几像素,示意稿里
    /// 正好撑满一行的模型名不该因此被截断
    fn fit(&mut self, text: &str, st: Style, min_size: f32, room: f32) -> (Style, String) {
        let mut st = st;
        for _ in 0..3 {
            let width = self.width(text, st);
            if width <= room + 0.5 {
                return (st, text.to_string());
            }
            let size = (st.size * room / width).max(min_size);
            if size >= st.size {
                break;
            }
            st = st.sized(size);
        }
        let mut kept = String::new();
        for c in text.chars() {
            let next = format!("{kept}{c}…");
            if self.width(&next, st) > room {
                break;
            }
            kept.push(c);
        }
        (st, format!("{}…", kept.trim_end()))
    }
}

/// 按"是不是中日韩字符"切段
fn script_runs(s: &str) -> Vec<(bool, &str)> {
    let mut runs = Vec::new();
    let mut start = 0;
    let mut current: Option<bool> = None;
    for (i, c) in s.char_indices() {
        let cjk = is_wide(c);
        if let Some(k) = current.filter(|k| *k != cjk) {
            runs.push((k, &s[start..i]));
            start = i;
        }
        current = Some(cjk);
    }
    if let Some(k) = current {
        runs.push((k, &s[start..]));
    }
    runs
}

/// 中日韩文字、假名、谚文与全角标点
fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x2E80..=0x303F | 0x3040..=0x30FF | 0x3100..=0x31FF
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// 存下来的文件名:卡片 `wake-2026.png`,海报 `wake-2026-sunburst.png` 等(wake-cli 与 app 共用)
pub fn file_name(year: i32, look: Look) -> String {
    match look {
        Look::Heatmap => format!("wake-{year}.png"),
        _ => format!("wake-{year}-{}.png", look.slug()),
    }
}

/// 画一张图:拼 SVG、按 `width` 像素宽出 PNG(高按 16:9)。分享用的是 `CARD_WIDTH`,界面上的
/// 缩略图按它显示的大小另画一张(gpui 缩小大图会起锯齿)
pub fn render_card(r: &YearReview, w: &dyn CardWords, width: u32) -> Result<Vec<u8>> {
    let scale = width as f32 / CARD_WIDTH as f32;
    let area = (0.0, 0.0, CARD_WIDTH as f32, CARD_HEIGHT as f32);
    rasterize(&card_svg(r, w, scale), area, width)
}

/// 把 SVG 里 `area`(x, y, 宽, 高)那一块按 `width` 像素宽出成 PNG(高按比例)
fn rasterize(svg: &str, area: (f32, f32, f32, f32), width: u32) -> Result<Vec<u8>> {
    let (x, y, w, h) = area;
    let scale = width as f32 / w;
    let tree = usvg::Tree::from_str(svg, &options()).context("lay out the image")?;
    let height = (h * scale).round().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width.max(1), height).context("allocate the image")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, -x * scale, -y * scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().context("encode the PNG")
}

/// 拼出整张图的 SVG(`CARD_WIDTH` × `CARD_HEIGHT`)。`scale` 是最后按多大出图,只决定品牌图
/// 先缩到多小再嵌进去
fn card_svg(r: &YearReview, w: &dyn CardWords, scale: f32) -> String {
    let p = &CARD;
    let mut c = Canvas::new();
    let _ = write!(
        c.svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{CARD_WIDTH}" height="{CARD_HEIGHT}" viewBox="0 0 {CARD_WIDTH} {CARD_HEIGHT}"><rect width="{CARD_WIDTH}" height="{CARD_HEIGHT}" fill="{}"/>"#,
        p.bg
    );

    // 左上:44px 的 app 图标,右边 14px 是 "Wake";右下角 wake.cool
    wake_icon(&mut c.svg, MARGIN, 56.0, 44.0);
    let brand = Style::new(27.0, Face::W650, -0.01, p.fg);
    c.text(MARGIN + 58.0, 88.4, Anchor::Start, "Wake", brand);
    let site = Style::new(21.0, Face::W500, 0.0, p.dim);
    c.text(RIGHT, 843.3, Anchor::End, "wake.cool", site);

    let tokens = r.tokens > 0;
    hero(&mut c, r, w, tokens);
    agents(&mut c, r, w, tokens, scale);
    year_grid(&mut c, r, w);
    c.svg.push_str("</svg>");
    c.svg
}

/// 左半:最大的那个数、它下面那句、四个小数
fn hero(c: &mut Canvas, r: &YearReview, w: &dyn CardWords, tokens: bool) {
    let p = &CARD;
    // 220px、字宽 112%、往左探 8px;单位 0.62 em、隔 4px。万一长得超出左半,整体按比例缩
    let x = MARGIN - 8.0;
    let look = BigNumber {
        digits: Style::new(220.0, Face::Wide800, -0.035, p.fg),
        unit: Style::new(220.0 * 0.62, Face::Wide750, -0.02, p.fg),
        gap: 4.0,
    };
    let number = big(r, tokens, w.numbers());
    c.big_number((x, 321.3), Anchor::Start, &number, look, HERO_RIGHT - x);

    let line = Style::new(31.0, Face::W500, -0.005, p.muted);
    c.text(
        MARGIN,
        391.0,
        Anchor::Start,
        &w.headline(r.year, tokens),
        line,
    );

    // 四个小数:sessions / active days / day streak / top model,一个隔一个 56px
    let value = Style::new(38.0, Face::W700, -0.02, p.fg);
    let label = Style::new(19.0, Face::W500, 0.0, p.muted);
    let mut x = MARGIN;
    for (v, l) in &facts(r, w, tokens) {
        c.text(x, 474.5, Anchor::Start, v, value);
        c.text(x, 509.6, Anchor::Start, l, label);
        x += c.width(v, value).max(c.width(l, label)) + 56.0;
    }
    // 模型名放不下就缩字(最小 26px),再不行截断;别顶到右边的 agent 列
    if let Some(model) = &r.top_model {
        let (st, text) = c.fit(model, value, 26.0, HERO_RIGHT - x);
        c.text(x, 474.5, Anchor::Start, &text, st);
        c.text(x, 509.6, Anchor::Start, &w.top_model(), label);
    }
}

/// 四个小数的前三个(数, 标签):sessions / active days / day streak;第四个是模型名。
/// 大数字已经是会话数时,第一个换成提问数
fn facts(r: &YearReview, w: &dyn CardWords, tokens: bool) -> [(String, String); 3] {
    let (active, streak) = (r.active_days(), r.longest_streak());
    [
        match tokens {
            true => (thousands(r.sessions), w.sessions(r.sessions)),
            false => (thousands(r.prompts), w.prompts(r.prompts)),
        },
        (thousands(active), w.active_days(active)),
        (thousands(streak), w.day_streak()),
    ]
}

/// 各家按大数字的口径排:是 token 就按 token(没报 token 的不列),退成会话数时按会话数。
/// 卡片的每一行、海报的占比条、图例与画面颜色都是这一个名次
fn ranked(r: &YearReview, tokens: bool) -> Vec<(AgentId, i64)> {
    let measure = |a: &AgentYear| if tokens { a.tokens } else { a.sessions };
    let mut list: Vec<&AgentYear> = r.agents.iter().filter(|a| measure(a) > 0).collect();
    list.sort_by(|a, b| {
        measure(b)
            .cmp(&measure(a))
            .then(b.tokens.cmp(&a.tokens))
            .then(b.sessions.cmp(&a.sessions))
            .then(a.agent.cmp(&b.agent))
    });
    list.into_iter().map(|a| (a.agent, measure(a))).collect()
}

/// 最大的那个数:有 token 数据时是 token,没有就退成会话数(卡片与海报共用)
fn big(r: &YearReview, tokens: bool, numbers: Numbers) -> Short {
    match tokens {
        true => short(r.tokens, numbers),
        false => count(r.sessions, numbers),
    }
}

/// 一家的量怎么写:token 缩写(1.1B / 11 亿),会话数写全(卡片的行与海报的图例共用)
fn amount(value: i64, tokens: bool, numbers: Numbers) -> String {
    match tokens {
        true => short(value, numbers).inline(numbers),
        false => thousands(value),
    }
}

/// 卡片的一行、海报图例的一项:一家 agent,或并起来的那几家
enum Lead {
    Agent(AgentId),
    /// 并起来的家数(行首画 "+N")
    More(usize),
}

struct Row {
    lead: Lead,
    value: i64,
}

impl Row {
    fn name(&self, w: &dyn CardWords) -> String {
        match self.lead {
            Lead::Agent(agent) => agent.display_name().to_string(),
            Lead::More(count) => w.more_agents(count),
        }
    }
}

/// 排好的各家列几行:`fit` 家以内全列,再多就列前 `fit - 1` 家、其余并成一行(恰好 `fit` 家时
/// 不出现 "1 more")。卡片是 5,海报图例是 4
fn leaders(list: &[(AgentId, i64)], fit: usize) -> Vec<Row> {
    let shown = if list.len() <= fit {
        list.len()
    } else {
        fit - 1
    };
    let mut rows: Vec<Row> = list[..shown]
        .iter()
        .map(|&(agent, value)| Row {
            lead: Lead::Agent(agent),
            value,
        })
        .collect();
    if list.len() > shown {
        rows.push(Row {
            lead: Lead::More(list.len() - shown),
            value: list[shown..].iter().map(|(_, v)| v).sum(),
        });
    }
    rows
}

/// 右半:每家 agent 一行(品牌图、名字、条、数),五家以内全列,再多列前四家、其余并一行。
/// 大数是 token 就按 token 排、写 token;退成会话数时按会话数
fn agents(c: &mut Canvas, r: &YearReview, w: &dyn CardWords, tokens: bool, scale: f32) {
    let p = &CARD;
    let rows = leaders(&ranked(r, tokens), 5);
    // 条按最长的那行归一:并起来的那几家加起来可能比第一家还多
    let Some(peak) = rows.iter().map(|row| row.value.max(1)).max() else {
        return;
    };

    // 示意稿的四列:34px 图 / 168px 名字 / 条 / 96px 数,列距 14,行高 36、行距 26
    let name_x = 900.0 + 34.0 + 14.0;
    let (bar_x, bar_w) = (
        name_x + 168.0 + 14.0,
        RIGHT - 96.0 - 14.0 - (name_x + 182.0),
    );
    let name = Style::new(23.0, Face::W600, -0.01, p.fg);
    let value = Style::new(23.0, Face::W650, -0.01, p.fg);
    let plus = Style::new(15.0, Face::W700, 0.0, p.muted);
    let numbers = w.numbers();
    for (i, row) in rows.iter().enumerate() {
        let top = 186.0 + i as f32 * 62.0;
        match row.lead {
            Lead::Agent(agent) => brand_image(&mut c.svg, agent, 900.0, top + 3.0, 30.0, scale),
            Lead::More(count) => {
                let _ = write!(
                    c.svg,
                    r#"<rect x="900" y="{:.2}" width="30" height="30" rx="8" fill="{}"/>"#,
                    top + 3.0,
                    p.track
                );
                c.text(
                    915.0,
                    top + 23.8,
                    Anchor::Middle,
                    &format!("+{count}"),
                    plus,
                );
            }
        }
        let (st, text) = c.fit(&row.name(w), name, 19.0, 168.0);
        c.text(name_x, top + 26.9, Anchor::Start, &text, st);

        let fill = match row.lead {
            Lead::Agent(agent) => format!("#{:06x}", agent.glow_color()),
            Lead::More(_) => p.rest.to_string(),
        };
        let filled = (bar_w * row.value as f32 / peak as f32).clamp(18.0, bar_w);
        let _ = write!(
            c.svg,
            r#"<rect x="{bar_x:.2}" y="{y:.2}" width="{bar_w:.2}" height="18" rx="9" fill="{}"/><rect x="{bar_x:.2}" y="{y:.2}" width="{filled:.2}" height="18" rx="9" fill="{fill}"/>"#,
            p.track,
            y = top + 9.0,
        );

        c.text(
            RIGHT,
            top + 26.9,
            Anchor::End,
            &amount(row.value, tokens, numbers),
            value,
        );
    }
}

/// 热力图的档,只看有活动的那些天:按当天的提问数从少到多排好,切成四段、每段尽量一样多天,
/// 由浅到深。切点只落在两个不同的数之间,同一个数永远同一档(按数值切,不按名次)。
/// 一段该收多少天按"剩下的天平分给剩下的档"算,所以某个数占了一大片时后面几档照样分得开,
/// 取值有四种以上就四档都用上、不跳档。
/// 取值不到四种就一种一档,从最深那档往下用:全年最多那天总是最深,只用过一两天的人
/// 那几格也看得清,不会是快看不见的最浅档。
/// 不按"全年最多那天"的比例分(Insights 是那样):一天特别多,其余就全挤在最浅档
struct HeatTiers {
    /// 每档里最大的那个数,由浅到深
    tops: Vec<i64>,
}

impl HeatTiers {
    fn new(per_day: &[i64]) -> Self {
        let mut active: Vec<i64> = per_day.iter().copied().filter(|n| *n > 0).collect();
        active.sort_unstable();
        // 每个不同的数,和到它为止(含)一共几天
        let mut runs: Vec<(i64, usize)> = Vec::new();
        for (i, n) in active.iter().enumerate() {
            match runs.last_mut() {
                Some((value, upto)) if value == n => *upto = i + 1,
                _ => runs.push((*n, i + 1)),
            }
        }
        let days = active.len();
        let tiers = runs.len().min(4);
        let mut tops = Vec::with_capacity(tiers);
        let (mut from, mut done) = (0, 0);
        for k in 0..tiers {
            // 这一档收到哪个数为止:离"已收的天 + 剩下的天 / 剩下的档"最近的那个切点,
            // 后面每档至少还要留一个数。两边都乘上剩下的档数,免得除不尽
            let left = tiers - k;
            let want = done * left + days - done;
            let end = (from..=runs.len() - left)
                .min_by_key(|&i| (runs[i].1 * left).abs_diff(want))
                .unwrap_or(from);
            tops.push(runs[end].0);
            (from, done) = (end + 1, runs[end].1);
        }
        Self { tops }
    }

    /// 有活动的那天落在第几档:0 最浅,3 最深
    fn level(&self, n: i64) -> usize {
        (4 - self.tops.len() + self.tops.partition_point(|top| *top < n)).min(3)
    }
}

/// 底部:全年热力图,一周一列、周一在上,上面一行月份名。按每天的提问数分四档(见
/// `HeatTiers`),没问过的那天是底格色;这一年还没过完的那些天本来就没有数,也是底格色。
/// 只有一种紫(用户 2026-12-20 否掉了按 agent 上色)
fn year_grid(c: &mut Canvas, r: &YearReview, w: &dyn CardWords) {
    let p = &CARD;
    let Some(start) = NaiveDate::from_ymd_opt(r.year, 1, 1) else {
        return;
    };
    let days = start.leap_year() as usize + 365;
    let first = start.weekday().num_days_from_monday() as usize;
    let weeks = (days + first).div_ceil(7);
    let pitch = (RIGHT - MARGIN + 4.0) / weeks as f32;
    let mut per_day = vec![0i64; days];
    for (day, n) in &r.daily {
        if day.year() == r.year {
            per_day[day.ordinal0() as usize] = *n;
        }
    }
    let tiers = HeatTiers::new(&per_day);
    for (i, n) in per_day.iter().enumerate() {
        let (col, row) = ((i + first) / 7, (i + first) % 7);
        let x = MARGIN + col as f32 * pitch;
        let y = 602.0 + row as f32 * 27.0;
        let fill = if *n > 0 {
            format!(
                r##"fill="#{:06x}" fill-opacity="{}""##,
                p.heat,
                p.alpha[tiers.level(*n)]
            )
        } else {
            format!(r#"fill="{}""#, p.cell)
        };
        let _ = write!(
            c.svg,
            r#"<rect x="{x:.2}" y="{y}" width="{:.2}" height="23" rx="6" {fill}/>"#,
            pitch - 4.0
        );
    }
    // 月份名落在这个月第一个完整的周那一列(1 号是周一就是 1 号那列),一月顶格
    let month = Style::new(17.0, Face::W550, 0.0, p.dim);
    for m in 0..12u32 {
        let Some(day1) = NaiveDate::from_ymd_opt(r.year, m + 1, 1) else {
            continue;
        };
        let i = day1.ordinal0() as usize + first;
        let col = match (m, i % 7) {
            (0, _) => 0,
            (_, 0) => i / 7,
            _ => i / 7 + 1,
        };
        let x = MARGIN + col as f32 * pitch;
        c.text(x, 590.5, Anchor::Start, &w.month(m), month);
    }
}

/// Wake 的 app 图标,嵌成一个子 `<svg>`
fn wake_icon(s: &mut String, x: f32, y: f32, size: f32) {
    let open = WAKE_ICON.find("<svg").unwrap_or(0);
    let Some(body) = WAKE_ICON[open..]
        .find('>')
        .map(|end| &WAKE_ICON[open + end + 1..])
    else {
        return;
    };
    let _ = write!(
        s,
        r#"<svg x="{x}" y="{y}" width="{size}" height="{size}" viewBox="0 0 1024 1024">{}"#,
        body.trim_end()
    );
}

/// agent 的品牌图。图都是深底,单色字形的家用白版(同深色界面)。640px 的原图先对半缩到
/// 不小于要画的大小再嵌进去:resvg 画位图只做一次双三次采样,一下缩二十倍会起锯齿
/// 缩好、编成 base64 的品牌图按 (图, 目标像素) 整个进程共用:每画一张图都要嵌好几家,
/// 解码 640px 的原图再对半缩几次不便宜
fn brand_image(s: &mut String, agent: AgentId, x: f32, y: f32, size: f32, scale: f32) {
    type Encoded = HashMap<(&'static str, u32), Option<Arc<str>>>;
    static ENCODED: OnceLock<Mutex<Encoded>> = OnceLock::new();
    let path = agent.brand_icon(true);
    let target = (size * scale).ceil().max(1.0) as u32;
    let key = (path, target);
    let cached = ENCODED
        .get_or_init(Default::default)
        .lock()
        .ok()
        .and_then(|m| m.get(&key).cloned());
    let data = match cached {
        Some(data) => data,
        None => {
            let data: Option<Arc<str>> = crate::brands::png(path)
                .and_then(|png| halve_until(png, target))
                .map(|png| base64::engine::general_purpose::STANDARD.encode(png).into());
            if let Ok(mut m) = ENCODED.get_or_init(Default::default).lock() {
                m.insert(key, data.clone());
            }
            data
        }
    };
    let Some(data) = data else {
        return;
    };
    let _ = write!(
        s,
        r#"<image x="{x}" y="{y:.2}" width="{size}" height="{size}" href="data:image/png;base64,{data}"/>"#
    );
}

/// 一次次对半缩(每次是 2×2 取平均),直到再缩就小于 `target`
fn halve_until(png: &[u8], target: u32) -> Option<Vec<u8>> {
    let mut pixmap = tiny_skia::Pixmap::decode_png(png).ok()?;
    while pixmap.width() / 2 >= target && pixmap.height() >= 2 {
        let mut half = tiny_skia::Pixmap::new(pixmap.width() / 2, pixmap.height() / 2)?;
        half.draw_pixmap(
            0,
            0,
            pixmap.as_ref(),
            &tiny_skia::PixmapPaint {
                quality: tiny_skia::FilterQuality::Bilinear,
                ..Default::default()
            },
            tiny_skia::Transform::from_scale(0.5, 0.5),
            None,
        );
        pixmap = half;
    }
    pixmap.encode_png().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{YearPrompt, YearSession, YearTokens};

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    fn ms(m: u32, d: u32, h: u32) -> i64 {
        local_ms(day(m, d).and_hms_opt(h, 30, 0).unwrap()).unwrap()
    }

    #[test]
    fn saved_images_are_named_after_the_style() {
        // 横版卡片不带样式名:改名之前 `wake-cli wrapped` 写的就是它
        assert_eq!(
            Look::ALL.map(|look| file_name(2026, look)),
            [
                "wake-2026-sunburst.png",
                "wake-2026-orbit.png",
                "wake-2026-flow.png",
                "wake-2026.png",
            ]
        );
        assert_eq!(
            Look::ALL.map(|look| Look::from_slug(look.slug())),
            Look::ALL.map(Some)
        );
    }

    #[test]
    fn active_days_and_streak() {
        let r = YearReview {
            year: 2026,
            through: day(12, 10),
            daily: vec![
                (day(3, 1), 2),
                (day(3, 2), 9),
                (day(3, 3), 1),
                (day(3, 5), 9),
            ],
            ..Default::default()
        };
        assert_eq!(r.active_days(), 4);
        assert_eq!(r.longest_streak(), 3);
        assert_eq!(YearReview::default().longest_streak(), 0);
    }

    #[test]
    fn posters_need_thirty_active_days() {
        let year = |days: u64| YearReview {
            year: 2026,
            through: day(12, 20),
            daily: (0..days)
                .map(|i| (day(1, 1) + chrono::Days::new(i * 3), 2))
                .collect(),
            ..Default::default()
        };
        assert!(!year(POSTER_MIN_DAYS as u64 - 1).fits_posters());
        assert!(year(POSTER_MIN_DAYS as u64).fits_posters());
        assert_eq!(POSTER_MIN_DAYS, 30);
    }

    #[test]
    fn the_season_is_december_and_january() {
        assert_eq!(season_year(day(12, 1)), Some(2026));
        assert_eq!(season_year(day(1, 31)), Some(2025));
        assert_eq!(season_year(day(6, 1)), None);
        assert_eq!(default_year(day(6, 1)), 2026);
        assert_eq!(default_year(day(1, 5)), 2025);
    }

    /// 一行输入历史
    fn hist(display: &str, ts: i64, session: Option<&str>) -> String {
        match session {
            Some(id) => format!(
                r#"{{"display":"{display}","timestamp":{ts},"project":"/p","sessionId":"{id}"}}"#
            ),
            None => format!(r#"{{"display":"{display}","timestamp":{ts},"project":"/p"}}"#),
        }
    }

    /// 在 2026 年的窗里读这几份历史
    fn restore(files: &[&[String]], indexed: &[&str], indexed_ts: &[i64]) -> Restored {
        let (from, to) = (ms(1, 1, 0), ms(12, 31, 23));
        let indexed: HashSet<String> = indexed.iter().map(|s| s.to_string()).collect();
        let mut scan = HistoryScan::new(from, to, &indexed, indexed_ts);
        for lines in files {
            scan.read(lines.join("\n").as_bytes()).unwrap();
        }
        scan.finish()
    }

    #[test]
    fn history_fills_in_only_what_the_index_lost() {
        let lines = [
            // 会话在索引里:已从转录数过
            hist("fix it", ms(5, 1, 9), Some("kept")),
            // 转录被清掉的会话:补回来
            hist("add tests", ms(2, 1, 9), Some("gone")),
            // 命令与 shell 输入不是提问
            hist("/clear", ms(2, 1, 9), Some("gone")),
            hist("! ls", ms(2, 1, 9), Some("gone")),
            // 不带 sessionId 的老写法:离索引里的一条很近,是同一条
            hist("same", ms(6, 1, 9) + 1200, None),
            hist("older", ms(4, 1, 9), None),
            // 窗外的不算
            hist("next year", ms(12, 31, 23) + 1, Some("later")),
            "not json".to_string(),
        ];
        assert_eq!(
            restore(&[&lines], &["kept"], &[ms(6, 1, 9)]),
            Restored {
                prompts: vec![ms(2, 1, 9), ms(4, 1, 9)],
                sessions: 1,
            }
        );
    }

    #[test]
    fn a_session_across_new_year_counts_in_the_year_it_began() {
        let lines = [
            hist("started last year", ms(1, 1, 0) - 3_600_000, Some("span")),
            hist("went on in january", ms(1, 2, 9), Some("span")),
            hist("new this year", ms(3, 1, 9), Some("fresh")),
        ];
        let got = restore(&[&lines], &[], &[]);
        assert_eq!(
            got.prompts,
            vec![ms(1, 2, 9), ms(3, 1, 9)],
            "提问照自己的日子算"
        );
        assert_eq!(got.sessions, 1, "去年开的会话只算在去年");
    }

    #[test]
    fn two_copies_of_one_history_count_once() {
        let lines = [
            hist("add tests", ms(2, 1, 9), Some("gone")),
            hist("and docs", ms(2, 1, 10), Some("gone")),
            hist("older", ms(4, 1, 9), None),
        ];
        let copy = lines.clone();
        // 同一个时刻、同一个会话,说的话不一样:是两条
        let other = [hist("something else", ms(2, 1, 9), Some("gone"))];
        let got = restore(&[&lines, &copy, &other], &[], &[]);
        assert_eq!(
            got.prompts,
            vec![ms(2, 1, 9), ms(2, 1, 9), ms(2, 1, 10), ms(4, 1, 9)]
        );
        assert_eq!(got.sessions, 1);
    }

    #[test]
    fn a_branch_that_outlived_its_original_is_not_counted_twice() {
        // 原件 orig 的转录清掉了,分支还在、重新入库了整段继承来的历史:前两条提问已经在索引里
        // (时间与输入历史差几十毫秒),分支之后原件里又问的那条是真丢了的
        let lines = [
            hist("first question", ms(3, 1, 9), Some("orig")),
            hist("second question", ms(3, 1, 10), Some("orig")),
            hist("after the branch", ms(3, 2, 9), Some("orig")),
        ];
        let indexed_ts = [ms(3, 1, 9) + 40, ms(3, 1, 10) + 35];
        assert_eq!(
            restore(&[&lines], &["branch"], &indexed_ts),
            Restored {
                prompts: vec![ms(3, 2, 9)],
                sessions: 1,
            }
        );
        // 原件的提问全在分支里:没有补回什么,也不多算一场会话
        assert_eq!(
            restore(&[&lines[..2]], &["branch"], &indexed_ts),
            Restored::default()
        );
    }

    #[test]
    fn a_lost_prompt_is_kept_even_if_another_session_spoke_at_that_moment() {
        // 转录清掉了的会话,第二条提问恰好和索引里别的会话的一条同一刻:不是继承来的,照补
        let lines = [
            hist("first", ms(3, 1, 9), Some("gone")),
            hist("second", ms(3, 1, 10), Some("gone")),
        ];
        let got = restore(&[&lines], &["other"], &[ms(3, 1, 10)]);
        assert_eq!(got.prompts, vec![ms(3, 1, 9), ms(3, 1, 10)]);
        assert_eq!(got.sessions, 1);
    }

    #[test]
    fn tally_merges_index_and_history() {
        let prompt = |agent: &str, ts: i64| YearPrompt {
            agent: agent.into(),
            ts,
        };
        let session = |agent: &str, spawned: bool, model: &str| YearSession {
            spawned,
            model: Some(model.into()),
            agent: agent.into(),
        };
        let spent = |agent: &str, model: &str, tokens: i64| YearTokens {
            agent: agent.into(),
            model: model.into(),
            tokens,
        };
        let activity = YearActivity {
            prompts: vec![
                prompt("codex", ms(3, 1, 23)),
                prompt("claude-code", ms(3, 2, 10)),
                prompt("claude-code", ms(3, 2, 11)),
            ],
            sessions: vec![
                session("codex", false, "gpt-5-2025-08-07"),
                session("codex", true, "gpt-5"),
                session("cursor", false, "auto"),
                session("cursor", false, "auto"),
            ],
            // token 按每次调用的模型算,不按会话最后用的:同一个会话里换过的模型各记各的,
            // 来源不记模型的(空)只进合计
            tokens: vec![
                spent("codex", "gpt-5-2025-08-07", 6),
                spent("codex", "gpt-5", 5),
                spent("codex", "o3", 3),
                spent("codex", "", 1),
            ],
            claude_ids: HashSet::new(),
        };
        let restored = Restored {
            prompts: vec![ms(1, 9, 1), ms(1, 9, 2)],
            sessions: 1,
        };
        let r = tally(2026, day(12, 10), &activity, &restored);
        assert_eq!(r.prompts, 5);
        assert_eq!(r.sessions, 4, "三个自己开的 + 补回的一个会话");
        assert_eq!(r.tokens, 15);
        assert_eq!(
            r.top_model.as_deref(),
            Some("gpt-5"),
            "带不带日期后缀算一个模型"
        );
        assert_eq!(
            r.agents,
            vec![
                AgentYear {
                    agent: AgentId::Codex,
                    sessions: 1,
                    tokens: 15
                },
                AgentYear {
                    agent: AgentId::Cursor,
                    sessions: 2,
                    tokens: 0
                },
                AgentYear {
                    agent: AgentId::ClaudeCode,
                    sessions: 1,
                    tokens: 0
                },
            ]
        );
        assert_eq!(r.active_days(), 3);
        assert_eq!(
            r.daily_agents,
            vec![
                (day(1, 9), AgentId::ClaudeCode, 2),
                (day(3, 1), AgentId::Codex, 1),
                (day(3, 2), AgentId::ClaudeCode, 2),
            ],
            "补回的提问算 Claude Code"
        );
    }

    #[test]
    fn subagents_do_not_pick_the_top_model() {
        // 不记 token 的 agent:用户在自己的会话里用 auto,派出去的三个子代理用 fast
        let session = |spawned: bool, model: &str| YearSession {
            spawned,
            model: Some(model.into()),
            agent: "cursor".into(),
        };
        let activity = YearActivity {
            prompts: Vec::new(),
            sessions: vec![
                session(false, "auto"),
                session(true, "fast"),
                session(true, "fast"),
                session(true, "fast"),
            ],
            tokens: Vec::new(),
            claude_ids: HashSet::new(),
        };
        let r = tally(2026, day(12, 10), &activity, &Restored::default());
        assert_eq!(r.top_model.as_deref(), Some("auto"));
        // 只有子代理用过、也没有 token 的模型不当选
        let only_spawned = YearActivity {
            sessions: vec![session(true, "fast")],
            ..activity
        };
        let r = tally(2026, day(12, 10), &only_spawned, &Restored::default());
        assert_eq!(r.top_model, None);
    }

    #[test]
    fn model_names_lose_their_dates() {
        assert_eq!(
            model_name("claude-sonnet-4-5-20250929"),
            "claude-sonnet-4-5"
        );
        assert_eq!(
            model_name("claude-3-5-sonnet@20240620"),
            "claude-3-5-sonnet"
        );
        assert_eq!(model_name("gpt-4o-2024-08-06"), "gpt-4o");
        assert_eq!(model_name("claude-fable-5"), "claude-fable-5");
        assert_eq!(model_name("gpt-5.2"), "gpt-5.2");
        assert_eq!(model_name("20250929"), "20250929");
        assert_eq!(model_name("模型-20250929"), "模型");
    }

    #[test]
    fn numbers_read_well() {
        let w = |n| short(n, Numbers::Western).inline(Numbers::Western);
        let z = |n| short(n, Numbers::Chinese).inline(Numbers::Chinese);
        // 示意稿上的那几个数
        assert_eq!(w(3_200_000_000), "3.2B");
        assert_eq!(w(1_700_000_000), "1.7B");
        assert_eq!(w(290_000_000), "290M");
        assert_eq!(w(84_000_000), "84M");
        assert_eq!(z(1_700_000_000), "17 亿");
        assert_eq!(z(290_000_000), "2.9 亿");
        assert_eq!(z(84_000_000), "8400 万");
        assert_eq!(
            short(3_200_000_000, Numbers::Chinese),
            Short {
                number: "32".into(),
                unit: "亿"
            }
        );
        // 单位按原值取,不是按舍入后够不够 1(960M 不写成 1B)
        assert_eq!(w(960_000_000), "960M");
        assert_eq!(w(951), "951");
        assert_eq!(w(999), "999");
        assert_eq!(w(1_000), "1K");
        assert_eq!(w(9_949), "9.9K");
        assert_eq!(w(999_499), "999K");
        assert_eq!(w(999_950), "1M");
        assert_eq!(w(999_949_999), "1B");
        assert_eq!(w(999_499_999), "999M");
        assert_eq!(z(96_000_000), "9600 万");
        assert_eq!(z(9_999), "9,999");
        assert_eq!(z(10_000), "1 万");
        assert_eq!(z(99_990_000), "9999 万");
        assert_eq!(z(99_994_999), "9999 万");
        assert_eq!(z(99_995_000), "1 亿");
        assert_eq!(z(960_000_000_000), "9600 亿");
        assert_eq!(z(999_960_000_000), "1 万亿");
        // 进位交给上一级,整数不写 .0,太小的写全
        assert_eq!(w(999_700_000), "1B");
        assert_eq!(w(9_960_000_000), "10B");
        assert_eq!(w(2_000_000_000), "2B");
        assert_eq!(w(950), "950");
        assert_eq!(z(99_996_000), "1 亿");
        assert_eq!(z(9_000), "9,000");
        assert_eq!(w(0), "0");
        assert_eq!(
            count(1284, Numbers::Western).inline(Numbers::Western),
            "1284"
        );
        assert_eq!(
            count(12_345, Numbers::Western).inline(Numbers::Western),
            "12K"
        );
        assert_eq!(thousands(-1234567), "-1,234,567");
    }

    #[test]
    fn chinese_runs_get_their_own_font() {
        assert_eq!(
            script_runs("2026 年用掉的 token"),
            vec![(false, "2026 "), (true, "年用掉的"), (false, " token")]
        );
        assert!(script_runs("").is_empty());
    }

    /// WakeCard 进了字体库、按真实字宽量:Mona Sans 500 的 "0" 是 615/1000 em、"W" 991,
    /// 两个 0 之间还有 22 的字偶距(浏览器排示意稿时也加)
    #[test]
    fn widths_come_from_the_bundled_font() {
        let st = Style::new(100.0, Face::W500, 0.0, "#000");
        let near = |s: &str, want: f32| {
            let got = run_width(s, false, st);
            assert!((got - want).abs() < 0.1, "{s}: {got}");
        };
        near("0", 61.5);
        near("W", 99.1);
        near("00", 125.2);
    }

    fn sample() -> YearReview {
        YearReview {
            year: 2026,
            through: day(12, 10),
            prompts: 3,
            sessions: 3,
            tokens: 1_234_567,
            top_model: Some("<a & 'b'>".into()),
            daily: vec![(day(3, 1), 3)],
            daily_agents: vec![
                (day(3, 1), AgentId::ClaudeCode, 2),
                (day(3, 1), AgentId::Codex, 1),
            ],
            agents: AgentId::ALL[..7]
                .iter()
                .enumerate()
                .map(|(i, agent)| AgentYear {
                    agent: *agent,
                    sessions: 1,
                    tokens: 1000 * (i as i64 + 1),
                })
                .collect(),
        }
    }

    #[test]
    fn the_card_is_valid_svg_whatever_the_data() {
        let svg = card_svg(&sample(), &English, 1.0);
        assert!(svg.contains("&lt;a &amp; &apos;b&apos;&gt;"));
        assert!(svg.contains(">3 more<"), "七家:前四家 + 并成一行的三家");
        usvg::Tree::from_str(&svg, &options()).expect("the card parses as SVG");
        // 一条数据都没有也画得出来
        let empty = card_svg(&YearReview::default(), &English, 1.0);
        usvg::Tree::from_str(&empty, &options()).unwrap();
    }

    /// 每天的提问数 → 每天落在第几档(0 最浅、3 最深;没问过的那天是 None)
    fn levels(per_day: &[i64]) -> Vec<Option<usize>> {
        let tiers = HeatTiers::new(per_day);
        per_day
            .iter()
            .map(|n| (*n > 0).then(|| tiers.level(*n)))
            .collect()
    }

    #[test]
    fn one_huge_day_does_not_wash_out_the_rest() {
        // 40 天每天 1–10 次,再加一天 1000 次。按"全年最多那天"的比例分,这 40 天全是最浅档
        let mut days: Vec<i64> = (0..40).map(|i| i % 10 + 1).collect();
        days.push(1000);
        let l = levels(&days);
        assert_eq!(l[40], Some(3), "最多那天最深");
        for tier in 0..4 {
            let n = l[..40].iter().filter(|x| **x == Some(tier)).count();
            assert!(
                (8..=12).contains(&n),
                "第 {tier} 档 {n} 天,应该约占四分之一"
            );
        }
    }

    #[test]
    fn equal_days_share_a_tier() {
        // 按名次四等分(每档三天)会把这六个 3 拆进两档
        let days = [7, 1, 3, 3, 2, 3, 3, 3, 4, 5, 6, 3, 0];
        let l = levels(&days);
        let threes: Vec<_> = days
            .iter()
            .zip(&l)
            .filter(|(n, _)| **n == 3)
            .map(|(_, t)| *t)
            .collect();
        assert!(threes.iter().all(|t| *t == threes[0]), "{threes:?}");
        // 越多越深,四档都用上、不跳档
        let mut by_count: Vec<(i64, usize)> = days
            .iter()
            .zip(&l)
            .filter_map(|(n, t)| Some((*n, (*t)?)))
            .collect();
        by_count.sort();
        assert!(by_count
            .windows(2)
            .all(|w| w[0].1 <= w[1].1 && w[1].1 - w[0].1 <= 1));
        assert_eq!((by_count[0].1, by_count[by_count.len() - 1].1), (0, 3));
        assert_eq!(l[12], None, "没问过的那天不进档");
    }

    #[test]
    fn few_distinct_days_use_the_darkest_tiers() {
        // 全年只有一天有活动:最深那档
        let mut year = vec![0; 365];
        year[100] = 2;
        assert_eq!(levels(&year)[100], Some(3));
        // 不到四种取值:有几种用几档,从最深往下
        assert_eq!(
            levels(&[1, 9, 1, 1, 9]),
            [Some(2), Some(3), Some(2), Some(2), Some(3)]
        );
        assert_eq!(levels(&[5, 1, 3]), [Some(3), Some(1), Some(2)]);
        // 一天都没有也不出错
        assert!(levels(&[0, 0]).iter().all(Option::is_none));
    }

    #[test]
    fn without_tokens_the_first_fact_is_prompts() {
        let mut r = sample();
        r.prompts = 4321;
        let with = card_svg(&r, &English, 1.0);
        assert!(with.contains(">sessions<") && !with.contains(">prompts<"));
        r.tokens = 0;
        r.agents.iter_mut().for_each(|a| a.tokens = 0);
        let without = card_svg(&r, &English, 1.0);
        assert!(without.contains(">4,321<") && without.contains(">prompts<"));
        assert!(!without.contains(">sessions<"), "会话数只在大数字里写一次");
    }

    #[test]
    fn the_png_has_the_asked_size() {
        let png = render_card(&sample(), &English, 400).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let dim = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        assert_eq!((dim(16), dim(20)), (400, 225));
    }
}
