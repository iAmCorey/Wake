use serde::{Deserialize, Serialize};

/// 变体声明序即侧栏固定展示序(derive Ord 直接按此序比较)——
/// 顺序为用户指定(2026-08-20;Grok Bot 2026-10-11 用户定排在 Grok Build 之后),新增 agent
/// 问过用户再定位置,勿擅动老条目
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentId {
    ClaudeCode,
    Codex,
    Grok,
    GrokBot,
    Dsh,
    Cursor,
    Opencode,
    Pi,
    Omp,
    Kiro,
    Kimi,
    Gemini,
    Copilot,
    Antigravity,
    Qoder,
    Hermes,
    Openclaw,
    Codebuddy,
    Workbuddy,
    Zcode,
    CraftAgents,
    Devin,
    Kilo,
    MimoCode,
    DoubaoWork,
    QwenWork,
    Alma,
    Droid,
    Finch,
}

impl AgentId {
    /// 全部 agent,**枚举声明序**(= Ord = 用户钉的侧栏展示序;面板成组、
    /// 表单下拉共用同一顺序)。曾误抄 create_adapters 的构造序,下拉与侧栏
    /// 排序当场对不上——契约测试现在卡它与 Ord 一致
    pub const ALL: [AgentId; 29] = [
        AgentId::ClaudeCode,
        AgentId::Codex,
        AgentId::Grok,
        AgentId::GrokBot,
        AgentId::Dsh,
        AgentId::Cursor,
        AgentId::Opencode,
        AgentId::Pi,
        AgentId::Omp,
        AgentId::Kiro,
        AgentId::Kimi,
        AgentId::Gemini,
        AgentId::Copilot,
        AgentId::Antigravity,
        AgentId::Qoder,
        AgentId::Hermes,
        AgentId::Openclaw,
        AgentId::Codebuddy,
        AgentId::Workbuddy,
        AgentId::Zcode,
        AgentId::CraftAgents,
        AgentId::Devin,
        AgentId::Kilo,
        AgentId::MimoCode,
        AgentId::DoubaoWork,
        AgentId::QwenWork,
        AgentId::Alma,
        AgentId::Droid,
        AgentId::Finch,
    ];

    /// 这家的会话没了以后,别家目录里那份引擎转录会以别家的身份回到列表(外壳认领;
    /// `AgentAdapter::manages_claims` 默认就取它,同一件事只在这里说一遍)。所以它的会话出库时
    /// 不留用量——回来的那份自己带着数,留了就算两遍
    pub fn engine_copy_returns(self) -> bool {
        matches!(self, AgentId::CraftAgents)
    }

    /// 分支 / 分叉开头那段从原会话复制来的历史,只在原会话的转录还在时才折起来(Claude Code 的
    /// 分支、Droid 的 fork、Alma 的分支;见各自 adapter)。原会话没了、数字却留着时,展开的分支
    /// 不能把那段再算一遍:出库时给这几家还在的分支记下"从哪一刻起才是自己的"(usage_floors)
    pub fn branch_unfolds_without_source(self) -> bool {
        matches!(self, AgentId::ClaudeCode | AgentId::Droid | AgentId::Alma)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "claude-code",
            AgentId::Codex => "codex",
            AgentId::Qoder => "qoder",
            AgentId::Copilot => "copilot",
            AgentId::Cursor => "cursor",
            AgentId::Opencode => "opencode",
            AgentId::Kiro => "kiro",
            AgentId::Gemini => "gemini",
            AgentId::Pi => "pi",
            AgentId::Omp => "omp",
            AgentId::Grok => "grok",
            AgentId::Kimi => "kimi",
            AgentId::Antigravity => "antigravity",
            AgentId::Dsh => "dsh",
            AgentId::Hermes => "hermes",
            AgentId::Openclaw => "openclaw",
            AgentId::Codebuddy => "codebuddy",
            AgentId::Workbuddy => "workbuddy",
            AgentId::Zcode => "zcode",
            AgentId::CraftAgents => "craft-agents",
            AgentId::Devin => "devin",
            AgentId::Kilo => "kilo",
            AgentId::GrokBot => "grok-bot",
            AgentId::MimoCode => "mimo-code",
            AgentId::DoubaoWork => "doubao-work",
            AgentId::QwenWork => "qwenwork",
            AgentId::Alma => "alma",
            // 与 kooky 的 AgentTemplate.droid.id 同一个:kooky://resume 按它点名
            AgentId::Droid => "droid",
            AgentId::Finch => "finch",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "claude-code" => Some(AgentId::ClaudeCode),
            "codex" => Some(AgentId::Codex),
            "qoder" => Some(AgentId::Qoder),
            "copilot" => Some(AgentId::Copilot),
            "cursor" => Some(AgentId::Cursor),
            "opencode" => Some(AgentId::Opencode),
            "kiro" => Some(AgentId::Kiro),
            "gemini" => Some(AgentId::Gemini),
            "pi" => Some(AgentId::Pi),
            "omp" => Some(AgentId::Omp),
            "grok" => Some(AgentId::Grok),
            "kimi" => Some(AgentId::Kimi),
            "antigravity" => Some(AgentId::Antigravity),
            "dsh" => Some(AgentId::Dsh),
            "hermes" => Some(AgentId::Hermes),
            "openclaw" => Some(AgentId::Openclaw),
            "codebuddy" => Some(AgentId::Codebuddy),
            "workbuddy" => Some(AgentId::Workbuddy),
            "zcode" => Some(AgentId::Zcode),
            "craft-agents" => Some(AgentId::CraftAgents),
            "devin" => Some(AgentId::Devin),
            "kilo" => Some(AgentId::Kilo),
            "grok-bot" => Some(AgentId::GrokBot),
            "mimo-code" => Some(AgentId::MimoCode),
            "doubao-work" => Some(AgentId::DoubaoWork),
            "qwenwork" => Some(AgentId::QwenWork),
            "alma" => Some(AgentId::Alma),
            "droid" => Some(AgentId::Droid),
            "finch" => Some(AgentId::Finch),
            _ => None,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "Claude Code",
            AgentId::Codex => "Codex",
            // 2026-11-24 起也读 Qoder IDE / Qoder CN 的任务转录,不再只是命令行(Antigravity 先例)
            AgentId::Qoder => "Qoder",
            AgentId::Copilot => "Copilot CLI",
            AgentId::Cursor => "Cursor",
            AgentId::Opencode => "OpenCode",
            AgentId::Kiro => "Kiro",
            AgentId::Gemini => "Gemini CLI",
            AgentId::Pi => "Pi",
            AgentId::Omp => "Oh My Pi",
            AgentId::Grok => "Grok Build",
            AgentId::Kimi => "Kimi Code",
            AgentId::Antigravity => "Antigravity",
            AgentId::Dsh => "DeepSeek Harness",
            AgentId::Hermes => "Hermes Agent",
            AgentId::Openclaw => "OpenClaw",
            AgentId::Codebuddy => "CodeBuddy",
            AgentId::Workbuddy => "WorkBuddy",
            AgentId::Zcode => "ZCode",
            AgentId::CraftAgents => "Craft Agents",
            AgentId::Devin => "Devin",
            AgentId::Kilo => "Kilo Code",
            AgentId::GrokBot => "Grok Bot",
            AgentId::MimoCode => "MiMo Code",
            AgentId::DoubaoWork => "Doubao Work",
            // 阿里的桌面 agent,app 里显示的名字是「千问办公」;与别家一样用拉丁字母,取包名
            // QwenWorkCN 的写法(Doubao Work 先例)。中文名在 parse_agent 里当别名认
            AgentId::QwenWork => "Qwen Work",
            AgentId::Alma => "Alma",
            // Factory 的 coding agent;产品名就叫 Droid(Codex、Devin 同样不带公司名)
            AgentId::Droid => "Droid",
            // 桌面 app,界面里就叫 Finch;与 ZCode 一样直接用 app 名
            AgentId::Finch => "Finch",
        }
    }

    /// agent 品牌图标的 PNG 路径,字节在 `crate::brands`(lobe-icons 素材,
    /// 与 kooky 同源)。后缀必须带上(与 SVG 图标同理,漏后缀 = 静默空白)。
    /// Copilot/Cursor/OpenCode/Pi/Grok/Kimi 是单色字形(白色+alpha):深色模式
    /// 用白色版,浅色模式用 `-light`(深墨 #2B2A26)版——等效 kooky 的染色;
    /// Qoder 是白/黑字形配绿色品牌色,同样按模式切图;Hermes(Nous 的少女字形)
    /// 浅色用墨色透明底字形,**深色不能用白色实心字形**——细节密、16px 下糊成一团白
    /// (用户 2026-09-03 反馈),深色改用官方形态「白色圆角底 + 墨色画」的贴片;
    /// 其余彩色品牌(Claude/Codex/Gemini/Kiro/Omp/Antigravity/OpenClaw 的红龙虾)
    /// 保持原色,两模式通用。
    pub fn brand_icon(&self, dark: bool) -> &'static str {
        match self {
            AgentId::ClaudeCode => "brands/claude-code.png",
            AgentId::Codex => "brands/codex.png",
            AgentId::Qoder => {
                if dark {
                    "brands/qoder.png"
                } else {
                    "brands/qoder-light.png"
                }
            }
            AgentId::Copilot => {
                if dark {
                    "brands/copilot.png"
                } else {
                    "brands/copilot-light.png"
                }
            }
            AgentId::Cursor => {
                if dark {
                    "brands/cursor.png"
                } else {
                    "brands/cursor-light.png"
                }
            }
            AgentId::Opencode => {
                if dark {
                    "brands/opencode.png"
                } else {
                    "brands/opencode-light.png"
                }
            }
            AgentId::Kiro => "brands/kiro.png",
            AgentId::Gemini => "brands/gemini.png",
            AgentId::Pi => {
                if dark {
                    "brands/pi.png"
                } else {
                    "brands/pi-light.png"
                }
            }
            AgentId::Omp => "brands/omp.png",
            AgentId::Grok => {
                if dark {
                    "brands/grok.png"
                } else {
                    "brands/grok-light.png"
                }
            }
            AgentId::Kimi => {
                if dark {
                    "brands/kimi.png"
                } else {
                    "brands/kimi-light.png"
                }
            }
            AgentId::Antigravity => "brands/antigravity.png",
            AgentId::Dsh => "brands/deepseek.png",
            AgentId::Hermes => {
                if dark {
                    "brands/hermes.png"
                } else {
                    "brands/hermes-light.png"
                }
            }
            AgentId::Openclaw => "brands/openclaw.png",
            AgentId::Codebuddy => "brands/codebuddy.png",
            AgentId::Workbuddy => "brands/workbuddy.png",
            // 官方 app 图标(黑底白 Z),两模式通用
            AgentId::Zcode => "brands/zcode.png",
            AgentId::CraftAgents => "brands/craft-agents.png",
            // 官网现用的单色标志(三个六边形、中间一个圆形缺口,devin.ai 的 SVG 渲染),
            // 与 Cursor / Grok 一样按模式取白版或深墨版。lobe-icons 那版蓝青绿六段链不是
            // 官网现用的;Devin Desktop 的 app 图标是整块圆角方块加蓝图网格,侧栏尺寸下只剩噪点
            AgentId::Devin => {
                if dark {
                    "brands/devin.png"
                } else {
                    "brands/devin-light.png"
                }
            }
            // lobe-icons 的 kilocode 字形(方框里的像素 "kilo",与官方标志同形),只有单色版,
            // 同 Cursor / Devin 按模式取白版或深墨版
            AgentId::Kilo => {
                if dark {
                    "brands/kilo.png"
                } else {
                    "brands/kilo-light.png"
                }
            }
            // 官方 app 图标(黑底圆角方块里一张带两只眼睛的白脸),两模式通用,ZCode 同款。图标里只有
            // 256px 的位图,侧栏尺寸下够用
            AgentId::GrokBot => "brands/grok-bot.png",
            // 官网 favicon 与 lobe-icons 的 xiaomimimo 是同一个单色字标(上 "Xiaomi"、下 "MIMO"),
            // 同 Kilo / Devin 按模式取白版或深墨版
            AgentId::MimoCode => {
                if dark {
                    "brands/mimo-code.png"
                } else {
                    "brands/mimo-code-light.png"
                }
            }
            // lobe-icons 的 Doubao 彩色标志(蓝、青、紫三瓣,豆包 app 与官网同一个),两模式通用
            AgentId::DoubaoWork => "brands/doubao-work.png",
            // 官方 app 图标(QwenWorkCN.app 的 icon.icns),两模式通用,ZCode 同款
            AgentId::QwenWork => "brands/qwenwork.png",
            // 官方 app 图标(白色圆角方块上的黑线条少女),两模式通用,ZCode 同款
            AgentId::Alma => "brands/alma.png",
            // Factory 官网 favicon 的风车标志(lobe-icons 没有),单色,同 Cursor / Devin 按模式取
            // 白版或深墨版
            AgentId::Droid => {
                if dark {
                    "brands/droid.png"
                } else {
                    "brands/droid-light.png"
                }
            }
            // 官方 app 图标(Finch.app 的 icon.icns 导出的 256px 位图,归一到 640),白色圆角方块上
            // 一只绿鸟,两模式通用
            AgentId::Finch => "brands/finch.png",
        }
    }

    /// Insights 趋势图的 agent 序列色:有彩色品牌的家取品牌色(从内嵌 PNG 取主色,
    /// 与侧栏图标同调),单色字形的家(Copilot/Cursor/OpenCode/Pi/Grok/Kimi)
    /// 给固定备选色——同一家在任何机器上颜色都不变,相邻常见组合(Claude/Codex/
    /// Cursor/Copilot)互不撞色。两模式共用(用户 2026-09-03:单色阶梯分不清)。
    /// 年度总结的图用它提亮的那一版(`glow_color`),所以放在 wake-core。
    pub fn series_color(&self) -> u32 {
        match self {
            // Claude 品牌橙
            AgentId::ClaudeCode => 0xD97757,
            AgentId::Codex => 0x7A8DFF,
            AgentId::Grok => 0x8A7F73,
            AgentId::Dsh => 0x4D6BFE,
            AgentId::Cursor => 0x2DB6C8,
            AgentId::Opencode => 0xC98A2E,
            AgentId::Pi => 0x3AAE8C,
            AgentId::Omp => 0xB05CE6,
            AgentId::Kiro => 0x9148FF,
            AgentId::Kimi => 0xE4739E,
            AgentId::Gemini => 0x3B8BD9,
            AgentId::Copilot => 0x6E9C3F,
            AgentId::Antigravity => 0x648AB5,
            AgentId::Qoder => 0x2BB454,
            AgentId::Hermes => 0xE0B040,
            AgentId::Openclaw => 0xE04A4A,
            AgentId::Codebuddy => 0x6C4DFF,
            AgentId::Workbuddy => 0x0EC8A9,
            // 品牌是黑白的,趋势图里给一档中性石板灰
            AgentId::Zcode => 0x8B95A5,
            // app 图标像素 "C" 的紫(取自内嵌 PNG),比 Kiro 的电光紫灰、暗
            AgentId::CraftAgents => 0x9570BE,
            // 标志是单色的,给一档天蓝(Devin Desktop 的主色系),蓝色家族里离 Gemini、
            // Cursor 都最远的一档
            AgentId::Devin => 0x3BB3F1,
            // 品牌柠檬黄 #F7F569 在白底上几乎看不见(对比 1.15),压深一档;离 Hermes 的
            // 金色 ΔE00 11.9(色板里最近的一对只有 5.4)
            AgentId::Kilo => 0xC8C035,
            // 品牌是黑白的,色板里已有两档灰(Grok Build、ZCode),再加一档分不出来;给离全部现有
            // 颜色最远的一档深莓红(最近的 Kimi 粉 ΔE00 19.9)
            AgentId::GrokBot => 0xAC396D,
            // 标志是单色字标,MiMo Code 的横幅把 "MIMO" 涂成橙色:取小米标准橙,离 Claude 橙 ΔE00
            // 11.7(Kilo 那档离 Hermes 11.9),比横幅原色(离 Claude 8.7)分得开
            AgentId::MimoCode => 0xFF6900,
            // 标志的蓝、青、紫三色在色板里都有近邻(CodeBuddy 8.6、WorkBuddy 6.2、Oh My Pi 5.4);
            // 取标志的青色压深一档,离最近的 Cursor ΔE00 20.0
            AgentId::DoubaoWork => 0x367B7D,
            // app 图标的品牌绿 #00CB5E 离 Qoder 绿只有 ΔE00 6.1,压深一档:最近的 Qoder、Copilot
            // 都是 14.1
            AgentId::QwenWork => 0x0B8A4C,
            // 品牌是黑白线条画,色板里已有两档灰(Grok Build、ZCode);在中等亮度里给离全部现有颜色最远
            // 的一档铁锈红(最近的 OpenClaw 红 ΔE00 20.7)
            AgentId::Alma => 0xA04000,
            // 品牌是黑白风车;色板在中等亮度里已经很挤,给离全部现有颜色最远的一档群青(最近的
            // CodeBuddy 紫 ΔE00 15.5)
            AgentId::Droid => 0x2828BD,
            // app 图标的薄荷绿与 Pi、WorkBuddy、Qwen Work 三个绿都只有 ΔE00 3~7;压深转青一档,
            // 最近的 Pi 11.1、第二近 11.2(与 Kilo、MiMo 的 11.7/11.9 同一量级)
            AgentId::Finch => 0x1B9891,
        }
    }

    /// 年度总结的卡片与海报(都是深底)用的 agent 色:`series_color` 保持色相,在 OKLCH 里把亮度
    /// 提到至少 0.76、色度按同一比例放大(饱和程度不变),出了 sRGB 色域就收色度;本来就够亮的
    /// (Hermes、Kilo)不动。这样 Claude Code 落在 #FD8E6A、Cursor 在 #32C6D9,贴着 2026-12-21
    /// 用户选的示意稿亮色 #FF9163 / #3CC4D6。Insights 的图表仍用 `series_color`
    pub fn glow_color(&self) -> u32 {
        brighten(self.series_color())
    }
}

/// 会话元数据 —— 列表页/索引库统一模型
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    /// 全局唯一键: 本地 `{agent}:{native_id}`,远程 `{agent}:{host}:{native_id}`。
    /// agent 恒为首段(scanner 的易主检测按 `split(':').next()` 取 agent);
    /// host 段只由 adapters::remote 的装饰器在解析出口插入,adapter 本体
    /// 永远生产本地格式
    pub key: String,
    /// 原生会话 id(resume 用;不含 host 段)
    pub id: String,
    /// 远程 host 名(Settings 里配置的 SSH 目标);空 = 本地会话。
    /// 只由 RemoteAdapter 装饰器填充,各家 adapter 构造时一律留空
    #[serde(default)]
    pub host: String,
    pub agent: AgentId,
    pub title: String,
    pub project_path: String,
    pub project_name: String,
    pub file_path: String,
    /// epoch ms
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: i64,
    pub size_bytes: i64,
    pub git_branch: Option<String>,
    pub model: Option<String>,
    /// 会话终身累计的 token,各家同一个口径:每次模型调用算一次,输入 + 输出 + 缓存写入 + **缓存
    /// 读取**(2026-12-25 用户定:原先 Claude Code、OpenCode / Kilo、MiMo 不算缓存读取,Codex 等家的
    /// 总数本来就含,加在一起、排在一张榜上没有意义;外面的统计工具也都算)。输入字段含不含缓存各家
    /// 不同,别加重。None = 这家不记
    pub tokens_used: Option<i64>,
    pub archived: bool,
    pub source: Option<String>,
    /// agent 派出去的子会话(子代理、工作流里的一步):开头那句"用户消息"是派活的 agent 写的,
    /// Insights 的提问数与会话数不算它(token 照算)。用户自己分出去的分支 / 分叉、侧聊不是。
    /// 由各家解析时填,扫描写进 sessions.spawned;共享的会话行读取(SESSION_COLS)不取它——只读
    /// 旁路也走那套 SELECT,取了就得把 NEWEST_COLUMN 改指它、对还没被 GUI 迁移过的库拒开。所以
    /// 从库里读回来的 SessionMeta 这一位恒为 false,别拿读回来的 meta 写回库
    #[serde(default)]
    pub spawned: bool,
    // app 自有状态(user_data 表)
    pub favorite: bool,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallView {
    pub id: String,
    pub name: String,
    pub input_preview: String,
    pub input: Option<String>,
    pub output: Option<String>,
    pub is_error: bool,
    /// 这次调用派出去的子会话的原生 id(Claude 的 Task / Agent、OpenCode 的 task…):子会话与这份
    /// 转录同一家、同一台机器,key 由用的地方按这份转录的 agent 与 host 拼。详情页的"打开子代理
    /// 会话"按它跳。对不上的家给 None
    pub child_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageKind {
    Text,
    Meta,
    CompactSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    System,
}

impl Role {
    /// 人读标题(导出与 wake-mcp 的消息头共用;`as_str` 是落库/传输用的小写)
    pub fn title(&self) -> &'static str {
        match self {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::System => "System",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::System => "system",
        }
    }
}

/// 会话正文里携带的一张图片。这里保存 PNG/JPEG 等原始编码字节，
/// 不是解码后的像素；adapter 只在详情解析路径填充，索引路径仅保留占位符。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub media_type: String,
    pub bytes: Vec<u8>,
    /// 图片在消息纯文本中的字节偏移。多个图片可共享同一偏移，表示连续图片块。
    #[serde(default)]
    pub text_offset: usize,
}

/// 详情页统一消息模型
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptMessage {
    /// 会话内稳定序号(搜索定位锚点)
    pub seq: i64,
    pub role: Role,
    pub kind: MessageKind,
    pub text: String,
    pub truncated: bool,
    pub tool_calls: Vec<ToolCallView>,
    pub thinking: Option<String>,
    /// epoch ms
    pub timestamp: Option<i64>,
    pub model: Option<String>,
    /// 随消息出现的图片，保持源内容块的顺序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SidechainInfo {
    pub id: String,
    pub agent_type: Option<String>,
    pub description: Option<String>,
    pub tool_use_id: Option<String>,
    /// 这份转录同时作为子会话入库时,那条子会话的原生 id(MCP 的页脚列子会话时就不再重复列它)
    pub session_id: Option<String>,
}

impl SidechainInfo {
    /// 边车给的"是谁、干什么":`Explore: find the watcher code`;两项都没有时为空串。
    /// 导出的 `## ⑂ Subagent:` 标题与 MCP 的 subagent 事实行共用,别各拼一份
    pub fn label(&self) -> String {
        [self.agent_type.as_deref(), self.description.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(": ")
    }
}

#[derive(Debug, Clone)]
pub struct ParsedTranscript {
    pub meta: SessionMeta,
    pub mainline: Vec<TranscriptMessage>,
    pub sidechains: Vec<SidechainInfo>,
    pub unknown_line_count: u32,
}

/// FTS 索引单元(从解析后消息派生,seq 与详情页一致)
#[derive(Debug, Clone)]
pub struct IndexUnit {
    pub seq: i64,
    pub sidechain_id: Option<String>,
    pub role: Role,
    pub timestamp: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SessionFileRef {
    pub agent: AgentId,
    pub native_id: String,
    pub file_path: String,
    pub mtime_ms: i64,
    pub size: i64,
}

impl SessionFileRef {
    /// 从库内 meta 重建(打开详情/导出等 UI 入口共用)。SQLite 型会话的
    /// file_path 是虚拟路径(`<db>#<id>`),stat 失败时回退库内时间与大小。
    pub fn from_meta(meta: &SessionMeta) -> Self {
        let stat = std::fs::metadata(&meta.file_path).ok();
        Self {
            agent: meta.agent,
            native_id: meta.id.clone(),
            file_path: meta.file_path.clone(),
            mtime_ms: stat
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(meta.updated_at),
            size: stat.map(|m| m.len() as i64).unwrap_or(meta.size_bytes),
        }
    }
}

/// 转录没变时也能从侧档刷新的元数据(`AgentAdapter::sidecar_updates`)。`None` = 这份侧档
/// 不知道,不是"清空"
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidecarMeta {
    pub project: Option<String>,
    pub model: Option<String>,
    /// 来源徽章(Cursor:IDE 库里的 composer 晚于转录落盘时,解析那一刻还判不出是 IDE 起的)
    pub source: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedSession {
    pub meta: SessionMeta,
    pub units: Vec<IndexUnit>,
    pub unknown_line_count: u32,
    /// agent 在这个会话里查 Wake 的每一次调用(MCP 的 wake_* 工具、shell 里的
    /// wake-cli / wake-mcp),落 wake_lookups 表。与 units 同一处派生
    /// (`ParsedSession::derive`):自指回声过滤把这些调用从索引里跳过了,不记就没有仪表
    pub wake_lookups: Vec<WakeLookup>,
    /// 这条会话是外壳产品借本家引擎开的副本(Alma 用 ACP 跑的 Codex)时,原件是外壳那边的哪个会话:
    /// (外壳, 原生 id)。引擎那一家解析时按内容认出来(`parse_utils::shell_context`);原件在索引里时
    /// 扫描把它记成认领、不入库,原件不在了放回来(不变量 9,`Store::sync_linked_claims`)
    pub copy_of: Option<(AgentId, String)>,
    /// 这个会话花掉的 token 的明细:一次模型调用一笔,来源只给合计的一笔了事,落 usage 表
    /// (`ParsedSession::with_usage`)。各笔之和不超过 `meta.tokens_used`;差的那部分(来源
    /// 另报的合计比逐次相加的大,或者这家根本不逐次记)入库时补成一行(`db::replace_usage`)
    pub usage: Vec<UsageEvent>,
}

/// 一笔用量里的 token,按计费方式分开。各项互不重叠,加起来就是这一笔的合计(口径见
/// `SessionMeta::tokens_used`)——分开存是为了以后按各家的单价估算花费,合计仍是原来那个数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenKinds {
    /// 没走缓存的输入
    pub input: i64,
    /// 输出(含推理)
    pub output: i64,
    /// 写进缓存、保留 5 分钟的
    pub cache_write_5m: i64,
    /// 写进缓存、保留 1 小时的
    pub cache_write_1h: i64,
    /// 写进缓存、来源没说保留多久的
    pub cache_write: i64,
    /// 从缓存读出来的
    pub cache_read: i64,
    /// 来源只给了合计、分不出是哪一类的
    pub unsplit: i64,
}

impl TokenKinds {
    /// 四项互不重叠的来源(Anthropic 形:input 不含缓存)
    pub fn exclusive(input: i64, output: i64, cache_write: i64, cache_read: i64) -> Self {
        Self {
            input: input.max(0),
            output: output.max(0),
            cache_write: cache_write.max(0),
            cache_read: cache_read.max(0),
            ..Self::default()
        }
    }

    /// input 里已经含着缓存读写的来源(OpenAI 形:Codex、Alma、Craft):合计就是 input + output,
    /// 缓存那两项由 `fit` 从 input 里减出来,免得加重(缓存比 input 还多的整笔当作分不开的)
    pub fn input_inclusive(input: i64, output: i64, cache_write: i64, cache_read: i64) -> Self {
        Self::exclusive(input, output, cache_write, cache_read)
            .fit(input.max(0).saturating_add(output.max(0)))
    }

    /// 只有合计
    pub fn unsplit(total: i64) -> Self {
        Self {
            unsplit: total.max(0),
            ..Self::default()
        }
    }

    pub fn total(&self) -> i64 {
        self.prompt()
            .saturating_add(self.output)
            .saturating_add(self.unsplit)
    }

    /// 这一次调用送进模型的长度(输入 + 缓存读写):有的模型提示超过某个长度就换一套单价
    pub fn prompt(&self) -> i64 {
        self.input
            .saturating_add(self.cache_write_5m)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.cache_write)
            .saturating_add(self.cache_read)
    }

    /// 缓存写入按保留时长分开(来源给了的话):两段加起来超过总数的按总数封顶,不足的留在
    /// "没说多久"那一项里——总数是准的,拆分偶尔对不上(Claude Code 一次调用中途换了模型时,
    /// 顶层只报最后一段)
    pub fn split_cache_write(mut self, five_minutes: i64, one_hour: i64) -> Self {
        let total = self.cache_write_5m + self.cache_write_1h + self.cache_write;
        self.cache_write_5m = five_minutes.clamp(0, total);
        self.cache_write_1h = one_hour.clamp(0, total - self.cache_write_5m);
        self.cache_write = total - self.cache_write_5m - self.cache_write_1h;
        self
    }

    /// 让各项之和等于来源报的合计 `total`(合计是会话 token 数的口径,不能因为拆分而变):
    /// 少的补进 `unsplit`;多的说明 input 里含着别的项,从 input 里减,还多就整笔当作分不开的
    pub fn fit(mut self, total: i64) -> Self {
        let total = total.max(0);
        let sum = self.total();
        if sum < total {
            self.unsplit += total - sum;
        } else if sum > total {
            let excess = sum - total;
            if self.input >= excess {
                self.input -= excess;
            } else {
                return Self::unsplit(total);
            }
        }
        self
    }

    pub fn add(&mut self, other: &Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_write_5m = self.cache_write_5m.saturating_add(other.cache_write_5m);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.unsplit = self.unsplit.saturating_add(other.unsplit);
    }
}

/// 会话里的一笔用量:一次模型调用,或者来源只给得出的一段合计
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageEvent {
    /// 这一笔发生的时间(epoch ms);None = 来源不记,入库时落在会话开始那一刻
    pub timestamp: Option<i64>,
    /// 这一笔用的模型;None = 来源不记,入库时用会话的模型
    pub model: Option<String>,
    /// 快速模式下的调用(同一个模型单价更高)
    pub fast: bool,
    /// 这次调用的提示长度落在哪一档(`prompt_tier`);不是单次调用的记 0
    pub tier: u8,
    pub tokens: TokenKinds,
}

impl UsageEvent {
    /// 一次模型调用
    pub fn new(timestamp: Option<i64>, model: Option<&str>, tokens: TokenKinds) -> Self {
        Self {
            timestamp: timestamp.filter(|ts| *ts > 0),
            model: model
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string),
            fast: false,
            tier: prompt_tier(tokens.prompt()),
            tokens,
        }
    }

    /// 只有会话级合计的来源:一笔了事,时间与模型入库时跟会话走
    pub fn session_total(tokens: TokenKinds) -> Self {
        Self {
            tier: 0,
            ..Self::new(None, None, tokens)
        }
    }
}

/// 几笔用量的合计;0 给 None(`SessionMeta::tokens_used` 的"这家不记")
pub fn usage_total(usage: &[UsageEvent]) -> Option<i64> {
    let total = usage
        .iter()
        .fold(0i64, |sum, event| sum.saturating_add(event.tokens.total()));
    (total > 0).then_some(total)
}

/// usage 表一格的长度:15 分钟。每行的 `slot` 是这一格的起点(epoch ms,UTC)。世界上所有时区
/// 与 UTC 的差都是 15 分钟的整数倍,所以按格存、读的时候再换成本地日期,换时区也不会算错天
pub const USAGE_SLOT_MS: i64 = 15 * 60 * 1000;

/// 时间 → 它所在那一格的起点;没有时间(0 或负数)给 0,入库后不进任何一天、只进合计
pub fn usage_slot(timestamp_ms: i64) -> i64 {
    if timestamp_ms > 0 {
        timestamp_ms - timestamp_ms % USAGE_SLOT_MS
    } else {
        0
    }
}

/// 一次调用的提示长度落在哪一档(usage.tier):0 = 10 万以内,1 = 20 万以内,2 = 27.2 万以内,
/// 3 = 更长。三条线是眼下各家"长提示换单价"的门槛(Claude Haiku 5.5 的 10 万、Gemini 的 20 万、
/// GPT 的 27.2 万);只有合计、不知道每次多长的记 0
pub fn prompt_tier(prompt_tokens: i64) -> u8 {
    [100_000, 200_000, 272_000]
        .iter()
        .filter(|limit| prompt_tokens > **limit)
        .count() as u8
}

#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub agents: Vec<AgentId>,
    pub favorite_only: bool,
    pub include_archived: bool,
    /// 只返回会话树的可见根节点。父节点不存在或被当前归档口径隐藏时，
    /// 子节点会提升为根，避免形成无法从列表进入的孤儿会话。
    pub roots_only: bool,
    pub title_query: Option<String>,
    pub sort: SortKey,
    /// false = 降序(默认,新到旧/多到少)
    pub ascending: bool,
    pub limit: i64,
    pub offset: i64,
    /// 只要 updated_at ≥ 此刻(epoch ms)的会话;None = 不限(wake-mcp 的 since)
    pub updated_since: Option<i64>,
    /// 项目路径并集;空 = 不限。UI 的单选项目给一个元素,wake-mcp 的 monorepo
    /// 匹配给多个——只此一个字段,别再加"单个项目"的孪生。
    /// 新增筛选字段要同时教会 db.rs `push_session_filters` 与 workbench 的两面
    /// 镜子(`same_session_query` / `session_matches_filter`)
    pub project_paths: Vec<String>,
    /// true = 排序不把置顶提前(wake-mcp 的"最近会话"要的是真按时间;GUI 列表
    /// 保持置顶优先,默认 false)
    pub ignore_pins: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Updated,
    Created,
    Messages,
}

#[derive(Debug, Clone)]
pub struct ProjectInfo {
    pub path: String,
    pub name: String,
    pub session_count: i64,
    pub last_active: i64,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub session: SessionMeta,
    pub seq: i64,
    pub sidechain_id: Option<String>,
    pub role: String,
    pub snippet: String,
    pub timestamp: Option<i64>,
}

/// 全文搜索的筛选面(`Store::search_with`)。`Store::search(q, agents, project,
/// limit)` 是它的便捷形态,UI 用;wake-mcp 需要多项目并集与时间下界
#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    pub agents: Vec<AgentId>,
    /// 项目路径并集;空 = 不限
    pub project_paths: Vec<String>,
    /// 只要 updated_at ≥ 此刻(epoch ms)的会话
    pub updated_since: Option<i64>,
    /// 命中行上限(消息级);0 = 默认 60
    pub limit: i64,
}

/// Insights 页统计快照(`Store::insights` 一次算好)。归档了的会话也算(2026-12-25:数的是
/// 真用过的,归档只管列表里看不看得见);"prompts" = 主线用户消息(role=user 且非 sidechain)。
/// daily 是**全时段**活跃日谱(仅含有时间戳的行,升序)——热力图窗口、
/// streak、busiest day 都由它派生,不另设第二份日数据。
#[derive(Debug, Clone, Default)]
pub struct InsightsData {
    /// 快照的"今天"(查询时传入的本地日):streak 与热力图末列共用它,
    /// 渲染层不再各自读时钟——跨午夜也不会互相错位
    pub as_of: chrono::NaiveDate,
    pub sessions: i64,
    pub prompts: i64,
    /// 全部 token(usage 表各行之和);多数 adapter 无 token 数据,0 = 不展示
    pub tokens: i64,
    /// 按花掉那天的 (日, token) 序列(升序,不含未来日;没有时间的用量不在里面,只进 `tokens`)。
    /// "Last 7 days" 的 Tokens(`week_ending(..).tokens`,会话页空白处的"近 7 天 token"也是它:
    /// 按每次调用的时间归窗,七天前开、这周还在跑的会话这周花的照算,子会话照算)与周对比由它派生
    pub daily_tokens: Vec<(chrono::NaiveDate, i64)>,
    /// Last 7 days 窗里有会话的项目(会话口径同 `daily_sessions`:用户自己开的、按创建日归窗、
    /// 同一张去重表;各项会话数之和 = Last 7 days 的 Sessions,只差这周开了、已经归档或转录没了
    /// 的——那些只在数里,点进去的列表里没有),按最近活动倒序。会话页空白处
    /// "Projects this week" 用(2026-12-20)
    pub projects_week: Vec<ProjectActivity>,
    /// 还在列表里的全部会话按项目(同样不含归档了的、转录没了的),按最近活动倒序——这周一条会话
    /// 都没有时,空白处退到 "Recent projects" 用它
    pub projects_recent: Vec<ProjectActivity>,
    pub project_count: i64,
    /// 最早会话 created_at(ms);0 = 库内无有效时间
    pub first_ts: i64,
    /// 截至 as_of 的连续活跃天数(今天尚无活动时从昨天起算,GitHub 惯例)
    pub current_streak: i64,
    pub longest_streak: i64,
    pub daily: Vec<(chrono::NaiveDate, i64)>,
    /// 本地时段分布(0–23 时)
    pub hourly: [i64; 24],
    /// 星期分布,周一起始(与热力图同序)
    pub weekday: [i64; 7],
    /// 月份分布(1–12 月聚合到 12 桶,跨年叠加)
    pub monthly: [i64; 12],
    /// 每家 agent 的三个度量,按会话数(不含子会话)降序;UI 切换度量时自行重排
    pub agents: Vec<UsageTally>,
    /// 全量项目——不截断,top-N 由 UI 按当前度量排序后取(SQL 里加 LIMIT
    /// 会让 Prompts/Tokens 榜漏掉会话数排不进前列的项)
    pub projects: Vec<UsageTally>,
    /// 全量模型,同上
    pub models: Vec<UsageTally>,
    /// 按会话创建日的 (日, 会话数) 序列(升序,仅有效日期、不含未来日)。
    /// "Last 7 days" 周对比由它与 daily、daily_tokens 派生
    pub daily_sessions: Vec<(chrono::NaiveDate, i64)>,
    /// 各 agent 近 53 周(周一起始,末项 = as_of 所在周)的每周 prompts;
    /// 与热力图同一时间窗,按总量降序。**不按模型出趋势**:messages 表没有
    /// 逐条 model,会话级 `model` 是末态,按它归因会把整段历史改写成最后
    /// 用的那个模型(2026-09-03 Codex review)
    pub trend_agents: Vec<TrendSeries>,
    /// 近 7 天各家 agent 查 Wake 的次数,按接入渠道分列(总数降序,只含 >0 的家)。
    /// 窗与 Last 7 days 同(as_of 收尾的 7 天),按每次调用所在消息的时刻归窗,
    /// 缺时间戳的退回会话 updated_at
    pub wake_lookups_7d: Vec<LookupTally>,
}

/// 一个项目在某个范围里的会话:数量、最近活动、有哪几家 agent(各几条,多到少)。路径为空 = 没归属
/// 的一组(Unknown project)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectActivity {
    pub path: String,
    pub name: String,
    pub sessions: i64,
    /// 这些会话里最晚的 updated_at(ms)
    pub last_active: i64,
    pub agents: Vec<(String, i64)>,
}

/// 时间窗内的度量(Last 7 days 与其前 7 天各一份)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowStats {
    pub sessions: i64,
    pub prompts: i64,
    pub active_days: i64,
    /// 窗里花掉的 token(按每次调用的时间)
    pub tokens: i64,
}

/// 趋势图的一条序列:`weekly` 长 TREND_WEEKS,末项是 as_of 所在周,向前逐周
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrendSeries {
    pub name: String,
    pub weekly: Vec<i64>,
}

impl TrendSeries {
    pub fn total(&self) -> i64 {
        self.weekly.iter().sum()
    }
}

/// 趋势图与热力图共用的周数:52 整周 + 本周
pub const TREND_WEEKS: usize = 53;

impl InsightsData {
    /// 有没有可看的:任何一条会话(归档了的、转录没了数字还留着的都算),agent 派出去的子会话也算
    /// ——会话数不算它们,它们的 token 与榜单照样要显示,不能拿 `sessions > 0` 判(榜单每家 agent
    /// 一行,含子会话)
    pub fn has_activity(&self) -> bool {
        !self.agents.is_empty()
    }

    /// 活跃天数 = daily 长度(派生不另存,免第二个写入点失步)
    pub fn active_days(&self) -> i64 {
        self.daily.len() as i64
    }

    pub fn busiest_day(&self) -> Option<(chrono::NaiveDate, i64)> {
        self.daily.iter().max_by_key(|(_, n)| *n).copied()
    }

    /// 以 `ending` 收尾的 7 天闭区间内的度量。会话按创建日归属,prompts 按
    /// 消息日,token 按花掉那天;active_days 数的是有 prompt 的日子(与热力图同口径)。
    /// 三个日序列都升序,二分定位后只读窗内的行(每帧调用,别线性扫全史)
    pub fn week_ending(&self, ending: chrono::NaiveDate) -> WindowStats {
        let start = week_window_start(ending);
        let window = |days: &[(chrono::NaiveDate, i64)]| -> (i64, i64) {
            let from = days.partition_point(|(d, _)| *d < start);
            days[from..]
                .iter()
                .take_while(|(d, _)| *d <= ending)
                .fold((0, 0), |(sum, n), (_, v)| (sum + v, n + 1))
        };
        let (prompts, active_days) = window(&self.daily);
        WindowStats {
            sessions: window(&self.daily_sessions).0,
            prompts,
            active_days,
            tokens: window(&self.daily_tokens).0,
        }
    }

    /// 最近 7 天与其前 7 天
    pub fn last_week_pair(&self) -> (WindowStats, WindowStats) {
        (
            self.week_ending(self.as_of),
            self.week_ending(self.as_of - chrono::Days::new(7)),
        )
    }

    /// 趋势图/热力图窗口的首个周一(末列 = as_of 所在周)
    pub fn trend_start(&self) -> chrono::NaiveDate {
        week_start(self.as_of) - chrono::Days::new((TREND_WEEKS as u64 - 1) * 7)
    }
}

/// 周起始 = 周一。Insights 所有"按周"的口径(趋势分桶、热力图列、窗口起点)
/// 只此一处
pub fn week_start(day: chrono::NaiveDate) -> chrono::NaiveDate {
    use chrono::Datelike as _;
    day - chrono::Days::new(day.weekday().num_days_from_monday() as u64)
}

/// Last 7 days 窗的首日(`ending` 收尾的 7 天闭区间)。按日比较的 `week_ending` 与
/// 按时刻比较的 `week_window_start_ms` 同一个定义,窗口只在这里定一次
pub fn week_window_start(ending: chrono::NaiveDate) -> chrono::NaiveDate {
    ending - chrono::Days::new(6)
}

/// 同一窗的起点换成 epoch ms(本地零点):按调用时刻归窗的 SQL 用
pub fn week_window_start_ms(ending: chrono::NaiveDate) -> i64 {
    week_window_start(ending)
        .and_hms_opt(0, 0, 0)
        .and_then(local_ms)
        .unwrap_or(0)
}

/// 本地时间 → epoch ms;夏令时空档里不存在的时刻取最早的解释,None = 无解。
/// since 解析(services/context)与 Insights 的窗起点共用
pub fn local_ms(ndt: chrono::NaiveDateTime) -> Option<i64> {
    use chrono::TimeZone as _;
    chrono::Local
        .from_local_datetime(&ndt)
        .earliest()
        .map(|dt| dt.timestamp_millis())
}

/// 日 → 趋势窗口内的周下标(末项 = as_of 所在周);窗外/未来为 None。
/// 与 `InsightsData::trend_start` 是一对互逆:`trend_start + ix×7 天` 回到该周周一
pub fn trend_week_index(as_of: chrono::NaiveDate, day: chrono::NaiveDate) -> Option<usize> {
    let weeks_back = (week_start(as_of) - week_start(day)).num_days() / 7;
    (0..TREND_WEEKS as i64)
        .contains(&weeks_back)
        .then(|| TREND_WEEKS - 1 - weeks_back as usize)
}

/// Insights 榜单的一行(agent/项目/模型共用)。tokens = 0 表示该组不报
/// token(而非用了 0),UI 按此语义隐藏而不是画空条
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageTally {
    pub name: String,
    pub sessions: i64,
    pub prompts: i64,
    pub tokens: i64,
}

/// agent 查 Wake 的一次调用(解析时从工具调用里认出,落 wake_lookups 表)。
/// `timestamp` 是所在消息的时间,缺则 None——归窗时退回会话的 updated_at
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeLookup {
    pub seq: i64,
    pub timestamp: Option<i64>,
    pub channel: LookupChannel,
    /// MCP 工具名(wake_search 等)或命令行二进制名(wake-cli / wake-mcp);两边都
    /// 出自常量表,所以是 &'static
    pub tool: &'static str,
}

/// 调用走的是哪条接入:MCP 的 wake_* 工具,还是 shell 里的 wake-cli / wake-mcp。
/// MCP 那一路按工具名认、天然精确;CLI 那一路按命令文本认,开发 Wake 自己的机器上
/// 会混进写源码、构建这类命令(2026-09-17 实测),两路分开列才看得清
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupChannel {
    Mcp,
    Cli,
}

impl LookupChannel {
    /// 落库/传输用的小写名
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Cli => "cli",
        }
    }
}

/// Insights "Agents asking Wake" 的一行:近 7 天该家 agent 经两条接入各查了几次
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupTally {
    pub name: String,
    pub mcp: i64,
    pub cli: i64,
}

impl LookupTally {
    pub fn total(&self) -> i64 {
        self.mcp + self.cli
    }
}

/// 搜索 snippet 高亮哨兵(UI 层替换为高亮样式)
pub const HL_OPEN: char = '\u{e000}';
pub const HL_CLOSE: char = '\u{e001}';

/// 单条消息正文入库/传输上限
pub const MAX_MSG_TEXT: usize = 32 * 1024;
/// 单张图片的 base64 文本上限（约 12 MiB 原始图片）。
pub const MAX_IMAGE_B64: usize = 16 * 1024 * 1024;
/// 本地引用图片的读取上限，与内联图片解码后的量级保持一致。
pub const MAX_IMAGE_BYTES: u64 = 12 * 1024 * 1024;
/// tool 输入/输出、thinking 上限
pub const MAX_TOOL_IO: usize = 16 * 1024;
pub const MAX_TITLE: usize = 80;

/// agent 自己写下的记忆文档(Claude Code 的 auto-memory、Codex 的 memories)。Wake
/// 只读:列出、搜索、阅读,不编辑、不同步、不删除——写别家数据破铁律,各家格式
/// 与语义也不同。落 memories 表,扫描收尾时由各家 `list_memories` 按 (agent, host)
/// 整组替换
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDoc {
    /// `{agent}:{path}`,远程 `{agent}:{host}:{path}`——与会话 key 同一构造点
    /// (`session_key`),远程装饰器插 host 的逻辑因此一份通吃;agent 恒为首段
    pub key: String,
    pub agent: AgentId,
    /// 远程 host 名;空 = 本地
    pub host: String,
    pub scope: MemoryScope,
    /// 归属的项目路径。adapter 一般不填(留空),读库时按 `session_key` 连 sessions
    /// 表解析——项目归属随索引走、永远是新的,不在写入时定格;adapter 自己知道
    /// 项目时可以直接填,填了优先。用户级恒空
    pub project_path: String,
    pub project_name: String,
    /// 归属锚点:线程级记忆是它所属的会话,Claude 项目级记忆是该项目目录里最新的
    /// 一条会话(同目录的会话同一个 cwd);用户级为空。只有线程级才在界面上标成
    /// "session memory",项目级的锚点只用来解析项目
    pub session_key: String,
    /// 文件路径;SQLite 型是 `<db>#<id>` 虚拟路径(sqlite_ro::virtual_path)
    pub path: String,
    pub title: String,
    /// epoch ms
    pub updated_at: i64,
    pub size_bytes: i64,
    /// 来自哪个来源(`MemorySource::id`):Settings 的计数、停用后的出库、读失败时的
    /// 冻结都按它
    pub source: String,
    /// 正文原样(含 frontmatter);文件型阅读时先读磁盘,这份是索引与兜底
    pub body: String,
}

/// Memory 页侧栏的导航计数:总数、用户级、按 agent、按解析出的项目(用户级记忆计入
/// 总数、`user` 与 agent,不属于任何项目;没归属的记在 path 为空的那一项)
#[derive(Debug, Clone, Default)]
pub struct MemoryCounts {
    pub total: i64,
    /// 用户级(侧栏的 User memory 行)
    pub user: i64,
    pub agents: Vec<(AgentId, i64)>,
    pub projects: Vec<MemoryProject>,
}

/// 一个项目名下的记忆文件数(path 为空 = 没归属的那一组)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryProject {
    pub path: String,
    pub name: String,
    pub count: i64,
    /// 组内最近一次更新,epoch ms
    pub updated_at: i64,
}

/// 记忆文档归哪一组:用户级一组、没归属一组、其余按项目——GUI 的分组/侧栏/页头与
/// MCP 的组头都从这里派生,判据(scope、project_path 空不空)只写一处
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryGroup<'a> {
    User,
    Unknown,
    Project { path: &'a str, name: &'a str },
}

impl MemoryDoc {
    pub fn group(&self) -> MemoryGroup<'_> {
        if self.scope == MemoryScope::User {
            MemoryGroup::User
        } else if self.project_path.is_empty() {
            MemoryGroup::Unknown
        } else {
            MemoryGroup::Project {
                path: &self.project_path,
                name: &self.project_name,
            }
        }
    }
}

/// 记忆的归属层级
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScope {
    /// 跨项目的用户级(Codex 的 memories/*.md)
    User,
    /// 某个项目的(Claude Code 的 projects/<dir>/memory/)
    Project,
    /// 某条会话的(Codex 的 stage1_outputs 逐线程摘要)
    Thread,
}

impl MemoryScope {
    /// 落库/传输用的小写名
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Thread => "thread",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "project" => Some(Self::Project),
            "thread" => Some(Self::Thread),
            _ => None,
        }
    }

    /// 人读标签(MCP 输出用;UI 另过 t()),后面接 " memory":User memory / Project
    /// memory / Session memory——沿用 Claude Code 文档的说法(用户 2026-09-21 定)
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Thread => "session",
        }
    }
}

/// 记忆来源的形态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemorySourceKind {
    /// 按项目目录的记忆树:`<dir>/<项目目录>/memory/*.md`(Claude auto-memory,ZCode 同形)
    ProjectTree,
    /// 一个目录直属的 `*.<ext>`(Codex 的 memories、`~/.codex/rules/*.rules`)
    Dir { ext: &'static str },
    /// 单个文件(`~/.claude/CLAUDE.md`、`~/.codex/AGENTS.md`、`~/.gemini/GEMINI.md`)
    File,
    /// 用户添加的路径:是目录就读直属 `*.md`,是文件就读它自己——**读的时候才看形状**
    /// (构造不摸磁盘,与别的来源"不看存不存在"同规矩;曾在构造时按 `is_file()` 定成
    /// Dir / File,2026-09-22 /simplify)
    Custom,
    /// Codex memories_1.sqlite 的逐线程摘要
    ThreadDb,
    /// 每个已索引的本地项目根下的一个文件:`<project>/<rel>`
    ProjectFile,
    /// 每个已索引的本地项目根下的一个目录:`<project>/<rel>/*.<ext>`
    ProjectDir { ext: &'static str },
    /// 用户添加的项目模式(`<project>/CODEBUDDY.md`):每个项目根下的这条路径,形状读时才看,
    /// 同 `Custom`(#67)
    ProjectCustom,
}

/// 记忆的一个来源 = Settings → Memory locations 的一行。各家 adapter 按自己的根报默认
/// 来源(不看存不存在),项目模式由 `adapters::project_instruction_sources` 按 agent
/// 给;用户可停用默认来源、添加自定义的目录或文件(store 记偏离,scanner 每轮按
/// 配置裁决后交给 `list_memories`)。不区分"agent 记的"与"用户写的指令"——曾有过
/// origin 字段与 instructions 徽章,文件名本身已说明身份,用户 2026-09-21 定拿掉
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySource {
    pub agent: AgentId,
    pub kind: MemorySourceKind,
    /// 目录 / 文件 / 库的绝对路径;项目模式是相对项目根的路径(`CLAUDE.md`、`.cursor/rules`)
    pub path: std::path::PathBuf,
}

impl MemorySource {
    pub fn is_pattern(&self) -> bool {
        matches!(
            self.kind,
            MemorySourceKind::ProjectFile
                | MemorySourceKind::ProjectDir { .. }
                | MemorySourceKind::ProjectCustom
        )
    }

    /// 层级由形态决定:全局目录 / 文件 / 自定义路径是用户级(对每个项目都成立),记忆树
    /// 与项目模式是项目级,线程库是会话级——曾是独立字段,每个构造点填的都是 kind 蕴含
    /// 的值(2026-09-22 /simplify)
    pub fn scope(&self) -> MemoryScope {
        match self.kind {
            MemorySourceKind::Dir { .. } | MemorySourceKind::File | MemorySourceKind::Custom => {
                MemoryScope::User
            }
            MemorySourceKind::ProjectTree
            | MemorySourceKind::ProjectFile
            | MemorySourceKind::ProjectDir { .. }
            | MemorySourceKind::ProjectCustom => MemoryScope::Project,
            MemorySourceKind::ThreadDb => MemoryScope::Thread,
        }
    }

    /// 稳定标识:停用记录、memories.source 列、按来源冻结与计数都用它。项目模式带
    /// `<project>/` 前缀,具体路径就是路径本身
    pub fn id(&self) -> String {
        let path = self.path.to_string_lossy();
        if self.is_pattern() {
            format!("{PROJECT_PATTERN}/{path}")
        } else {
            path.to_string()
        }
    }

    /// 用户添加的来源(Settings → Memory locations 的 Add location):目录或文件,读时才看;
    /// 写成 `<project>/…` 规范形的是项目模式。只认规范形:库里记的必须就是 `id()`,
    /// Settings 才能按它删改(表单存的就是 `project_pattern` 给的规范形)
    pub fn custom(agent: AgentId, path: std::path::PathBuf) -> Self {
        let raw = path.to_str();
        match raw.and_then(|raw| project_pattern(raw).filter(|canon| canon == raw)) {
            Some(canon) => Self {
                agent,
                kind: MemorySourceKind::ProjectCustom,
                path: std::path::PathBuf::from(&canon[PROJECT_PATTERN.len() + 1..]),
            },
            None => Self {
                agent,
                kind: MemorySourceKind::Custom,
                path,
            },
        }
    }
}

/// 项目模式写法的开头:`<project>/CLAUDE.md` = 每个项目根下的 CLAUDE.md
pub const PROJECT_PATTERN: &str = "<project>";

/// `<project>/…` 写法的规范形:相对项目根的那段逐段都得是普通名字(`..`、盘符、根都不收,
/// 免得读到项目根外面去),一律用 `/` 连(Windows 上手输的 `\`、多余的分隔符都规整掉);
/// 不是这种写法给 None
pub fn project_pattern(text: &str) -> Option<String> {
    let rest = text.strip_prefix(PROJECT_PATTERN)?;
    if !rest.starts_with(std::path::is_separator) {
        return None;
    }
    let parts = std::path::Path::new(rest.trim_start_matches(std::path::is_separator))
        .components()
        .map(|c| match c {
            std::path::Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    (!parts.is_empty()).then(|| format!("{PROJECT_PATTERN}/{}", parts.join("/")))
}

/// 用户记忆(对每个项目都成立)在一次筛选里怎么算——它是唯一带特殊语义的层级
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserMemories {
    /// 照列,项目筛选下也放行:MCP 的口径,问一个项目的记忆连用户记忆一起给
    #[default]
    Alongside,
    /// 不列:GUI 的项目行只算项目记忆(用户 2026-09-22 定)
    Excluded,
    /// 只列用户记忆:GUI 侧栏的 User memory 行
    Only,
}

/// 记忆列表/搜索的筛选面(Memory 页与 wake_list_memories / wake_search 共用)
#[derive(Debug, Clone, Default)]
pub struct MemoryFilter {
    pub agents: Vec<AgentId>,
    /// 项目路径并集;空串不匹配任何东西。用户级记忆对每个项目都成立,`user` 默认
    /// (Alongside)下任何项目筛选都列出它
    pub project_paths: Vec<String>,
    /// 只要没归属(项目解析不出)的那一组——GUI 侧栏的 Unknown project 行;与
    /// `project_paths` 一起时取并集。显式一位,不拿空串当暗号
    pub unattributed: bool,
    /// 用户级记忆进不进这次筛选
    pub user: UserMemories,
    /// 只要这个时刻(epoch ms)之后更新过的;None = 不限。wake_search 的 `since` 也约束
    /// 记忆命中——否则 "No session matches … in the last 24 hours" 后面跟着几个月前的
    /// 笔记(2026-09-22 review)
    pub updated_since: Option<i64>,
    /// 0 = 不限
    pub limit: i64,
}

impl MemoryFilter {
    /// 有没有任何项目维度的筛选
    pub fn scopes_projects(&self) -> bool {
        !self.project_paths.is_empty() || self.unattributed
    }
}

/// 记忆搜索的一条命中(snippet 带 HL_OPEN/HL_CLOSE 高亮哨兵,与会话命中同款)。`doc` 与列表行
/// 一样不带正文(`body` 是空串),要读正文按 key 另取
#[derive(Debug, Clone)]
pub struct MemoryHit {
    pub doc: MemoryDoc,
    pub snippet: String,
}

/// 无标题会话的占位标题(quickMeta 守卫与 adapters 共用,防半/全角漂移)
pub const UNTITLED: &str = "Untitled";

/// 会话 key 的唯一构造点:本地 `{agent}:{native_id}`,远程
/// `{agent}:{host}:{native_id}`。scanner 的墓碑查询、watcher 的幸存者反查、
/// 远程装饰器的 key 改写都走这里——"远程 key 长什么样"只此一处知识。
/// (各家 adapter 的本地两段构造保留各自 `format!`,它们从不涉及 host。)
pub fn session_key(agent: AgentId, host: &str, native_id: &str) -> String {
    if host.is_empty() {
        format!("{}:{native_id}", agent.as_str())
    } else {
        format!("{}:{host}:{native_id}", agent.as_str())
    }
}

/// session_key 的逆:key 属于该 (agent, host) 实例时返回 native_id,否则
/// None。watcher 的幸存者反查用它按实例过滤,零分配。
pub fn strip_key_prefix<'a>(key: &'a str, agent: AgentId, host: &str) -> Option<&'a str> {
    let rest = key.strip_prefix(agent.as_str())?.strip_prefix(':')?;
    if host.is_empty() {
        // 本地两段 key;含 ':' 的余段是别的 host 的三段 key,不归本实例。
        // (native_id 自身带 ':' 的 agent 当前不存在,UUID/时间戳系文件名)
        (!rest.contains(':')).then_some(rest)
    } else {
        rest.strip_prefix(host)?.strip_prefix(':')
    }
}

/// `glow_color` 的亮度下限(OKLab L)
const GLOW_LIGHTNESS: f64 = 0.76;

/// 把 0xRRGGBB 在 OKLCH 里提亮到至少 `GLOW_LIGHTNESS`:色相不动,色度按亮度同比放大,出了
/// sRGB 色域就二分着收色度(见 `AgentId::glow_color`)
fn brighten(rgb: u32) -> u32 {
    let floor = GLOW_LIGHTNESS;
    let (l, a, b) = oklab(rgb);
    if l >= floor {
        return rgb;
    }
    let k = floor / l;
    let at = |t: f64| linear_from_oklab(floor, a * k * t, b * k * t);
    let inside = |t: f64| at(t).iter().all(|c| (-1e-6..=1.0 + 1e-6).contains(c));
    let mut t = 1.0;
    if !inside(t) {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..32 {
            let mid = (lo + hi) / 2.0;
            if inside(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        t = lo;
    }
    at(t).iter().fold(0, |rgb, c| {
        let c = c.clamp(0.0, 1.0);
        let c = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (rgb << 8) | (c * 255.0).round() as u32
    })
}

/// 0xRRGGBB → OKLab
fn oklab(rgb: u32) -> (f64, f64, f64) {
    let [r, g, b] = [16, 8, 0].map(|shift| {
        let c = ((rgb >> shift) & 0xFF) as f64 / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    (
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    )
}

/// OKLab → 线性 sRGB(可能出 0..1,调用方判色域)
fn linear_from_oklab(l: f64, a: f64, b: f64) -> [f64; 3] {
    let lp = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let mp = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let sp = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * lp - 3.307_711_591_3 * mp + 0.230_969_929_2 * sp,
        -1.268_438_004_6 * lp + 2.609_757_401_1 * mp - 0.341_319_396_5 * sp,
        -0.004_196_086_3 * lp - 0.703_418_614_7 * mp + 1.707_614_701_0 * sp,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_colors_light_up_on_dark() {
        let near = |got: u32, want: u32| {
            let (a, b) = (oklab(got), oklab(want));
            let d = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)).sqrt();
            assert!(d < 0.02, "#{got:06X} vs #{want:06X}: {d:.3}");
        };
        // 2026-12-21 用户选的示意稿亮色
        near(AgentId::ClaudeCode.glow_color(), 0xFF9163);
        near(AgentId::Cursor.glow_color(), 0x3CC4D6);
        // 本来就够亮的不动
        assert_eq!(AgentId::Hermes.glow_color(), AgentId::Hermes.series_color());
        for agent in AgentId::ALL {
            let (l, a, b) = oklab(agent.glow_color());
            let (_, a0, b0) = oklab(agent.series_color());
            assert!(l > 0.755, "{agent:?} 不够亮:{l:.3}");
            // 色相不动(灰的那几家色相没有意义)
            if a0.hypot(b0) > 0.04 {
                let turn = (b.atan2(a) - b0.atan2(a0)).abs().to_degrees();
                assert!(
                    turn.min(360.0 - turn) < 2.0,
                    "{agent:?} 色相偏了 {turn:.1}°"
                );
            }
        }
    }

    #[test]
    fn session_key_roundtrip() {
        let local = session_key(AgentId::ClaudeCode, "", "u1");
        assert_eq!(local, "claude-code:u1");
        assert_eq!(
            strip_key_prefix(&local, AgentId::ClaudeCode, ""),
            Some("u1")
        );

        let remote = session_key(AgentId::ClaudeCode, "devbox", "u1");
        assert_eq!(remote, "claude-code:devbox:u1");
        assert_eq!(
            strip_key_prefix(&remote, AgentId::ClaudeCode, "devbox"),
            Some("u1")
        );
    }

    #[test]
    fn strip_key_prefix_rejects_wrong_instance() {
        // 本地实例不认远程 key(余段带 host 冒号)
        assert_eq!(
            strip_key_prefix("claude-code:devbox:u1", AgentId::ClaudeCode, ""),
            None
        );
        // 远程实例不认本地 key,也不认别家 host——含 host 是另一 host 前缀的
        assert_eq!(
            strip_key_prefix("claude-code:u1", AgentId::ClaudeCode, "devbox"),
            None
        );
        assert_eq!(
            strip_key_prefix("claude-code:devbox2:u1", AgentId::ClaudeCode, "devbox"),
            None
        );
        // agent 段不匹配
        assert_eq!(strip_key_prefix("codex:u1", AgentId::ClaudeCode, ""), None);
    }
}
