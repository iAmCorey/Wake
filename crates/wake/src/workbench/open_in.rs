//! Open In(恢复钮)默认目标的解析与记忆(用户 2026-12-18):优先用这条会话原本的打开方式。
//!
//! 会话按来源分两类:**桌面端开的**(来源以 "Desktop" 结尾——Claude Code 记 "Desktop"、
//! Codex 记 "Codex Desktop"——且这家的桌面 app 在这条会话的目标列表里)默认就是那个桌面 app;
//! **其余**(CLI、IDE、exec、SDK、没记来源,或桌面 app 没装 / 被过滤掉,如带 CODEX_HOME 的
//! Codex 会话)默认是终端一类:记住的 → 最近的 → 列表首项,但跳过各家桌面 app。用户在下拉里
//! 显式选的按 (agent, 类) 分别记,两类互不影响。解析不碰界面,泛型于目标类型以便单测。

use std::collections::BTreeMap;

/// 会话按来源分的两类
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum OpenInClass {
    Desktop,
    Cli,
}

/// 会话来源是不是桌面端:Claude Code 记 "Desktop",Codex 记 "Codex Desktop"
pub(super) fn source_is_desktop(source: Option<&str>) -> bool {
    source.is_some_and(|s| s.trim().to_ascii_lowercase().ends_with("desktop"))
}

/// 这条会话归哪一类:来源是桌面端、且目标列表里有桌面 app(`terminals_for` 只列这家自己的、
/// 装了的、没被会话环境过滤掉的)才算桌面端
pub(super) fn session_class<T: Copy>(
    source: Option<&str>,
    targets: &[T],
    is_desktop: impl Fn(T) -> bool,
) -> OpenInClass {
    if source_is_desktop(source) && targets.iter().any(|t| is_desktop(*t)) {
        OpenInClass::Desktop
    } else {
        OpenInClass::Cli
    }
}

/// 左段默认目标。`remembered` 是这家 agent 在这一类里显式选过的(或左段补记的),
/// `last` 是最近一次显式选择(不分 agent)。记住的不在这条会话的列表里时跳过
pub(super) fn resolve<T: Copy + PartialEq>(
    class: OpenInClass,
    targets: &[T],
    is_desktop: impl Fn(T) -> bool,
    remembered: Option<T>,
    last: Option<T>,
) -> Option<T> {
    let listed = |t: &T| targets.contains(t);
    if let Some(t) = remembered.filter(listed) {
        return Some(t);
    }
    match class {
        OpenInClass::Desktop => targets.iter().copied().find(|t| is_desktop(*t)),
        OpenInClass::Cli => last
            .filter(|t| listed(t) && !is_desktop(*t))
            .or_else(|| targets.iter().copied().find(|t| !is_desktop(*t)))
            // 只有桌面 app 一个目标的家(Alma)
            .or_else(|| targets.first().copied()),
    }
}

/// Open In 记忆的落盘形态(prefs 表 `open_in`):
/// `{"desktop":{"claude-code":"ghostty"},"cli":{"codex":"warp"},"last":"warp","agents":{…}}`。
/// `agents` 是 2026-12-18 之前的单表(不分类):新表都不在时按值是不是桌面 app 迁进两类;
/// 写的时候把 `cli` 也写进 `agents`,降级回老版本时终端偏好还在
#[derive(serde::Serialize, serde::Deserialize, Default, Debug, PartialEq)]
pub(super) struct OpenInPrefs {
    #[serde(default)]
    pub(super) agents: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) desktop: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cli: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub(super) last: Option<String>,
}

impl OpenInPrefs {
    /// 读出 (agent id, 类, 目标 id) 三元组;老格式按 `is_desktop_id` 迁
    pub(super) fn entries(
        &self,
        is_desktop_id: impl Fn(&str) -> bool,
    ) -> Vec<(String, OpenInClass, String)> {
        if self.desktop.is_none() && self.cli.is_none() {
            return self
                .agents
                .iter()
                .map(|(agent, target)| {
                    let class = if is_desktop_id(target) {
                        OpenInClass::Desktop
                    } else {
                        OpenInClass::Cli
                    };
                    (agent.clone(), class, target.clone())
                })
                .collect();
        }
        let mut out = Vec::new();
        for (class, map) in [
            (OpenInClass::Desktop, &self.desktop),
            (OpenInClass::Cli, &self.cli),
        ] {
            for (agent, target) in map.iter().flatten() {
                out.push((agent.clone(), class, target.clone()));
            }
        }
        out
    }

    /// 从 (agent id, 类, 目标 id) 写回
    pub(super) fn from_entries(
        entries: impl IntoIterator<Item = (String, OpenInClass, String)>,
        last: Option<String>,
    ) -> Self {
        let mut desktop = BTreeMap::new();
        let mut cli = BTreeMap::new();
        for (agent, class, target) in entries {
            match class {
                OpenInClass::Desktop => desktop.insert(agent, target),
                OpenInClass::Cli => cli.insert(agent, target),
            };
        }
        Self {
            agents: cli.clone(),
            desktop: Some(desktop),
            cli: Some(cli),
            last,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve, session_class, source_is_desktop, OpenInClass, OpenInPrefs};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum T {
        Terminal,
        Ghostty,
        Warp,
        ClaudeDesktop,
    }
    fn desk(t: T) -> bool {
        t == T::ClaudeDesktop
    }

    #[test]
    fn desktop_source_labels() {
        assert!(source_is_desktop(Some("Desktop")));
        assert!(source_is_desktop(Some("Codex Desktop")));
        assert!(!source_is_desktop(Some("CLI")));
        assert!(!source_is_desktop(Some("IDE extension")));
        assert!(!source_is_desktop(Some("exec")));
        assert!(!source_is_desktop(None));
    }

    #[test]
    fn desktop_session_with_app_installed_defaults_to_it() {
        let targets = [T::Terminal, T::ClaudeDesktop, T::Ghostty];
        let class = session_class(Some("Desktop"), &targets, desk);
        assert_eq!(class, OpenInClass::Desktop);
        // 最近一次全局选择是 Ghostty,桌面端会话不跟它
        assert_eq!(
            resolve(class, &targets, desk, None, Some(T::Ghostty)),
            Some(T::ClaudeDesktop)
        );
    }

    #[test]
    fn desktop_session_without_app_falls_back_to_terminals() {
        // 桌面 app 没装,或被会话环境过滤掉(带 CODEX_HOME 的 Codex 会话不列 Codex Desktop):
        // 列表里没有桌面 app,按命令行会话处理
        let targets = [T::Terminal, T::Ghostty];
        let class = session_class(Some("Codex Desktop"), &targets, desk);
        assert_eq!(class, OpenInClass::Cli);
        assert_eq!(
            resolve(class, &targets, desk, None, Some(T::Ghostty)),
            Some(T::Ghostty)
        );
        assert_eq!(
            resolve(class, &targets, desk, None, None),
            Some(T::Terminal)
        );
    }

    #[test]
    fn cli_session_never_defaults_into_desktop_app() {
        let targets = [T::ClaudeDesktop, T::Terminal, T::Ghostty];
        let class = session_class(Some("CLI"), &targets, desk);
        assert_eq!(class, OpenInClass::Cli);
        // 最近一次选的是桌面 app:命令行会话跳过它,取首个终端
        assert_eq!(
            resolve(class, &targets, desk, None, Some(T::ClaudeDesktop)),
            Some(T::Terminal)
        );
        // 没记来源同样按命令行
        assert_eq!(session_class(None, &targets, desk), OpenInClass::Cli);
    }

    #[test]
    fn explicit_choice_per_class_wins() {
        let targets = [T::Terminal, T::ClaudeDesktop, T::Ghostty, T::Warp];
        // 桌面端会话显式选过 Ghostty
        assert_eq!(
            resolve(OpenInClass::Desktop, &targets, desk, Some(T::Ghostty), None),
            Some(T::Ghostty)
        );
        // 命令行会话显式选过 Warp
        assert_eq!(
            resolve(
                OpenInClass::Cli,
                &targets,
                desk,
                Some(T::Warp),
                Some(T::Ghostty)
            ),
            Some(T::Warp)
        );
        // 记住的不在这条会话的列表里(被过滤掉)就跳过
        assert_eq!(
            resolve(OpenInClass::Cli, &[T::Terminal], desk, Some(T::Warp), None),
            Some(T::Terminal)
        );
    }

    #[test]
    fn only_desktop_target_is_still_used() {
        // Alma 只有桌面 app 一个目标
        let targets = [T::ClaudeDesktop];
        let class = session_class(None, &targets, desk);
        assert_eq!(
            resolve(class, &targets, desk, None, None),
            Some(T::ClaudeDesktop)
        );
    }

    #[test]
    fn legacy_prefs_migrate_by_target_kind() {
        let old: OpenInPrefs = serde_json::from_str(
            r#"{"agents":{"claude-code":"claude-desktop","codex":"ghostty"},"last":"ghostty"}"#,
        )
        .unwrap();
        let is_desk = |id: &str| id == "claude-desktop";
        let mut entries = old.entries(is_desk);
        entries.sort();
        assert_eq!(
            entries,
            vec![
                (
                    "claude-code".to_string(),
                    OpenInClass::Desktop,
                    "claude-desktop".to_string()
                ),
                ("codex".to_string(), OpenInClass::Cli, "ghostty".to_string()),
            ]
        );
        // 写回新格式;再读不走迁移,两类原样
        let new = OpenInPrefs::from_entries(entries.clone(), old.last.clone());
        let raw = serde_json::to_string(&new).unwrap();
        let back: OpenInPrefs = serde_json::from_str(&raw).unwrap();
        let mut again = back.entries(|_| false);
        again.sort();
        assert_eq!(again, entries);
        // 降级兼容:老字段里只留终端一类
        assert_eq!(
            back.agents.get("codex").map(String::as_str),
            Some("ghostty")
        );
        assert!(!back.agents.contains_key("claude-code"));
    }
}
