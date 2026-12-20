//! Wake 的双模式主题:Things / Bear 基准的 macOS 原生质感。
//! 三档底色(2026-12-17):窄栏 + 横带最灰、列表面板次之、阅读区最亮;灰都中性略偏冷。accent 取系统蓝。
use gpui::{App, Hsla, Rgba, Window};
use gpui_component::{ActiveTheme as _, Theme, ThemeMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppearancePreference {
    System,
    Light,
    Dark,
}

impl AppearancePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn parse(value: &str) -> Self {
        match value.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

pub fn appearance_preference() -> AppearancePreference {
    crate::prefs::read("appearance")
        .map(|value| AppearancePreference::parse(&value))
        .unwrap_or(AppearancePreference::System)
}

fn apply_appearance(preference: AppearancePreference, window: Option<&mut Window>, cx: &mut App) {
    match preference {
        AppearancePreference::System => Theme::sync_system_appearance(window, cx),
        AppearancePreference::Light => Theme::change(ThemeMode::Light, window, cx),
        AppearancePreference::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
    apply_wake_theme(cx);
    cx.refresh_windows();
}

pub fn set_appearance(
    preference: AppearancePreference,
    window: Option<&mut Window>,
    cx: &mut App,
) -> std::io::Result<()> {
    crate::prefs::write("appearance", preference.as_str().as_bytes())?;
    apply_appearance(preference, window, cx);
    Ok(())
}

/// 带透明度的色值(文字选区等叠加层用)
fn ca(hex: u32, a: f32) -> Hsla {
    let mut col = c(hex);
    col.a = a;
    col
}

fn c(hex: u32) -> Hsla {
    Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

/// Claude 品牌橙:model badge、趋势图 Claude 层、模型色板第二档共用
const CLAUDE_ORANGE: u32 = 0xD97757;

/// 阅读区底色(浅 #FFFFFF / 深 #28282D)上的悬停灰——筛选面板的行、会话页空白处"本周的项目"
/// 的行:浅色用窄栏那档灰(`sidebar`),深色比阅读区底亮一档 #313137(深色的窄栏灰 #17171A 比
/// 阅读区还深、像凹进去一块,用户 2026-12-19)
pub fn reader_hover(theme: &gpui_component::Theme) -> Hsla {
    if theme.mode.is_dark() {
        c(0x313137)
    } else {
        theme.sidebar
    }
}

/// 收藏星选中色——macOS systemYellow(Finder/Mail 星标惯例),两模式通用
pub const STAR_YELLOW: u32 = 0xFFCC00;

/// Skills 页 "plugin" 徽章色(淡底 + 同色字):紫——界面里别处没用过,与 primary 蓝(`@host`)、
/// Claude 橙(model)、成功绿、危险红、收藏黄都分得开(用户 2026-10-23 要"跟其他不一样");
/// 字色对列表底的对比度浅色 6.1:1、深色 6.6:1
pub fn plugin_badge_color(dark: bool) -> Hsla {
    c(if dark { 0xB794F6 } else { 0x7C3AED })
}

/// Insights 趋势图的 agent 序列色:有彩色品牌的家取品牌色(从内嵌 PNG 取主色,
/// 与侧栏图标同调),单色字形的家(Copilot/Cursor/OpenCode/Pi/Grok/Kimi)
/// 给固定备选色——同一家在任何机器上颜色都不变,相邻常见组合(Claude/Codex/
/// Cursor/Copilot)互不撞色。两模式共用(用户 2026-09-03:单色阶梯分不清)
pub fn agent_series_color(agent: wake_core::models::AgentId) -> u32 {
    use wake_core::models::AgentId::*;
    match agent {
        ClaudeCode => CLAUDE_ORANGE,
        Codex => 0x7A8DFF,
        Grok => 0x8A7F73,
        Dsh => 0x4D6BFE,
        Cursor => 0x2DB6C8,
        Opencode => 0xC98A2E,
        Pi => 0x3AAE8C,
        Omp => 0xB05CE6,
        Kiro => 0x9148FF,
        Kimi => 0xE4739E,
        Gemini => 0x3B8BD9,
        Copilot => 0x6E9C3F,
        Antigravity => 0x648AB5,
        Qoder => 0x2BB454,
        Hermes => 0xE0B040,
        Openclaw => 0xE04A4A,
        Codebuddy => 0x6C4DFF,
        Workbuddy => 0x0EC8A9,
        // 品牌是黑白的,趋势图里给一档中性石板灰
        Zcode => 0x8B95A5,
        // app 图标像素 "C" 的紫(取自内嵌 PNG),比 Kiro 的电光紫灰、暗
        CraftAgents => 0x9570BE,
        // 标志是单色的,给一档天蓝(Devin Desktop 的主色系),蓝色家族里离 Gemini、
        // Cursor 都最远的一档
        Devin => 0x3BB3F1,
        // 品牌柠檬黄 #F7F569 在白底上几乎看不见(对比 1.15),压深一档;离 Hermes 的
        // 金色 ΔE00 11.9(色板里最近的一对只有 5.4)
        Kilo => 0xC8C035,
        // 品牌是黑白的,色板里已有两档灰(Grok Build、ZCode),再加一档分不出来;给离全部现有
        // 颜色最远的一档深莓红(最近的 Kimi 粉 ΔE00 19.9)
        GrokBot => 0xAC396D,
        // 标志是单色字标,MiMo Code 的横幅把 "MIMO" 涂成橙色:取小米标准橙,离 Claude 橙 ΔE00
        // 11.7(Kilo 那档离 Hermes 11.9),比横幅原色(离 Claude 8.7)分得开
        MimoCode => 0xFF6900,
        // 标志的蓝、青、紫三色在色板里都有近邻(CodeBuddy 8.6、WorkBuddy 6.2、Oh My Pi 5.4);
        // 取标志的青色压深一档,离最近的 Cursor ΔE00 20.0
        DoubaoWork => 0x367B7D,
        // app 图标的品牌绿 #00CB5E 离 Qoder 绿只有 ΔE00 6.1,压深一档:最近的 Qoder、Copilot
        // 都是 14.1
        QwenWork => 0x0B8A4C,
        // 品牌是黑白线条画,色板里已有两档灰(Grok Build、ZCode);在中等亮度里给离全部现有颜色最远
        // 的一档铁锈红(最近的 OpenClaw 红 ΔE00 20.7)
        Alma => 0xA04000,
        // 品牌是黑白风车;色板在中等亮度里已经很挤,给离全部现有颜色最远的一档群青(最近的
        // CodeBuddy 紫 ΔE00 15.5)
        Droid => 0x2828BD,
    }
}

/// gpui-component Theme 里没有对应槽位的几种颜色(2026-12-17 改版)。只在 theme.rs 定值,
/// 别处经 `accents(dark)` 取
#[derive(Clone, Copy)]
pub struct Accents {
    /// 横带搜索框的底与描边
    pub field: Hsla,
    pub field_border: Hsla,
    /// Resume 按钮:深浅两种模式都是浅底深字(用户 2026-12-17:石墨底看不清里面终端的应用
    /// 图标)。浅色白底 + 搜索框同色的边,深色 #F2F2F5 底、边与底同色(看不出边)
    pub resume: Hsla,
    pub resume_border: Hsla,
    pub resume_hover: Hsla,
    pub resume_fg: Hsla,
    pub resume_chevron: Hsla,
    /// 应用图标与 chevron 之间那条细分隔线
    pub resume_divider: Hsla,
    /// 工具详情(命令输出、差异)的代码底
    pub code: Hsla,
    /// 窄栏钮悬停的底(窄栏这一档上看得出、又比选中 sidebar_accent 浅)
    pub rail_hover: Hsla,
    /// 阅读头 My prompts 两段切换:轨道底与选中段的底(浅色选中段另加极轻阴影)
    pub segment_track: Hsla,
    pub segment_on: Hsla,
    /// 中性的深色实底与它上面的字(清理页:勾上的勾选框、开着的 Exclude 开关、筛选面板的 Done;
    /// 2026-12-19 用户定不用蓝)。深色模式取反色:浅底深字
    pub ink: Hsla,
    pub on_ink: Hsla,
    /// 没勾上的勾选框边线
    pub check_border: Hsla,
    /// 过程行(工具段、思考、隐藏内容)的灰:专给这几行的 token,不复用 muted_foreground、不叠
    /// 透明度。浅 #74747D 对白底 4.63:1,深 #93939D 对 #28282D 阅读底 4.82:1,都刚过 4.5
    pub process: Hsla,
    /// 差异的加 / 减:字色(增减行数)与整行底色。取自稿子 app.css 的 --add / --del / --addb /
    /// --delb;浅色的绿从 #1E8E4E 压深到 #1A8447,12px 字在白底上才过 4.5:1(实测 4.73,
    /// 展开行的 list 底上 4.54),其余几对都在 5 以上
    pub diff_add: Hsla,
    pub diff_del: Hsla,
    pub diff_add_bg: Hsla,
    pub diff_del_bg: Hsla,
}

pub fn accents(dark: bool) -> Accents {
    // 每帧几十处调用:两套各算一次(RGB → HSLA)记住,之后只拷贝
    use std::sync::LazyLock;
    static DARK: LazyLock<Accents> = LazyLock::new(|| build_accents(true));
    static LIGHT: LazyLock<Accents> = LazyLock::new(|| build_accents(false));
    if dark {
        *DARK
    } else {
        *LIGHT
    }
}

fn build_accents(dark: bool) -> Accents {
    if dark {
        Accents {
            field: c(0x2B2B30),
            field_border: c(0x3D3D44),
            resume: c(0xF2F2F5),
            resume_border: c(0xF2F2F5),
            resume_hover: c(0xFFFFFF),
            resume_fg: c(0x1C1C20),
            resume_chevron: c(0x5A5A63),
            resume_divider: c(0xD4D4DA),
            code: c(0x1F1F23),
            process: c(0x93939D),
            rail_hover: c(0x222226),
            segment_track: c(0x1A1A1E),
            segment_on: c(0x3F3F47),
            ink: c(0xEDEDF0),
            on_ink: c(0x1F1F23),
            check_border: c(0x5A5A63),
            diff_add: c(0x5CC98A),
            diff_del: c(0xF08A84),
            diff_add_bg: c(0x1F3A2B),
            diff_del_bg: c(0x42282A),
        }
    } else {
        Accents {
            field: c(0xFFFFFF),
            field_border: c(0xDEDEE4),
            resume: c(0xFFFFFF),
            resume_border: c(0xDEDEE4),
            resume_hover: c(0xF5F5F7),
            resume_fg: c(0x1C1C20),
            resume_chevron: c(0x5A5A63),
            resume_divider: c(0xE2E2E8),
            code: c(0xF5F5F7),
            process: c(0x74747D),
            rail_hover: c(0xECECEF),
            segment_track: c(0xF3F3F5),
            segment_on: c(0xFFFFFF),
            ink: c(0x26262B),
            on_ink: c(0xFFFFFF),
            check_border: c(0xC9C9D0),
            diff_add: c(0x1A8447),
            diff_del: c(0xC93C37),
            diff_add_bg: c(0xE9F7EF),
            diff_del_bg: c(0xFCEDEC),
        }
    }
}

/// 趋势图里库内冒出未知 agent_id(降级防御)时的备选序列色
pub const SERIES_FALLBACK: u32 = 0x4C8DFF;

/// 在 gpui-component 默认主题之上覆写 Wake 的 token。
/// 每次外观切换后都要重新调用(sync_system_appearance 会重置为默认)。
pub fn apply_wake_theme(cx: &mut App) {
    let dark = cx.theme().mode.is_dark();
    let theme = Theme::global_mut(cx);

    if dark {
        // ---- 深色:三档底色(用户 2026-12-17 定):窄栏 + 横带最深 #17171A,列表面板 #1F1F23,
        // 阅读区 #28282D;灰都中性略偏冷(蓝 ≥ 红) ----
        theme.background = c(0x28282D);
        theme.foreground = c(0xEFEFF2);
        theme.border = c(0x36363C);
        theme.ring = c(0x5B9BFF);

        // 窄栏、横带、设置窗侧栏;选中钮 #313137
        theme.sidebar = c(0x17171A);
        theme.sidebar_foreground = c(0xD6D6DC);
        theme.sidebar_border = c(0x36363C);
        theme.sidebar_accent = c(0x313137);
        theme.sidebar_accent_foreground = c(0xF4F4F6);
        theme.sidebar_primary = c(0x5B9BFF);
        theme.sidebar_primary_foreground = c(0xFFFFFF);

        // 列表面板;选中行 #35353C,悬停 #29292E(看得出又不抢选中)
        theme.colors.list = c(0x1F1F23);
        theme.list_hover = c(0x29292E);
        theme.list_active = c(0x35353C);
        theme.list_active_border = c(0x35353C);
        theme.list_even = c(0x1F1F23);
        theme.list_head = c(0x1F1F23);

        theme.muted = c(0x34343A);
        theme.muted_foreground = c(0xA3A3AD);
        theme.accent = c(0x34343A);
        theme.accent_foreground = c(0xF4F4F6);

        theme.primary = c(0x5B9BFF);
        theme.primary_hover = c(0x6EA8FF);
        theme.primary_active = c(0x4A8BF0);
        theme.primary_foreground = c(0xFFFFFF);

        theme.secondary = c(0x303036);
        theme.secondary_hover = c(0x38383F);
        theme.secondary_active = c(0x404047);
        theme.secondary_foreground = c(0xECECF0);

        theme.popover = c(0x2D2D32);
        theme.popover_foreground = c(0xEFEFF2);
        theme.group_box = c(0x2D2D32);
        theme.group_box_foreground = c(0xEFEFF2);
        theme.input = c(0x3D3D44);
        theme.selection = ca(0x5B9BFF, 0.32);
        theme.caret = c(0x5B9BFF);

        theme.title_bar = c(0x17171A);
        theme.title_bar_border = c(0x17171A);

        theme.scrollbar_thumb = c(0x45454C);
        theme.scrollbar_thumb_hover = c(0x52525A);

        theme.link = c(0x7AAEFF);
        theme.danger = c(0xFF6B60);
        theme.danger_hover = c(0xFF7B72);
        theme.danger_active = c(0xEE5D54);
        theme.danger_foreground = c(0xFFFFFF);
        theme.success = c(0x56C789);
        theme.success_foreground = c(0x10271B);
        // 琥珀(窄栏 "Live updates off" 状态点用)
        theme.warning = c(0xD9A741);
        theme.warning_foreground = c(0x2A2105);
        theme.overlay = gpui::hsla(0., 0., 0., 0.45);
    } else {
        // ---- 浅色:三档底色(用户 2026-12-17 定,同日又调淡一轮):窄栏 + 横带 #F3F3F5,列表面板
        // #FAFAFB,阅读区白;三档差得很小,靠分隔线与圆角撑住边界,线不能再淡。灰都中性略偏冷
        // (蓝 ≥ 红,用户反馈过旧版发黄) ----
        theme.background = c(0xFFFFFF);
        theme.foreground = c(0x1C1C20);
        theme.border = c(0xE8E8EB);
        theme.ring = c(0x0A7AFF);

        // 窄栏、横带、设置窗侧栏;选中钮 #E5E5E9
        theme.sidebar = c(0xF3F3F5);
        theme.sidebar_foreground = c(0x3A3A40);
        theme.sidebar_border = c(0xE8E8EB);
        theme.sidebar_accent = c(0xE5E5E9);
        theme.sidebar_accent_foreground = c(0x1C1C20);
        theme.sidebar_primary = c(0x0A7AFF);
        theme.sidebar_primary_foreground = c(0xFFFFFF);

        // 列表面板;选中行 #EDEDF0,悬停 #F4F4F6(比选中浅)
        theme.colors.list = c(0xFAFAFB);
        theme.list_hover = c(0xF4F4F6);
        theme.list_active = c(0xEDEDF0);
        theme.list_active_border = c(0xEDEDF0);
        theme.list_even = c(0xFAFAFB);
        theme.list_head = c(0xFAFAFB);

        // 用户气泡、徽章、图标底
        theme.muted = c(0xF2F2F5);
        // 次要文字:三档底色与选中行上都不低于 4.5:1——窄栏 5.13、列表 5.45、列表选中行 4.86、
        // 窄栏悬停 4.82、窄栏选中钮 4.52(那里的图标用前景色)
        theme.muted_foreground = c(0x66666F);
        theme.accent = c(0xEFEFF2);
        theme.accent_foreground = c(0x1C1C20);

        theme.primary = c(0x0A7AFF);
        theme.primary_hover = c(0x2A8CFF);
        theme.primary_active = c(0x0068E0);
        theme.primary_foreground = c(0xFFFFFF);

        theme.secondary = c(0xEFEFF2);
        theme.secondary_hover = c(0xE6E6EB);
        theme.secondary_active = c(0xDEDEE4);
        theme.secondary_foreground = c(0x26262B);

        theme.popover = c(0xFFFFFF);
        theme.popover_foreground = c(0x1C1C20);
        theme.group_box = c(0xFFFFFF);
        theme.group_box_foreground = c(0x1C1C20);
        theme.input = c(0xDEDEE4);
        theme.selection = ca(0x0A7AFF, 0.22);
        theme.caret = c(0x0A7AFF);

        theme.title_bar = c(0xF3F3F5);
        theme.title_bar_border = c(0xF3F3F5);

        theme.scrollbar_thumb = c(0xD4D4DA);
        theme.scrollbar_thumb_hover = c(0xC2C2CA);

        theme.link = c(0x0A7AFF);
        theme.danger = c(0xE5484D);
        theme.danger_hover = c(0xEE5C61);
        theme.danger_active = c(0xD93C42);
        theme.danger_foreground = c(0xFFFFFF);
        theme.success = c(0x2F9E63);
        theme.success_foreground = c(0xFFFFFF);
        // 琥珀(窄栏 "Live updates off" 状态点用),白字对比 4.9:1
        theme.warning = c(0xA16207);
        theme.warning_foreground = c(0xFFFFFF);
        theme.overlay = gpui::hsla(0., 0., 0., 0.25);
    }

    // Checkbox 的边框和禁用态读取 colors.primary，选中填充读取
    // tokens.primary；同步背景 token，避免蓝色描边包着组件默认的黑色填充。
    theme.tokens.primary = theme.primary.into();

    // 系统字体与 macOS 圆角习惯。`.SystemUIFont` 是 gpui 各平台后端都认的
    // 别名(macOS 解到 .AppleSystemUIFont,Windows 的 DirectWrite 后端解到
    // 系统 UI 字体);写死 `.AppleSystemUIFont` 会让非 mac 平台每个字重都
    // 走一遍"找不到→回落"的错误路径(2026-08-25 review)
    theme.font_family = ".SystemUIFont".into();
    // 界面缩放(ui_zoom):gpui-component 的组件按 rem 排版,Root 每帧把 rem 设成
    // font_size;等宽字号(TextView 代码块)与两档圆角是组件直接读的像素值,一并乘上。
    // 13 是 gpui-component 的默认等宽字号,100% 档与缩放落地前相同
    theme.font_size = crate::ui::zpx(14.);
    theme.mono_font_size = crate::ui::zpx(13.);
    theme.radius = crate::ui::zpx(8.);
    // 聚焦态只把边框染成 ring 色,不画框外的环:gpui-component 的环是元素框外
    // 2px 的绝对定位子元素,任何裁切祖先(弹窗面板、滚动列表、圆角容器)都会
    // 切掉一截——Add host / Add location 表单与设置页里实测残缺(2026-09-03
    // 用户反馈两轮)。上游自己的建议就是版式裁切多的应用关掉它,边框不占空间
    theme.focus_ring = false;
    theme.radius_lg = crate::ui::zpx(12.);
    theme.shadow = true;
}

/// 跟随系统外观:同步模式 → 重套 Wake token。
pub fn sync_appearance(window: Option<&mut Window>, cx: &mut App) {
    // WAKE_THEME=dark|light 可强制模式(调试/截图用)
    let preference = match std::env::var("WAKE_THEME").as_deref() {
        Ok("dark") => AppearancePreference::Dark,
        Ok("light") => AppearancePreference::Light,
        _ => appearance_preference(),
    };
    apply_appearance(preference, window, cx);
}
