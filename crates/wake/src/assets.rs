use anyhow::Result;
use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

/// 内嵌 lucide 图标(ISC License)。GPUI 无 SF Symbols,以 lucide 作为图标系统。
pub struct Assets;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        fn lookup(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("icons/", $name, ".svg") =>
                    Some(include_bytes!(concat!("../assets/icons/", $name, ".svg"))),)*
                _ => None,
            }
        }
        #[allow(dead_code)]
        pub const ICON_NAMES: &[&str] = &[$($name),*];
    };
}

fn lookup_product(path: &str) -> Option<&'static [u8]> {
    match path {
        "brands/wake.svg" => Some(include_bytes!("../assets/icon.svg")),
        _ => None,
    }
}

icons!(
    // gpui-component TitleBar 的 Linux 窗口控制按钮(IconName::Window* 按这
    // 四个路径取图;缺了按钮就渲染成隐形热区——2026-08-24 Codex review)
    "window-minimize",
    "window-maximize",
    "window-restore",
    "window-close",
    // 底部工具条的页切换:Sessions 用双气泡(单气泡 message-square 留给消息级用途)
    "messages-square",
    // 横带的窄栏折叠钮;阅读头的信息区开关(带圆点的列表);右边栏 Details
    // 的模型、时间、归档几行(2026-12-17 改版)
    "panel-left",
    "list",
    "cpu",
    "clock",
    "archive",
    // 对话里过程行与工具清单的图标(读文件、改文件、网页、派子会话、思考、隐藏内容、其余;
    // 2026-12-17,映射表在 workbench/tools.rs 的 kind_icon)
    "file",
    "pencil",
    "globe",
    "git-fork",
    "lightbulb",
    "eye-off",
    "wrench",
    // Memory 页(侧栏模式标题与底部工具条入口)
    "brain",
    // Skills 页(底部工具条入口与 All Skills 行);列表上方"读不出来"的提示行
    "puzzle",
    "triangle-alert",
    "star",
    "pin",
    "download",
    "folder",
    "calendar",
    "trash-2",
    "search",
    "arrow-up-down",
    "brush-cleaning",
    "sliders-horizontal",
    "palette",
    "check",
    // 会话筛选栏的筛选钮;筛选面板选中行的对勾(check 加粗一档,13px 下线宽约 1.35)
    "list-filter",
    "check-bold",
    "copy",
    "pin-filled",
    "star-filled",
    "terminal",
    "message-square",
    "layers",
    "close",
    "git-branch",
    "corner-left-up",
    "corner-down-right",
    "refresh-cw",
    "inbox",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "loader-circle",
    "loader",
    "circle-x",
    // gpui-component 的成功通知(NotificationType::Success 画 IconName::CircleCheck;
    // 缺了提示左边就是一块空白——2026-12-22 补)
    "circle-check",
    "file-text",
    "user",
    "more-horizontal",
    "hard-drive",
    "server",
    "database",
    "settings",
    "plus",
    "info",
    "chart-column",
    "plug",
);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(lookup(path)
            // agent 品牌图在 wake-core(年度总结的图也画它们),见 `wake_core::brands`
            .or_else(|| wake_core::brands::png(path))
            .or_else(|| lookup_product(path))
            .map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
