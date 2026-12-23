//! agent 品牌图标:彩色 PNG,640×640 带 alpha(lobe-icons 素材,与 kooky 同源;新加一家的归一
//! 规则见 scripts/normalize-brands.py)。文件名即 `AgentId::as_str()`,路径由
//! `AgentId::brand_icon()` 给。放在 wake-core 是因为年度总结的图(`wrapped`,app 与
//! `wake-cli wrapped` 共用)也要画它们;界面经 wake crate 的 `Assets` 取同一份字节
//! (经 `img()` 渲染、不走 Icon——品牌色必须原样保留,不能被 text_color 着色)

macro_rules! brands {
    ($($name:literal),* $(,)?) => {
        /// `brands/<名字>.png` 的字节;不是品牌图的路径给 None
        pub fn png(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("brands/", $name, ".png") =>
                    Some(include_bytes!(concat!("../assets/brands/", $name, ".png"))),)*
                _ => None,
            }
        }
    };
}

brands!(
    "claude-code",
    "codex",
    "qoder",
    "qoder-light",
    "copilot",
    "copilot-light",
    "cursor",
    "cursor-light",
    "opencode",
    "opencode-light",
    "kiro",
    "gemini",
    "pi",
    "pi-light",
    "omp",
    "grok",
    "grok-light",
    "kimi",
    "kimi-light",
    "antigravity",
    "deepseek",
    "hermes",
    "hermes-light",
    "openclaw",
    "codebuddy",
    "workbuddy",
    "zcode",
    "craft-agents",
    "devin",
    "devin-light",
    "kilo",
    "kilo-light",
    "grok-bot",
    "mimo-code",
    "mimo-code-light",
    "doubao-work",
    "qwenwork",
    "alma",
    "droid",
    "droid-light",
    "finch",
);

#[cfg(test)]
mod tests {
    use crate::models::AgentId;

    /// 每家的两种模式都有图:漏登记一个名字,侧栏与年度图上就是一块空白
    #[test]
    fn every_agent_has_its_icons() {
        for agent in AgentId::ALL {
            for dark in [false, true] {
                let path = agent.brand_icon(dark);
                assert!(super::png(path).is_some(), "{path} 没登记");
            }
        }
    }
}
