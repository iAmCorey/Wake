//! macOS 平台原语:AppleScript/`open` 驱动的终端与 Finder、Finder 废纸篓、
//! 深链目标(Kooky、Claude Desktop、Codex Desktop、Alma)。接口与 linux.rs 同形,
//! 策略(dir/file 分发、路径过滤、线程化)在 mod.rs,这里只做动作本身。

use super::{
    cli_not_found_error, percent_encode, pipe_to, resolve_cli, resume_args, session_bin, sh_quote,
    spawn_and_reap, ResumeOutcome,
};
use crate::adapters::{claude_desktop, EnvVar};
use crate::models::{AgentId, SessionMeta};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// AppleScript 双引号字符串转义
fn applescript_quote(s: &str) -> String {
    s.replace('\\', r"\\").replace('"', r#"\""#)
}

fn osascript(lines: &[String]) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new("osascript");
    for l in lines {
        cmd.args(["-e", l]);
    }
    cmd.output()
}

/// Open In 下拉的目标。shell 类只列本机实际安装且可程序化注入命令的
/// (Tabby 等无稳定命令接口的不做);深链类(Kooky/两家 desktop)不跑
/// shell,由 deep_link_resume 整锅接管。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalApp {
    Terminal,
    ITerm,
    Warp,
    Ghostty,
    /// Rex(bundle id com.superlogical.rex):终端复用器。新开一个标签页,把命令输进里面的 shell
    /// (见 launch_rex)
    Rex,
    /// 用户自己的 agent 宿主 app:roster 内走 kooky://resume 深链,
    /// 名单外经 kooky-cli 哑管道传命令文本(见 launch_kooky)。
    Kooky,
    /// Claude Desktop 内嵌的 Claude Code:claude://resume?session=<uuid>
    /// 把磁盘上的 CLI transcript 导入 desktop 会话并聚焦(实测 2026-09-01,
    /// 处理端是 app.asar 的 claudeURLHandler,id 校验为裸 UUID)。
    ClaudeDesktop,
    /// Codex 桌面版(bundle id com.openai.codex,app 名是 ChatGPT.app 或 Codex.app):
    /// codex://threads/<uuid> 打开本地会话(路由 kind "localConversation",
    /// desktop 的 threads 表与 CLI 共库、行内 rollout_path 即 CLI 文件)。
    CodexDesktop,
    /// Alma(bundle id com.yetone.alma):`alma://thread/<id>` 在 app 里打开那个线程(包内
    /// server.mjs 给 agent 的说明里写着这条深链)。Alma 没有续会话的命令,这是它唯一的目标
    AlmaDesktop,
}

impl TerminalApp {
    /// 某一家 agent 自己的桌面 app(Claude Desktop、Codex Desktop、Alma),不是终端。Open In
    /// 按会话来源选默认目标时用:桌面端开的会话默认回桌面 app,命令行开的默认不进桌面 app
    pub fn is_agent_app(&self) -> bool {
        app_agent(*self).is_some()
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            TerminalApp::Terminal => "Terminal",
            TerminalApp::ITerm => "iTerm",
            TerminalApp::Warp => "Warp",
            TerminalApp::Ghostty => "Ghostty",
            TerminalApp::Rex => "Rex",
            TerminalApp::Kooky => "Kooky",
            TerminalApp::ClaudeDesktop => "Claude Desktop",
            TerminalApp::CodexDesktop => "Codex Desktop",
            TerminalApp::AlmaDesktop => "Alma",
        }
    }

    /// 稳定短 id(图标缓存文件名、last-used 记忆用)
    pub fn id(&self) -> &'static str {
        match self {
            TerminalApp::Terminal => "terminal",
            TerminalApp::ITerm => "iterm",
            TerminalApp::Warp => "warp",
            TerminalApp::Ghostty => "ghostty",
            TerminalApp::Rex => "rex",
            TerminalApp::Kooky => "kooky",
            TerminalApp::ClaudeDesktop => "claude-desktop",
            TerminalApp::CodexDesktop => "codex-desktop",
            TerminalApp::AlmaDesktop => "alma",
        }
    }

    /// 内嵌品牌图标覆盖:Codex desktop 的 .app 图标是 ChatGPT 的(留白也
    /// 比别家多,渲染出来偏小),Open In 里应与 Codex agent 图标一致,
    /// 直接用内嵌 brands 资源,不走 ensure_app_icons 的提取缓存
    pub fn brand_icon(&self) -> Option<&'static str> {
        match self {
            TerminalApp::CodexDesktop => Some("brands/codex.png"),
            TerminalApp::AlmaDesktop => Some("brands/alma.png"),
            _ => None,
        }
    }

    /// 已安装的 .app 绝对路径(首个命中;/Applications 之外再试
    /// ~/Applications 下同名 bundle)
    pub fn resolved_app_path(&self) -> Option<std::path::PathBuf> {
        let candidates: &[&str] = match self {
            TerminalApp::Terminal => &["/System/Applications/Utilities/Terminal.app"],
            TerminalApp::ITerm => &["/Applications/iTerm.app"],
            TerminalApp::Warp => &["/Applications/Warp.app"],
            TerminalApp::Ghostty => &["/Applications/Ghostty.app"],
            TerminalApp::Rex => &["/Applications/Rex.app"],
            TerminalApp::Kooky => &["/Applications/Kooky.app"],
            TerminalApp::ClaudeDesktop => &["/Applications/Claude.app"],
            // Codex desktop 的 app 名不固定:有的机器上与旧版 ChatGPT 同名(旧版改叫
            // ChatGPT Classic),有的仍叫 Codex.app(PR #55),两个都试、靠 bundle id 区分
            TerminalApp::CodexDesktop => &["/Applications/ChatGPT.app", "/Applications/Codex.app"],
            TerminalApp::AlmaDesktop => &["/Applications/Alma.app"],
        };
        let home = dirs::home_dir().unwrap_or_default().join("Applications");
        for c in candidates {
            let sys = std::path::PathBuf::from(c);
            let alt = std::path::Path::new(c).file_name().map(|n| home.join(n));
            for p in std::iter::once(sys).chain(alt) {
                if p.is_dir() && self.bundle_marker_ok(&p) {
                    return Some(p);
                }
            }
        }
        None
    }

    /// display 名不足以认 app 的变体按 bundle id 验明正身(Info.plist 里
    /// bundle id 是明文 ASCII,XML/二进制两种 plist 都直接搜得到):
    /// ChatGPT.app 只有 Codex 版(com.openai.codex)才注册 codex:// scheme,
    /// 旧版 ChatGPT 同名不同物;Claude.app 同理防重名壳。一次性探测
    /// (installed_terminals 进程内缓存),读几 KB plist 无感。
    fn bundle_marker_ok(&self, app: &Path) -> bool {
        let marker: &[u8] = match self {
            TerminalApp::ClaudeDesktop => b"com.anthropic.claudefordesktop",
            TerminalApp::CodexDesktop => b"com.openai.codex",
            TerminalApp::AlmaDesktop => b"com.yetone.alma",
            // 名字太常见,同名的别家 app 不认
            TerminalApp::Rex => REX_BUNDLE_ID.as_bytes(),
            _ => return true,
        };
        std::fs::read(app.join("Contents/Info.plist"))
            .map(|data| data.windows(marker.len()).any(|w| w == marker))
            .unwrap_or(false)
    }

    fn is_installed(&self) -> bool {
        self.resolved_app_path().is_some()
    }
}

/// 深链类目标整锅接管 resume(不经 agent CLI)。新增非 shell 目标在此
/// 声明,mod.rs 的 resume_session_in 无需加旁路。
pub(super) fn deep_link_resume(
    meta: &SessionMeta,
    term: TerminalApp,
    env: &[EnvVar],
) -> Option<ResumeOutcome> {
    match term {
        TerminalApp::Kooky => Some(launch_kooky(meta, env)),
        TerminalApp::ClaudeDesktop => Some(launch_claude_desktop(meta)),
        TerminalApp::CodexDesktop => Some(launch_desktop_id(&meta.id, "codex://threads/", term)),
        TerminalApp::AlmaDesktop => {
            Some(open_deep_link(format!("alma://thread/{}", meta.id), term))
        }
        _ => None,
    }
}

/// 桌面 app 的深链打开的是哪家 agent 的会话(不经它的命令行);终端与 Kooky 给 None。哪个 app 认
/// 哪家只写在这里:`terminals_for` 的筛选、没有续会话命令的家能列哪些目标都从它来
fn app_agent(term: TerminalApp) -> Option<AgentId> {
    match term {
        TerminalApp::ClaudeDesktop => Some(AgentId::ClaudeCode),
        TerminalApp::CodexDesktop => Some(AgentId::Codex),
        TerminalApp::AlmaDesktop => Some(AgentId::Alma),
        _ => None,
    }
}

/// 不靠 agent 的命令就能打开会话的目标(各家桌面 app 的深链)。没有续会话命令的家(Alma)只列这些
pub(super) fn opens_without_cli(term: TerminalApp) -> bool {
    app_agent(term).is_some()
}

/// 本机装着能直接打开这家会话的桌面 app:只看进程内缓存的已装列表,不 stat——详情页每帧都问
pub(super) fn has_app_for(agent: AgentId) -> bool {
    installed_terminals()
        .iter()
        .any(|term| app_agent(*term) == Some(agent))
}

/// Shell 类目标的命令注入分发(深链目标已被 deep_link_resume 拦下,
/// 深链臂只是护栏)
pub(super) fn launch_shell(term: TerminalApp, command: &str) -> anyhow::Result<()> {
    match term {
        TerminalApp::Terminal => launch_terminal_app(command),
        TerminalApp::ITerm => launch_iterm(command),
        TerminalApp::Warp => launch_warp(command),
        TerminalApp::Ghostty => launch_ghostty(command),
        TerminalApp::Rex => launch_rex(command),
        TerminalApp::Kooky
        | TerminalApp::ClaudeDesktop
        | TerminalApp::CodexDesktop
        | TerminalApp::AlmaDesktop => {
            anyhow::bail!("{} is a deep-link target", term.display_name())
        }
    }
}

/// 确保已装终端的应用图标提取到 `cache_dir/<id>.png`(64px),返回 id → 路径。
/// JXA 走 NSWorkspace.iconForFile,icns/Assets.car 格式都拿得到;已存在直接
/// 复用。阻塞数百 ms,调用方放后台线程。
pub fn ensure_app_icons(cache_dir: &Path) -> HashMap<String, std::path::PathBuf> {
    let _ = std::fs::create_dir_all(cache_dir);
    let mut out = HashMap::new();
    let mut jobs: Vec<(TerminalApp, std::path::PathBuf)> = Vec::new();
    for t in installed_terminals() {
        let png = cache_dir.join(format!("{}.png", t.id()));
        if png.is_file() {
            out.insert(t.id().to_string(), png);
        } else {
            jobs.push((*t, png));
        }
    }
    if jobs.is_empty() {
        return out;
    }
    let mut script =
        String::from("ObjC.import('AppKit');\nconst ws = $.NSWorkspace.sharedWorkspace;\n");
    for (t, png) in &jobs {
        let Some(app) = t.resolved_app_path() else {
            continue;
        };
        script.push_str(&format!(
            "{{ const i = ws.iconForFile('{app}'); const rep = $.NSBitmapImageRep.imageRepWithData(i.TIFFRepresentation); \
             const png = rep.representationUsingTypeProperties(4, $.NSDictionary.dictionary); \
             png.writeToFileAtomically('{out}', true); }}\n",
            app = app.display(),
            out = png.display(),
        ));
    }
    let ok = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if ok {
        for (t, png) in &jobs {
            if png.is_file() {
                // NSWorkspace 给的是 1024px,缩到 64 省内存;缩失败原图也能用
                let _ = Command::new("sips").args(["-Z", "64"]).arg(png).output();
                out.insert(t.id().to_string(), png.clone());
            }
        }
    }
    out
}

/// kooky-cli 的稳定副本(kooky ≥0.51 每次启动刷新;bundle 内那份会被
/// Gatekeeper 拦,kooky README 指定外部工具用这份)。存在与否同时是
/// "这台机器的 kooky 会不会说 CLI"的探测——旧版没有它。
/// 路径构造缓存(terminals_for 挂在详情页 render 上,每帧问一次),但
/// **存在性每次现查**:副本随 kooky 启动刷新,把 None 缓存死会让用户装/升级
/// kooky 后仍不列 Kooky,直到重启 Wake。一次 stat 比这个代价便宜
fn kooky_cli_path() -> Option<&'static Path> {
    use std::sync::OnceLock;
    static PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    let p = PATH
        .get_or_init(|| {
            Some(dirs::home_dir()?.join("Library/Application Support/kooky/bin/kooky-cli"))
        })
        .as_deref()?;
    p.is_file().then_some(p)
}

/// kooky 深链能点名的 agent —— 即 kooky 的 `AgentSessionScanner.supportedAgentIds`
/// (AgentSessionHistory.swift 的 stores 表),`resumeSession` 拿它做 guard。
/// **名单外的 agent 会被拒**(unknown agent),而 `open kooky://…` 只要 scheme
/// 注册就退 0,Wake 这边看不出失败——所以名单外必须改走 kooky-cli 的哑管道。
/// 注意 Antigravity 不在里面:kooky 的 stores 表注释写明其 CLI 数据布局未经
/// 核实、"Absent by design"。新增 agent 时按 kooky 那张表核对,别默认落进深链
/// (2026-10 Kilo Code、MiMo Code 加入时核对过:kooky 都不认,走 kooky-cli;豆包工作没有命令行,
/// 不给 Open In,也就用不到这里。2026-12 Droid 加入时核对过:kooky 的 stores 表有它,id 也是
/// `droid`,走深链;表里另有 Reasonix,Wake 没有这一家)
const KOOKY_ROSTER: &[AgentId] = &[
    AgentId::ClaudeCode,
    AgentId::Codex,
    AgentId::Copilot,
    AgentId::Cursor,
    AgentId::Opencode,
    AgentId::Kiro,
    AgentId::Gemini,
    AgentId::Pi,
    AgentId::Omp,
    AgentId::Grok,
    AgentId::Kimi,
    AgentId::Droid,
];

/// 这条会话走不走 kooky://resume 深链:agent 在 kooky 的名单里、又不用设环境变量(深链带
/// 不进去)。列不列 Kooky(kooky_speaks)与怎么开(launch_kooky)共用这一个判据
fn kooky_deep_link(agent: AgentId, env: &[EnvVar]) -> bool {
    env.is_empty() && KOOKY_ROSTER.contains(&agent)
}

/// Kooky 能否打开这条会话:走深链的不依赖 CLI 副本(旧版 kooky 也认);其余靠 kooky-cli
/// 传命令文本,没有 CLI 副本就不列 Kooky
fn kooky_speaks(agent: AgentId, env: &[EnvVar]) -> bool {
    kooky_deep_link(agent, env) || kooky_cli_path().is_some()
}

/// 某会话可用的恢复目标(Kooky 按 agent 过滤见 kooky_speaks;两家 desktop
/// 只认自家 agent 的会话——深链 id 命名空间互不相通——也只认自己的数据目录,
/// 要设环境变量的会话不列)
pub fn terminals_for(agent: AgentId, env: &[EnvVar]) -> Vec<TerminalApp> {
    installed_terminals()
        .iter()
        .copied()
        .filter(|t| match t {
            TerminalApp::Kooky => kooky_speaks(agent, env),
            term => app_agent(*term).is_none_or(|owner| owner == agent && env.is_empty()),
        })
        .collect()
}

/// 已安装终端(启动后不变,进程内缓存)。首位是 terminals_for 的回退值
/// (偏好被会话过滤时左段按钮显示它),恒为 Terminal——desktop 目标排在
/// Kooky 侧属"宿主 app"一档,不抢默认。
pub fn installed_terminals() -> &'static [TerminalApp] {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<TerminalApp>> = OnceLock::new();
    CACHE.get_or_init(|| {
        [
            TerminalApp::Terminal,
            TerminalApp::Kooky,
            TerminalApp::ClaudeDesktop,
            TerminalApp::CodexDesktop,
            TerminalApp::AlmaDesktop,
            TerminalApp::ITerm,
            TerminalApp::Warp,
            TerminalApp::Ghostty,
            TerminalApp::Rex,
        ]
        .into_iter()
        .filter(|t| t.is_installed())
        .collect()
    })
}

fn launch_terminal_app(command: &str) -> anyhow::Result<()> {
    let esc = applescript_quote(command);
    let out = osascript(&[
        "tell application \"Terminal\" to activate".to_string(),
        format!("tell application \"Terminal\" to do script \"{esc}\""),
    ])?;
    if !out.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}

fn launch_iterm(command: &str) -> anyhow::Result<()> {
    let esc = applescript_quote(command);
    // iTerm 词典里的词(current window / current session)要写在 `tell application "iTerm"`
    // 块里:写在 `of application "iTerm"` 前面时编译器还没载入 iTerm 的词典,原先那一行
    // `tell current session of current window of application "iTerm" to …` 因此在
    // `session` 处报 -2741,整段一句都不执行。命令发给 create window 返回的那个窗口
    let out = osascript(&[
        "tell application \"iTerm\"".to_string(),
        "activate".to_string(),
        "set wakeWindow to (create window with default profile)".to_string(),
        "tell current session of wakeWindow".to_string(),
        format!("write text \"{esc}\""),
        "end tell".to_string(),
        "end tell".to_string(),
    ])?;
    if !out.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}

/// Ghostty:open --args 直传 argv,无二次 shell 解析;命令跑完 exec 交互
/// shell 保持窗口
fn launch_ghostty(command: &str) -> anyhow::Result<()> {
    let status = Command::new("open")
        .args([
            "-na",
            "Ghostty",
            "--args",
            "-e",
            "/bin/zsh",
            "-lic",
            &format!("{command}; exec /bin/zsh -il"),
        ])
        .status()?;
    if !status.success() {
        anyhow::bail!("open -na Ghostty failed");
    }
    Ok(())
}

/// Rex 的 bundle id:认 app、把 app 叫到前台都按它(名字太常见)
const REX_BUNDLE_ID: &str = "com.superlogical.rex";

/// Rex 的命令行 `rex`:Rex 启动时装进 Application Support 的那份(在 Rex 里开的 shell 的 PATH
/// 指着它,与在跑的 server 同版本),没有就用 app 包里自带的那份。存在性每次现查(同 kooky_cli_path)
fn rex_cli_path() -> Option<PathBuf> {
    let installed = dirs::home_dir()?
        .join("Library/Application Support/com.superlogical.rex/RexServer/Versions/Current")
        .join("Rex Server.app/Contents/MacOS/rex");
    if installed.is_file() {
        return Some(installed);
    }
    let bundled = TerminalApp::Rex
        .resolved_app_path()?
        .join("Contents/Helpers/Rex Server.rex/Contents/MacOS/rex");
    bundled.is_file().then_some(bundled)
}

/// 调 `rex` 命令行:成功给 stdout,失败把 stderr 带进错误。Rex 的说法:会话(session)是侧边栏里的
/// 一组标签页,命令行把标签页叫 window,标签页里的终端叫 block
struct RexCli(PathBuf);

/// 会话组里的一个标签页
struct RexTab {
    window: String,
    block: String,
}

impl RexCli {
    fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new(&self.0).args(args).output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            anyhow::bail!("rex {} failed: {}", args.first().unwrap_or(&""), err.trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn json(&self, args: &[&str]) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::from_str(&self.run(args)?)?)
    }

    /// 全部会话组的 id;读不出给空
    fn sessions(&self) -> Vec<String> {
        let Ok(v) = self.json(&["ls", "--json"]) else {
            return Vec::new();
        };
        v["sessions"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|s| s["session_id"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn tabs(&self, sid: &str) -> anyhow::Result<Vec<RexTab>> {
        let v = self.json(&["session", "inspect", sid, "--json"])?;
        Ok(v["windows"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|w| {
                        Some(RexTab {
                            window: w["window_id"].as_str()?.to_string(),
                            block: w["focused_block_id"].as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Rex 启动时自己建的那种会话组:这次调用开始之后才建、只有一个标签页、里面是空闲的 shell
    fn is_fresh_shell(&self, sid: &str, since_ms: u64) -> bool {
        if rex_id_created_ms(sid).is_none_or(|ms| ms < since_ms) {
            return false;
        }
        let Ok(tabs) = self.tabs(sid) else {
            return false;
        };
        let [tab] = tabs.as_slice() else {
            return false;
        };
        let label = self.json(&["block", "inspect", tab.block.as_str(), "--json"]);
        if label
            .ok()
            .as_ref()
            .and_then(|v| v["block"]["label"].as_str())
            != Some("shell")
        {
            return false;
        }
        let process = self.json(&["block", "call", "-b", tab.block.as_str(), "process"]);
        process
            .ok()
            .as_ref()
            .and_then(|v| v["foreground"]["name"].as_str())
            .is_some_and(is_shell_name)
    }

    /// 在会话组里开一个新标签页:让 app 执行 New Tab(与 ⌘T 一样,新标签页显示在前台),按前后的
    /// 标签页列表找到它;app 没开出来(没有自动化权限、显示的不是这个组)就用命令行补一个,
    /// 绝不往已有的标签页里输入
    fn new_tab_in(&self, sid: &str, cwd: &str) -> anyhow::Result<RexTab> {
        let before: Vec<String> = self.tabs(sid)?.into_iter().map(|t| t.window).collect();
        rex_tell(&["activate", "perform \"client.tab.new\""]);
        if let Some(tab) = self
            .tabs(sid)?
            .into_iter()
            .find(|t| !before.contains(&t.window))
        {
            return Ok(tab);
        }
        let v = self.json(&["window", "new", "-s", sid, "-c", cwd, "--json"])?;
        match (v["window_id"].as_str(), v["block_ids"][0].as_str()) {
            (Some(window), Some(block)) => Ok(RexTab {
                window: window.to_string(),
                block: block.to_string(),
            }),
            _ => anyhow::bail!("rex window new returned no tab"),
        }
    }

    /// 把一行命令输进标签页的 shell 并回车。Rex 构建 2429 去掉过 `send --submit`,那时改成输入
    /// 文本再按回车
    fn type_line(&self, block: &str, line: &str) -> anyhow::Result<()> {
        match self.run(&["send", "--submit", "-b", block, "--", line]) {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("unknown flag: --submit") => {
                self.run(&["send", "-b", block, "--", line])?;
                self.run(&["send-key", "-b", block, "enter"])?;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

/// Rex 的 id(`session:<UUIDv7>`)前 48 位是创建时刻的毫秒数
fn rex_id_created_ms(id: &str) -> Option<u64> {
    let hex: String = id
        .rsplit(':')
        .next()?
        .chars()
        .filter(|c| *c != '-')
        .collect();
    u64::from_str_radix(hex.get(..12)?, 16).ok()
}

fn is_shell_name(name: &str) -> bool {
    matches!(name.trim_start_matches('-'), "zsh" | "bash" | "fish" | "sh")
}

/// 会话组 id 只会是 `session:` 加 UUID;拼进 AppleScript 之前过这一道
fn is_rex_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ':' || c == '-')
}

/// AppleScript 里会话组的 id 是 `<主机 id>/session:…`,命令行只认斜杠后面那段
fn rex_session_of(script_id: &str) -> Option<String> {
    let id = script_id.rsplit('/').next()?.trim();
    is_rex_id(id).then(|| id.to_string())
}

/// 对 Rex 执行一段 AppleScript,成功给输出。要用户给 Wake 开"自动化"权限(Wake 驱动 Terminal、
/// iTerm 也要),没开时一律失败、调用方退回命令行
fn rex_tell(body: &[&str]) -> Option<String> {
    let mut lines = vec![format!("tell application id \"{REX_BUNDLE_ID}\"")];
    lines.extend(body.iter().map(|line| line.to_string()));
    lines.push("end tell".to_string());
    let out = osascript(&lines).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Rex 在不在跑。这句不给 app 发事件、不会启动它,也不要自动化权限;读不出按在跑算
fn rex_app_running() -> bool {
    let line = format!("application id \"{REX_BUNDLE_ID}\" is running");
    osascript(&[line])
        .map(|out| String::from_utf8_lossy(&out.stdout).trim() != "false")
        .unwrap_or(true)
}

/// Rex 窗口正显示的会话组;没有窗口给 None
fn rex_shown_session() -> Option<String> {
    let id = rex_tell(&[
        "set s to current session",
        "if s is missing value then return \"\"",
        "return id of s",
    ])?;
    rex_session_of(&id)
}

/// 让 Rex 显示这个会话组并到前台;app 还不认识这个组时给 false
fn rex_show(sid: &str) -> bool {
    if !is_rex_id(sid) {
        return false;
    }
    let test = format!("if (id of s) ends with \"/{sid}\" then");
    rex_tell(&[
        "repeat with s in sessions",
        test.as_str(),
        "show s",
        "activate",
        "return \"ok\"",
        "end if",
        "end repeat",
        "return \"\"",
    ])
    .as_deref()
        == Some("ok")
}

/// Rex 上次聚焦的会话组,存在它的偏好里(`Workspace.lastFocusedSession`,JSON 数据
/// `{"sessionID":"session:…"}`)
fn rex_last_focused_session() -> Option<String> {
    let out = Command::new("/usr/bin/defaults")
        .args(["export", REX_BUNDLE_ID, "-"])
        .output()
        .ok()?;
    last_focused_from_prefs(&String::from_utf8_lossy(&out.stdout))
}

fn last_focused_from_prefs(xml: &str) -> Option<String> {
    use base64::Engine as _;
    let after = xml
        .split("<key>Workspace.lastFocusedSession</key>")
        .nth(1)?;
    let data = after
        .trim_start()
        .strip_prefix("<data>")?
        .split("</data>")
        .next()?;
    let compact: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(compact)
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let sid = v["sessionID"].as_str()?;
    is_rex_id(sid).then(|| sid.to_string())
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Rex:新开一个标签页,把命令(它自己带着 `cd <项目> &&`)输进里面的 shell 跑,命令结束后回到
/// shell。做法照 Kiro Sessions(Tinycast 插件)里实测过的那套:
/// - Rex 在显示某个会话组:让 app 在里面开新标签页。命令行开的标签页只在 server 那边变成当前
///   标签,界面不会切过去(要切得打开 Rex 设置里默认关着的 Remote Control),所以不用 `rex run`
/// - Rex 没在跑:启动它,等它自己建的那个只有空 shell 的会话组出现(一般一两秒,最多约 6 秒),
///   直接用那个标签页。原先这里紧接着 `rex run`,app 还没连上、一个会话组都没有,就报
///   "session target default not found: no sessions"
/// - Rex 在跑但没有窗口:显示上次用的会话组再开标签页;一个会话组都没有就 `rex new` 建一个
/// - 打开第一个窗口时 Rex 可能又多建一个空会话组并显示它:关掉它,再把我们的切回来
///
/// 命令前加一个空格:zsh 开着 hist_ignore_space(oh-my-zsh 默认开)时它不进历史
///
/// 同一时刻只跑一次:新标签页是比对前后两份列表认出来的,双击 Open In 时两次交错着跑会认到
/// 同一个,两条命令都输进去(第二条会被当成一句话发给刚打开的 agent)
fn launch_rex(command: &str) -> anyhow::Result<()> {
    // 按行输入:多出的行会在 shell 里各自执行
    if command.contains(['\n', '\r']) {
        anyhow::bail!("multi-line command");
    }
    let Some(cli) = rex_cli_path() else {
        anyhow::bail!("Rex's command-line tool `rex` wasn't found. Open Rex once to install it");
    };
    static LAUNCHING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _launching = LAUNCHING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let rex = RexCli(cli);
    let home = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .to_string_lossy()
        .into_owned();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let started = now_ms.saturating_sub(1000);
    // 先于启动 app 记下已有的会话组
    let existing = rex.sessions();
    let mut opening = !rex_app_running();
    let mut sid = if opening {
        // 启动 app,等它显示出会话组(或者 server 那边多出一个新的)
        let _ = Command::new("open").args(["-b", REX_BUNDLE_ID]).status();
        let mut found = None;
        for _ in 0..40 {
            found = rex_shown_session()
                .or_else(|| rex.sessions().into_iter().find(|id| !existing.contains(id)));
            if found.is_some() {
                break;
            }
            sleep_ms(150);
        }
        found.unwrap_or_default()
    } else {
        rex_shown_session().unwrap_or_default()
    };
    let tab = if !sid.is_empty() && !existing.contains(&sid) && rex.is_fresh_shell(&sid, started) {
        // Rex 刚启动时自己开的那个空 shell 标签页
        let tab = rex.tabs(&sid)?.into_iter().next();
        rex_show(&sid);
        tab
    } else if !sid.is_empty() {
        Some(rex.new_tab_in(&sid, &home)?)
    } else if let Some(first) = existing.first() {
        opening = true;
        sid = rex_last_focused_session()
            .filter(|last| existing.contains(last))
            .unwrap_or_else(|| first.clone());
        rex_show(&sid);
        for _ in 0..10 {
            if rex_shown_session().as_deref() == Some(sid.as_str()) {
                break;
            }
            sleep_ms(100);
        }
        Some(rex.new_tab_in(&sid, &home)?)
    } else {
        opening = true;
        let created = rex.json(&["new", "-c", home.as_str(), "--json"])?;
        sid = created["session_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let tab = rex.tabs(&sid)?.into_iter().next();
        for _ in 0..20 {
            if rex_show(&sid) {
                break;
            }
            sleep_ms(100);
        }
        tab
    };
    let Some(tab) = tab else {
        anyhow::bail!("Rex did not open a tab");
    };
    rex.type_line(&tab.block, &format!(" {command}"))?;
    if opening {
        for _ in 0..5 {
            sleep_ms(200);
            let stray = rex
                .sessions()
                .into_iter()
                .find(|id| *id != sid && !existing.contains(id) && rex.is_fresh_shell(id, started));
            if let Some(stray) = stray {
                let _ = rex.run(&["kill", stray.as_str()]);
                rex_show(&sid);
                break;
            }
        }
    }
    Ok(())
}

/// Wake 写进 Warp 启动配置目录的文件都以它开头,清理只认这个前缀
const WARP_CONFIG_PREFIX: &str = "wake-resume-";
/// 一份配置留多久:打开后过这么久删掉;写新配置时顺手清掉比这更旧的
/// (Wake 在那之前退出了,没删成)。Warp 冷启动也只要几秒
const WARP_CONFIG_TTL: Duration = Duration::from_secs(60);

/// Warp 没有注入命令的 CLI,走它的 Launch Configuration(#84,按 Warp
/// 0.2026.10.21 的源码与本机实测):`warp://launch/<名字>` 只在启动配置目录里
/// 按 YAML 的 `name` 找(不分大小写、第一个命中),以 `/` 开头的路径一律拒收——
/// 原先给的是临时目录的绝对路径,在现在的 Warp 上打不开;pane 的 `cwd` 是必填项,缺了
/// 整份配置解析失败;找不到只写日志,`open` 照样退 0。Warp 在 `open` 返回之后
/// 才去读文件、读完也没有信号,所以每次写一份新名字的配置(连点两个会话不会互相
/// 覆盖),不论打没打开都过一会儿再删
fn launch_warp(command: &str) -> anyhow::Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
    let (name, path) = write_warp_config(&home, command, SystemTime::now())?;
    std::thread::spawn(move || {
        std::thread::sleep(WARP_CONFIG_TTL);
        let _ = std::fs::remove_file(&path);
    });
    let status = Command::new("open")
        .arg(format!("warp://launch/{name}"))
        .status()?;
    if !status.success() {
        anyhow::bail!("open warp:// failed");
    }
    Ok(())
}

/// 在 `home` 下 Warp 的启动配置目录里写一份新配置,返回 (name, 路径)。pane 的
/// `cwd` 也写 `home`,只为满足 Warp 的必填项:命令自己带着 `cd <项目> &&`。
/// name 就是文件名主干,只有字母、数字与连字符:Warp 对链接做表单式解码(`+` 变
/// 空格、`&` `=` 切参数),哪天它改成按文件名找也照样对得上
fn write_warp_config(
    home: &Path,
    command: &str,
    now: SystemTime,
) -> anyhow::Result<(String, PathBuf)> {
    if command.contains('\n') {
        anyhow::bail!("multi-line command");
    }
    let cwd = home
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("home directory isn't valid UTF-8"))?;
    let dir = home.join(".warp").join("launch_configurations");
    std::fs::create_dir_all(&dir)?;
    let now_ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    prune_warp_configs(&dir, now_ms);
    for n in now_ms..now_ms + 100 {
        let name = format!("{WARP_CONFIG_PREFIX}{n}");
        let path = dir.join(format!("{name}.yaml"));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        if let Err(e) = file.write_all(warp_config_yaml(&name, cwd, command).as_bytes()) {
            let _ = std::fs::remove_file(&path);
            return Err(e.into());
        }
        return Ok((name, path));
    }
    anyhow::bail!("no free launch configuration name in {}", dir.display())
}

/// 启动配置的 YAML。`cwd` 写成 YAML 单引号串(里面的单引号写两遍);命令放进
/// 块标量 `|-`,原样保留、不用转义(调用方保证只有一行)
fn warp_config_yaml(name: &str, cwd: &str, command: &str) -> String {
    let cwd = cwd.replace('\'', "''");
    format!(
        "name: {name}\nwindows:\n  - tabs:\n      - layout:\n          cwd: '{cwd}'\n          commands:\n            - exec: |-\n                {command}\n"
    )
}

/// 清掉 Wake 自己留下的、早于 WARP_CONFIG_TTL 的配置(写下的时刻就在文件名里)。
/// 只认 `wake-resume-<数字>.yaml`,用户自己的配置不碰
fn prune_warp_configs(dir: &Path, now_ms: u128) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let written = entry.file_name().to_str().and_then(wake_warp_config_ms);
        if written.is_some_and(|ms| now_ms.saturating_sub(ms) >= WARP_CONFIG_TTL.as_millis()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `wake-resume-<毫秒>.yaml` 写下的时刻;不是 Wake 写的配置给 None
fn wake_warp_config_ms(file_name: &str) -> Option<u128> {
    let digits = file_name
        .strip_prefix(WARP_CONFIG_PREFIX)?
        .strip_suffix(".yaml")?;
    // 整数的 parse 也认前导 `+`
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(super) fn copy_to_clipboard(text: &str) -> bool {
    pipe_to("pbcopy", &[], text)
}

/// KOOKY_ROSTER 之外的 agent 在 kooky 里点名会被拒——改走 kooky-cli 的哑管道:
/// `open --cwd <项目> -e "<命令>"`,与 Terminal/iTerm 收命令文本同级。要设环境变量的
/// 会话(深链带不进去)也走这里。命令从 session_bin + resume_args 拼(与真终端路径
/// 同一来源),cd 由 --cwd 承担
fn launch_kooky_cli(meta: &SessionMeta, env: &[EnvVar]) -> ResumeOutcome {
    let fail = |command: String, error: String| ResumeOutcome {
        ok: false,
        command,
        error: Some(error),
    };
    let Some(cli) = kooky_cli_path() else {
        return fail(
            String::new(),
            "kooky-cli not found — update Kooky to 0.51+".into(),
        );
    };
    let Some((bin, (args, _))) = session_bin(meta).zip(resume_args(meta)) else {
        return fail(
            String::new(),
            format!(
                "Resume isn't supported for {} yet",
                meta.agent.display_name()
            ),
        );
    };
    // agent CLI 走与真终端路径同一次解析(GUI 进程 PATH 不全,过 login shell),
    // 顺带承担"装没装"的判断:少了这步,kooky 会开出一个只写着 command not
    // found 的 tab,而 Wake 这边照报成功
    let Some(exe) = resolve_cli(bin) else {
        return fail(String::new(), cli_not_found_error(meta.agent, bin));
    };
    let cmd = super::sh_command_line(exe.as_str(), &args, None, env);
    let shown = format!(
        "kooky-cli open --cwd {} -e {}",
        sh_quote(&meta.project_path),
        sh_quote(&cmd)
    );
    // 手动兜底的是能直接粘进任何终端跑的那条(kooky 的 --cwd 得自己 cd 回来)
    let cwd_ok = !meta.project_path.is_empty() && Path::new(&meta.project_path).is_dir();
    let manual = super::sh_command_line(
        exe.as_str(),
        &args,
        cwd_ok.then_some(meta.project_path.as_str()),
        env,
    );
    let bail = |reason: String| {
        fail(
            shown.clone(),
            format!("{reason}. {}", super::clipboard_fallback(&manual)),
        )
    };
    // 项目挪走了 kooky 的 --cwd 就没法落地。走同一条兜底,别让 Kooky 目标
    // 比 Terminal 少一份可手动执行的命令
    if !cwd_ok {
        return bail(format!(
            "Project directory no longer exists: {}",
            meta.project_path
        ));
    }
    match Command::new(cli)
        .args(["open", "--cwd", &meta.project_path, "-e", &cmd])
        .output()
    {
        Ok(out) if out.status.success() => ResumeOutcome {
            ok: true,
            command: shown,
            error: None,
        },
        Ok(out) => {
            let reason = String::from_utf8_lossy(&out.stderr).trim().to_string();
            bail(if reason.is_empty() {
                "kooky-cli refused the request".into()
            } else {
                reason
            })
        }
        Err(e) => bail(format!("Couldn't run kooky-cli: {e}")),
    }
}

/// Kooky 深链恢复(kooky://resume,约定见 kooky 的 DeepLink.swift):
/// id 校验与 kooky 端同规则;深链失败(未发布的旧版没注册 scheme)退回激活应用。
/// 不依赖 agent CLI——kooky 自己会起 agent。
fn launch_kooky(meta: &SessionMeta, env: &[EnvVar]) -> ResumeOutcome {
    if !kooky_deep_link(meta.agent, env) {
        return launch_kooky_cli(meta, env);
    }
    if super::is_resume_id(&meta.id) {
        let mut url = format!(
            "kooky://resume?agent={}&id={}",
            meta.agent.as_str(),
            meta.id
        );
        if !meta.project_path.is_empty() && Path::new(&meta.project_path).is_dir() {
            url.push_str("&cwd=");
            url.push_str(&percent_encode(&meta.project_path, false));
        }
        let deep_ok = Command::new("open")
            .arg(&url)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if deep_ok {
            return ResumeOutcome {
                ok: true,
                command: url,
                error: None,
            };
        }
    }
    let ok = Command::new("open")
        .args(["-a", "Kooky"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    ResumeOutcome {
        ok,
        command: "open -a Kooky (deep link unavailable in this Kooky build)".into(),
        error: (!ok).then(|| "Couldn't open Kooky".to_string()),
    }
}

/// Claude/Codex 桌面版深链。两端处理器只认裸 UUID 形态的会话 id(实测
/// 2026-09-01:Claude 的 claudeURLHandler 与 Codex 的 threads 路由同为
/// 8-4-4-4-12 hex 校验),而 Wake 这两家 adapter 的 native id 恰是该形态
/// ——不匹配就地报错,别发一条对端静默丢弃的 URL(`open` 对已注册 scheme
/// 恒退 0,拒绝在 Wake 侧看不见)。app 侧的失败(transcript 不在盘上、
/// 会话正被 CLI 占用)由 desktop 自己弹 toast,Wake 与 Kooky 深链同款
/// 只报"已送达"。
///
/// Claude Desktop 的深链导入只按 `local_<传入id>` 精确查重,不认会话链
/// 归属(desktop 内 resume picker 走 resolveForResume 才认)。已导入的
/// desktop 会话续聊后,其 CLI 链会推进到新 id——此时 Wake 直发盘上
/// transcript 的 id,desktop 会给同一条对话再复制一个会话。所以深链前
/// 先只读扫一遍 desktop 的会话索引(claude-code-sessions/<acct>/<org>/
/// local_*.json,每条含 cliSessionId/unarchivedCliSessionId/
/// preClearCliSessionId),命中就改发那条记录自己的 stem uuid,desktop
/// 对已存在的 local_<stem> 走复用+聚焦(实测 2026-09-01)。
fn launch_claude_desktop(meta: &SessionMeta) -> ResumeOutcome {
    // 非 UUID(含坏文件产生的空 id)直接走 launch_desktop_id 的报错路径,
    // 不进索引扫描——空 needle 会让预筛的 windows(0) panic
    let id = is_uuid(&meta.id)
        .then(|| claude_desktop_owned_stem(&meta.id))
        .flatten()
        .unwrap_or_else(|| meta.id.clone());
    launch_desktop_id(&id, "claude://resume?session=", TerminalApp::ClaudeDesktop)
}

/// 在 desktop 会话索引里找拥有 `cli_id` 的会话,返回其 stem uuid。
/// 每次点击现扫(几十份 KB 级 json,读几 ms,别缓存——desktop 侧随时在写)。
/// 解析失败/结构不符的文件跳过,扫不到回 None 走原 id。记录的读法与归档位共用
/// `adapters::claude_desktop`
fn claude_desktop_owned_stem(cli_id: &str) -> Option<String> {
    // sessions_root 走 adapters 的 WAKE_HOME 改道,fixture 测试可以铺假索引
    // 读不出的账号 / 组织目录跳过,别让它连累读得出的那几份
    let files = claude_desktop::readable_record_files(&claude_desktop::sessions_root());
    // desktop 可能留有多个 <acct>/<org> 目录,而 claude://resume 只在当前
    // 登录账户下找 local_<stem>;当前账户 Wake 无从得知,多份命中时取
    // mtime 最新的记录(基本即活跃账户),别听目录枚举顺序的
    files
        .iter()
        .filter_map(|p| {
            let stem = owned_stem_in(p, cli_id)?;
            let mtime = crate::adapters::parse_utils::stat_stamp(p).map(|(mtime, _)| mtime);
            Some((mtime, stem))
        })
        .max_by_key(|(mtime, _)| *mtime)
        .map(|(_, stem)| stem)
}

/// 单条索引记录的归属判定。先做字节级预筛——绝大多数文件不含这个 id,
/// 省掉整篇 json 解析(命中的通常恰一份)。调用方保证 cli_id 非空
/// (空 needle 会 panic)
fn owned_stem_in(p: &Path, cli_id: &str) -> Option<String> {
    let data = std::fs::read(p).ok()?;
    let needle = cli_id.as_bytes();
    if !data.windows(needle.len()).any(|w| w == needle) {
        return None;
    }
    let record = claude_desktop::Record::parse(&data)?;
    if !record.cli_ids.iter().any(|id| id == cli_id) {
        return None;
    }
    record.stem.filter(|s| is_uuid(s))
}

fn launch_desktop_id(id: &str, prefix: &str, term: TerminalApp) -> ResumeOutcome {
    if !is_uuid(id) {
        return ResumeOutcome {
            ok: false,
            command: String::new(),
            error: Some(format!(
                "{} can only open sessions with a UUID id (got `{id}`)",
                term.display_name(),
            )),
        };
    }
    open_deep_link(format!("{prefix}{id}"), term)
}

/// `open <url>` 交给注册了 scheme 的 app。id 已经由 `resume_session_in` 按 `is_resume_id` 卡过
fn open_deep_link(url: String, term: TerminalApp) -> ResumeOutcome {
    let ok = Command::new("open")
        .arg(&url)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    ResumeOutcome {
        ok,
        command: url,
        error: (!ok).then(|| format!("Couldn't open {}", term.display_name())),
    }
}

/// 裸 UUID(8-4-4-4-12 hex,大小写不限)——与两家 desktop 深链处理器的
/// 校验正则同构
fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// 逐文件让 Finder 删进废纸篓(osascript 首次触发自动化授权会停等用户
/// 点选,可能长阻塞;首错即断,已删的留在废纸篓可恢复)
pub(super) fn trash_existing(paths: &[&str]) -> anyhow::Result<()> {
    for p in paths {
        let esc = applescript_quote(p);
        let out = osascript(&[format!(
            "tell application \"Finder\" to delete (POSIX file \"{esc}\" as alias)"
        )])?;
        if !out.status.success() {
            anyhow::bail!(
                "Failed to move to Trash: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    Ok(())
}

/// 致命错误对话框。换行先压平——AppleScript 字符串字面量不能跨行。
pub(super) fn alert_dialog(message: &str) {
    let flat = message.replace(['\n', '\r'], " ");
    let _ = osascript(&[format!(
        "display alert \"Wake can't start\" message \"{}\" as critical",
        applescript_quote(&flat)
    )]);
}

/// 在 Finder 里进入目录
pub(super) fn open_dir(path: &str) {
    let mut cmd = Command::new("open");
    cmd.arg(path);
    let _ = spawn_and_reap(cmd);
}

/// 在 Finder 里选中文件(收 mod.rs 已剥好虚拟后缀的真实路径)
pub(super) fn reveal_path(path: &str) {
    let mut cmd = Command::new("open");
    cmd.args(["-R", path]);
    let _ = spawn_and_reap(cmd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn rex_ids_parse_like_the_app_writes_them() {
        // UUIDv7:前 48 位是毫秒(实测 rex 1.1 的 `rex new --json`)
        assert_eq!(
            rex_id_created_ms("session:01a29c55-6f00-765e-8815-2e49accdf4f4"),
            Some(1_797_919_174_400)
        );
        assert_eq!(rex_id_created_ms("session:"), None);
        assert_eq!(rex_id_created_ms("session:zz"), None);
        // AppleScript 的 id 带主机前缀
        assert_eq!(
            rex_session_of(
                "A4D68E7A-8A6E-4C39-9D9D-CFFEA559A42C/session:01a29c4e-10bb-74fd-ba0c-22a7a2b57570"
            )
            .as_deref(),
            Some("session:01a29c4e-10bb-74fd-ba0c-22a7a2b57570")
        );
        assert_eq!(rex_session_of(""), None);
        // 拼进 AppleScript 的只能是 id 字符
        assert!(!is_rex_id("session:x\" & quit"));
        assert!(is_shell_name("-zsh"));
        assert!(is_shell_name("bash"));
        assert!(!is_shell_name("kiro-cli"));
    }

    #[test]
    fn rex_last_focused_session_reads_the_prefs_export() {
        let xml = "<dict>\n\t<key>Workspace.lastFocusedSession</key>\n\t<data>\n\t\
                   eyJzZXNzaW9uSUQiOiJzZXNzaW9uOjAxYTI5YzRlLTEwYmItNzRmZC1iYTBjLTIyYTdh\n\t\
                   MmI1NzU3MCJ9\n\t</data>\n</dict>";
        assert_eq!(
            last_focused_from_prefs(xml).as_deref(),
            Some("session:01a29c4e-10bb-74fd-ba0c-22a7a2b57570")
        );
        assert_eq!(last_focused_from_prefs("<dict></dict>"), None);
    }

    #[test]
    fn rex_refuses_multi_line_commands() {
        assert!(launch_rex("echo a\necho b").is_err());
    }

    #[test]
    fn uuid_gate_matches_desktop_handlers() {
        assert!(is_uuid("01937a56-3a2c-43af-af68-a8d4e00d60ed"));
        assert!(is_uuid("01A05A8B-2BB4-7DB3-B72C-3E9AAB7DF290")); // 大小写不限
        assert!(!is_uuid("last"));
        assert!(!is_uuid("local_01937a56-3a2c-43af-af68-a8d4e00d60ed"));
        assert!(!is_uuid("01937a56-3a2c-43af-af68-a8d4e00d60e")); // 短一位
        assert!(!is_uuid("01937a56x3a2c-43af-af68-a8d4e00d60ed")); // 错位分隔符
        assert!(!is_uuid(""));
    }

    /// 非 UUID id 必须就地报错而不是发 URL——`open` 对已注册 scheme 恒退 0,
    /// 发出去的坏 id 在 Wake 侧看不见失败
    #[test]
    fn desktop_deep_link_rejects_non_uuid_id_without_launching() {
        let meta = crate::models::SessionMeta {
            key: "claude-code:not-a-uuid".into(),
            id: "not-a-uuid".into(),
            host: String::new(),
            agent: crate::models::AgentId::ClaudeCode,
            title: String::new(),
            project_path: String::new(),
            project_name: String::new(),
            file_path: String::new(),
            created_at: 0,
            updated_at: 0,
            message_count: 0,
            size_bytes: 0,
            git_branch: None,
            model: None,
            tokens_used: None,
            archived: false,
            source: None,
            spawned: false,
            favorite: false,
            pinned: false,
        };
        for term in [TerminalApp::ClaudeDesktop, TerminalApp::CodexDesktop] {
            let outcome =
                deep_link_resume(&meta, term, &[]).expect("desktop targets are deep-link");
            assert!(!outcome.ok);
            assert!(
                outcome.command.is_empty(),
                "must not build a URL for a bad id"
            );
            assert!(outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains(term.display_name())));
        }
    }

    /// `cwd` 是 Warp 的必填项(缺了整份配置解析失败,#84)
    #[test]
    fn warp_config_names_itself_and_sets_the_required_cwd() {
        let yaml = warp_config_yaml(
            "wake-resume-1",
            "/Users/o'neil/My Home",
            "cd '/tmp/a b' && codex resume abc",
        );
        assert_eq!(
            yaml,
            "name: wake-resume-1\nwindows:\n  - tabs:\n      - layout:\n          cwd: '/Users/o''neil/My Home'\n          commands:\n            - exec: |-\n                cd '/tmp/a b' && codex resume abc\n"
        );
    }

    #[test]
    fn warp_configs_get_fresh_names_and_only_old_wake_files_are_pruned() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".warp").join("launch_configurations");
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        let now_ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis();
        let old = format!("wake-resume-{}.yaml", now_ms - 600_000); // Wake 留下的旧配置
        let recent = format!("wake-resume-{}.yaml", now_ms - 5_000); // 刚打开,Warp 可能还没读
        let others = ["wake-resume-notes.yaml", "mine.yaml"]; // 名字像的、用户自己的
        for name in others
            .iter()
            .copied()
            .chain([old.as_str(), recent.as_str()])
        {
            std::fs::File::create(dir.join(name)).unwrap();
        }
        let (first, first_path) = write_warp_config(home.path(), "echo hi", now).unwrap();
        let (second, second_path) = write_warp_config(home.path(), "echo hi", now).unwrap();
        assert_ne!(first, second, "同一毫秒点两次也不能写进同一个文件");
        for (name, path) in [(&first, &first_path), (&second, &second_path)] {
            let file_name = format!("{name}.yaml");
            assert_eq!(path, &dir.join(&file_name));
            assert!(
                wake_warp_config_ms(&file_name).is_some(),
                "清理要认得出 Wake 自己写的文件"
            );
            let yaml = std::fs::read_to_string(path).unwrap();
            assert!(yaml.starts_with(&format!("name: {name}\n")), "{yaml}");
        }
        let left: BTreeSet<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        let mut expected =
            BTreeSet::from([format!("{first}.yaml"), format!("{second}.yaml"), recent]);
        expected.extend(others.map(String::from));
        assert_eq!(left, expected);
    }

    #[test]
    fn warp_config_creates_its_directory_and_refuses_multi_line_commands() {
        let home = tempfile::tempdir().unwrap();
        assert!(write_warp_config(home.path(), "echo a\necho b", SystemTime::now()).is_err());
        assert!(
            !home.path().join(".warp").exists(),
            "多行命令不该留下任何东西"
        );
        let (_, path) = write_warp_config(home.path(), "echo hi", SystemTime::now()).unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn shell_launch_refuses_deep_link_targets() {
        for term in [
            TerminalApp::Kooky,
            TerminalApp::ClaudeDesktop,
            TerminalApp::CodexDesktop,
            TerminalApp::AlmaDesktop,
        ] {
            assert!(launch_shell(term, "echo hi").is_err());
        }
    }

    /// 没有续会话命令的 Alma 只认自己的桌面 app;别家的桌面 app 不收 Alma 的会话
    #[test]
    fn only_alma_opens_alma_threads() {
        assert!(opens_without_cli(TerminalApp::AlmaDesktop));
        assert!(!opens_without_cli(TerminalApp::Terminal));
        assert!(!opens_without_cli(TerminalApp::Kooky));
        assert!(terminals_for(AgentId::Alma, &[])
            .into_iter()
            .filter(|t| opens_without_cli(*t))
            .all(|t| t == TerminalApp::AlmaDesktop));
        assert!(!terminals_for(AgentId::Codex, &[]).contains(&TerminalApp::AlmaDesktop));
        // 没有续会话命令、也没有自家 app 的家
        assert!(!has_app_for(AgentId::DoubaoWork));
    }
}
