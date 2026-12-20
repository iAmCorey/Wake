use crate::i18n::t;
use chrono::{DateTime, Datelike, Duration, Local, TimeZone};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

/// 单行截断标题右侧要多留的宽度,以字号(em)计。
///
/// gpui 的 `truncate()` 逐字量宽再相加,而 CoreText 单独量一个全角标点(，。、：；！？
/// 括号书名号等)时按行首行尾的标点挤压算成半角,排进行里却是全角:每个这样的标点少算
/// 最多半个字宽,长标题的省略号就被挤出框外裁掉(150% 档一个逗号就差 9.75pt)。按标点数
/// 每个留半个字宽的右内边距,截断按收窄后的宽度算,多出来的落在内边距里照样看得见。
/// 弯引号与间隔号只在中日韩语境里被挤压,标题里有宽字符时才算。只数这一格最宽放得下的
/// 那一段(`scan_em` 个字宽,调用方按格子的最大宽度 / 字号给),后面的标点不会出现在这一行,
/// 算进来只会让省略号提早。界面里统一经 `ui::TruncateCjk::truncate_cjk` 用。
pub fn cjk_punct_slack_em(s: &str, scan_em: f32) -> f32 {
    use unicode_width::UnicodeWidthChar as _;
    let has_wide = s.chars().any(|c| c.width() == Some(2));
    let mut used = 0.;
    let squeezed = s
        .chars()
        .take_while(|&c| {
            used += if c.width() == Some(2) { 1. } else { 0.55 };
            used <= scan_em
        })
        .filter(|&c| match c {
            '\u{3001}'..='\u{3003}'
            | '\u{3008}'..='\u{3011}'
            | '\u{3014}'..='\u{301F}'
            | '\u{FF01}'..='\u{FF0F}'
            | '\u{FF1A}'..='\u{FF20}'
            | '\u{FF3B}'..='\u{FF40}'
            | '\u{FF5B}'..='\u{FF65}' => true,
            '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}' | '\u{00B7}' => has_wide,
            _ => false,
        })
        .count();
    squeezed as f32 * 0.5
}

/// 按终端显示单元宽度截断文本，并在确有截断时补一个省略号。
///
/// CJK 宽字符按 2 个单元计算，并以 Unicode 字素簇为不可拆分单位；这比按
/// code point 范围猜测宽度准确，也不会切断 ZWJ/肤色修饰 Emoji。
pub fn clip_display(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        return s.to_string();
    }

    let ellipsis = "…";
    let ellipsis_width = ellipsis.width();
    if max_width < ellipsis_width {
        return String::new();
    }

    let content_width = max_width - ellipsis_width;
    let mut clipped = String::new();
    let mut used = 0;
    for grapheme in s.graphemes(true) {
        let width = grapheme.width();
        if used + width > content_width {
            break;
        }
        clipped.push_str(grapheme);
        used += width;
    }
    clipped.push_str(ellipsis);
    clipped
}

/// 会话时间的渐进式展示：越近越强调新鲜度，越远越强调日期锚点。
pub fn smart_time(ts: i64) -> String {
    smart_time_from(ts, &Local::now())
}

fn smart_time_from(ts: i64, now: &DateTime<Local>) -> String {
    if ts <= 0 {
        return String::new();
    }

    let Some(dt) = Local.timestamp_millis_opt(ts).single() else {
        return String::new();
    };
    let diff = now.timestamp_millis() - ts;
    const MIN: i64 = 60_000;
    if (0..MIN).contains(&diff) {
        t("Just now").to_string()
    } else if (MIN..60 * MIN).contains(&diff) {
        crate::tf!("{} min ago", diff / MIN)
    } else if dt.date_naive() == now.date_naive() {
        dt.format(t("%-I:%M %p")).to_string()
    } else if dt.date_naive() == now.date_naive() - Duration::days(1) {
        t("Yesterday").to_string()
    } else {
        calendar_date(&dt, now)
    }
}

/// 列表行右端的时间:行所在的分组标题已经写着 "Yesterday"(`in_yesterday_group`),这一行
/// 自己也是昨天的,就只写钟点——每行都写 Yesterday 与组标题重复(用户 2026-12-19)。其余
/// 同 `smart_time`:Pinned 这类不说日期的组、平铺的列表照旧写 Yesterday
pub fn list_time(ts: i64, in_yesterday_group: bool) -> String {
    list_time_from(ts, in_yesterday_group, &Local::now())
}

fn list_time_from(ts: i64, in_yesterday_group: bool, now: &DateTime<Local>) -> String {
    if in_yesterday_group && is_yesterday_from(ts, now) {
        clock_time(ts)
    } else {
        smart_time_from(ts, now)
    }
}

/// epoch ms 是不是本地时区的昨天
pub fn is_yesterday(ts: i64) -> bool {
    is_yesterday_from(ts, &Local::now())
}

fn is_yesterday_from(ts: i64, now: &DateTime<Local>) -> bool {
    ts > 0
        && Local
            .timestamp_millis_opt(ts)
            .single()
            .is_some_and(|dt| dt.date_naive() == now.date_naive() - Duration::days(1))
}

/// epoch ms → 日期("Oct 12",不是今年的带上年份),给嵌在句子里的用("Hidden {}"):
/// smart_time 的 "Yesterday" / "Just now" 是独立标签,放进句子里大小写不对
pub fn short_date(ts: i64) -> String {
    match Local.timestamp_millis_opt(ts).single() {
        Some(dt) if ts > 0 => calendar_date(&dt, &Local::now()),
        _ => String::new(),
    }
}

/// 日期,今年的不带年份(smart_time 一天以前的那两档与 short_date 共用)
fn calendar_date(dt: &DateTime<Local>, now: &DateTime<Local>) -> String {
    let format = if dt.year() == now.year() {
        t("%b %-d")
    } else {
        t("%b %-d, %Y")
    };
    dt.format(format).to_string()
}

/// epoch ms → 钟点("9:02 AM",按语言包的格式);无效或 ≤0 给空串
pub fn clock_time(ts: i64) -> String {
    match Local.timestamp_millis_opt(ts).single() {
        Some(dt) if ts > 0 => dt.format(t("%-I:%M %p")).to_string(),
        _ => String::new(),
    }
}

/// epoch ms → 日子 + 钟点:今天只写钟点,昨天 "Yesterday 9:02 AM",再早 "Dec 15 9:02 AM"
/// (右边栏的起止时间、My prompts 跨了天的那一问)
pub fn day_time(ts: i64) -> String {
    day_time_from(ts, &Local::now())
}

/// 同 `day_time`,但今天也写出来("Today 9:02 AM"):跨了天的地方要看得出换了一天
pub fn day_time_labeled(ts: i64) -> String {
    day_time_from_labeled(ts, &Local::now(), true)
}

fn day_time_from(ts: i64, now: &DateTime<Local>) -> String {
    day_time_from_labeled(ts, now, false)
}

fn day_time_from_labeled(ts: i64, now: &DateTime<Local>, label_today: bool) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ts).single().filter(|_| ts > 0) else {
        return String::new();
    };
    let clock = dt.format(t("%-I:%M %p")).to_string();
    if dt.date_naive() == now.date_naive() {
        if label_today {
            format!("{} {clock}", t("Today"))
        } else {
            clock
        }
    } else if dt.date_naive() == now.date_naive() - Duration::days(1) {
        format!("{} {clock}", t("Yesterday"))
    } else {
        format!("{} {clock}", calendar_date(&dt, now))
    }
}

/// 两个 epoch ms 是不是本地时区的同一天
pub fn same_day(a: i64, b: i64) -> bool {
    match (
        Local.timestamp_millis_opt(a).single(),
        Local.timestamp_millis_opt(b).single(),
    ) {
        (Some(a), Some(b)) => a.date_naive() == b.date_naive(),
        _ => false,
    }
}

/// 详情页时间信息：保留到秒，避免相对时间丢失会话的精确时间上下文。
pub fn abs_date(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// epoch ms → "Mar 2026"(Insights 副标题);无效或 ≤0 给空串。
/// ts→字符串一律住本模块,渲染层不直接碰 chrono
pub fn month_year(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts)
        .single()
        .map(|dt| dt.format(t("%b %Y")).to_string())
        .unwrap_or_default()
}

/// 千分位分组(Insights 大数字用):1234567 → "1,234,567"
pub fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

pub fn fmt_tokens(n: Option<i64>) -> String {
    match n {
        None | Some(0) => String::new(),
        Some(n) if n >= 1_000_000_000 => format!("{:.1}B", n as f64 / 1e9),
        Some(n) if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        Some(n) if n >= 1_000 => format!("{:.1}K", n as f64 / 1e3),
        Some(n) => n.to_string(),
    }
}

/// 进程内不变的 HOME,缓存住:数据源路径折叠(tilde_path)每帧都要用。
fn cached_home() -> Option<&'static str> {
    static HOME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        // 与 adapter 侧同一个 HOME(wake_core::adapters::home_dir 的
        // WAKE_HOME 开关):两边不一致时,改道过的数据根不会折成 `~`
        std::env::var_os("WAKE_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(dirs::home_dir)
            .map(|h| h.to_string_lossy().to_string())
            .filter(|h| !h.is_empty())
    })
    .as_deref()
}

/// 绝对路径 → `~/…` 形式,**不折叠中段**。数据源面板要如实给出完整路径。
pub fn tilde_path(p: &str) -> String {
    // 边界必须落在分隔符上:裸 starts_with 会把 HOME 的同名前缀兄弟目录
    // 也折叠掉(HOME=/Users/al 时 /Users/al-data → "~-data",一个并不存在
    // 的 HOME 相对路径)。自定义 CODEX_HOME / XDG_DATA_HOME 让这种根变得可能。
    // 分隔符判定走 std::path::is_separator:Windows 上 `\` 与 `/` 都算
    match cached_home() {
        Some(h) => match p.strip_prefix(h) {
            Some(rest) if rest.is_empty() || rest.starts_with(std::path::is_separator) => {
                format!("~{rest}")
            }
            _ => p.to_string(),
        },
        None => p.to_string(),
    }
}

/// 手输路径的 `~` 前缀展开(tilde_path 的逆)。实现在 wake-core,与 adapter
/// 的 HOME 同源;这里只是转发,UI 调用点不必知道 wake_core::adapters
pub fn expand_tilde(p: &str) -> String {
    wake_core::adapters::expand_tilde(p)
}

/// 图片字节数的人读格式；详情预览只需要 KB/MB 两档。
pub fn human_bytes(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else {
        format!("{:.0} KB", (bytes / KB).max(1.0))
    }
}

/// 首行截断预览(实现在 wake-core text 模块,wake-mcp 的会话行同一条规则)
pub fn one_line(s: &str, max_chars: usize) -> String {
    wake_core::text::one_line(s, max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_time(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(year, month, day, hour, minute, 0)
            .single()
            .expect("test date should be unambiguous in the local timezone")
    }

    #[test]
    fn smart_time_uses_progressive_precision() {
        let now = local_time(2026, 8, 26, 18, 0);

        assert_eq!(
            smart_time_from((now - Duration::seconds(30)).timestamp_millis(), &now),
            "Just now"
        );
        assert_eq!(
            smart_time_from((now - Duration::minutes(23)).timestamp_millis(), &now),
            "23 min ago"
        );
        assert_eq!(
            smart_time_from(local_time(2026, 8, 26, 15, 42).timestamp_millis(), &now),
            "3:42 PM"
        );
        assert_eq!(
            smart_time_from(local_time(2026, 8, 25, 12, 0).timestamp_millis(), &now),
            "Yesterday"
        );
        assert_eq!(
            smart_time_from(local_time(2026, 8, 21, 12, 0).timestamp_millis(), &now),
            "Aug 21"
        );
        assert_eq!(
            smart_time_from(local_time(2025, 8, 21, 12, 0).timestamp_millis(), &now),
            "Aug 21, 2025"
        );
    }

    #[test]
    fn list_time_drops_yesterday_only_under_the_yesterday_group() {
        let now = local_time(2026, 8, 26, 18, 0);
        let yesterday = local_time(2026, 8, 25, 15, 42).timestamp_millis();
        // 组标题已经写着 Yesterday:只写钟点
        assert_eq!(list_time_from(yesterday, true, &now), "3:42 PM");
        // Pinned 这类不说日期的组、平铺列表:照旧
        assert_eq!(list_time_from(yesterday, false, &now), "Yesterday");
        // 跟着父会话排进昨天这组、自己却不是昨天的子会话:写它自己的日期
        let earlier = local_time(2026, 8, 21, 12, 0).timestamp_millis();
        assert_eq!(list_time_from(earlier, true, &now), "Aug 21");
        let today = local_time(2026, 8, 26, 9, 5).timestamp_millis();
        assert_eq!(list_time_from(today, true, &now), "9:05 AM");
    }

    #[test]
    fn cjk_punct_slack_counts_squeezed_punctuation() {
        assert_eq!(
            cjk_punct_slack_em("Write property tests for the date parser", 24.),
            0.0
        );
        assert_eq!(
            cjk_punct_slack_em("生成付款二维码并支持保存到相册", 24.),
            0.0
        );
        assert_eq!(
            cjk_punct_slack_em("保存到相册，同时在弱网环境下重试。", 24.),
            1.0
        );
        assert_eq!(cjk_punct_slack_em("看《设计》「草稿」（二）", 24.), 3.0);
        // 弯引号只在有宽字符的标题里算
        assert_eq!(
            cjk_punct_slack_em("Don\u{2019}t retry \u{201C}flaky\u{201D} tests", 24.),
            0.0
        );
        assert_eq!(
            cjk_punct_slack_em("改成\u{201C}按宽度\u{201D}截断", 24.),
            1.0
        );
        // 只数一行放得下的那一段(约 24 个字宽)
        let tail = format!("{}，", "a".repeat(64));
        assert_eq!(cjk_punct_slack_em(&tail, 24.), 0.0);
        assert_eq!(
            cjk_punct_slack_em(
                "修复登录页：密码框、验证码、记住我，三处都在弱网下卡住；顺便看《部署手册》",
                24.
            ),
            2.0
        );
    }

    #[test]
    fn clip_display_counts_cjk_and_latin_widths() {
        assert_eq!(clip_display("Wake 会话", 9), "Wake 会话");
        assert_eq!(clip_display("Wake 会话标题", 9), "Wake 会…");
        assert_eq!(clip_display("超长会话标题", 7), "超长会…");
    }

    #[test]
    fn clip_display_respects_zero_width_marks_and_tiny_limits() {
        let combined = "e\u{301}clair";
        assert_eq!(clip_display(combined, 4), "e\u{301}cl…");
        assert_eq!(clip_display("abc", 1), "…");
        assert_eq!(clip_display("abc", 0), "");
    }

    #[test]
    fn clip_display_never_splits_emoji_grapheme_clusters() {
        let family = "👩‍👩‍👧‍👦";
        assert_eq!(
            clip_display(&format!("{family}xy"), 3),
            format!("{family}…")
        );

        let toned = "👍🏽";
        assert_eq!(clip_display(&format!("{toned}xy"), 3), format!("{toned}…"));
    }

    #[test]
    fn human_bytes_uses_readable_image_units() {
        assert_eq!(human_bytes(1), "1 KB");
        assert_eq!(human_bytes(1536), "2 KB");
        assert_eq!(human_bytes(2 * 1024 * 1024 + 512 * 1024), "2.5 MB");
    }
}
