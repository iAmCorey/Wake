//! 会话恢复 / 系统集成服务。策略层(恢复命令拼装、CLI 解析、打开/选中/
//! 删除的平台无关流程)在本文件;macos.rs / linux.rs / windows.rs 只提供
//! 原语(起终端、开目录、选中文件、进废纸篓、弹对话框、写剪贴板),各端
//! 导出同形接口(TerminalApp 变体集合各异,UI 只遍历不点名)。
//!
//! POSIX 双端(macOS/Linux)的共享层在 posix.rs(login shell 探测、
//! sh_quote 拼装);Windows 的这些前提全不成立(无 login shell、引号
//! 不是 POSIX 规则、命令方言按终端宿主分 cmd/PowerShell 两派),故
//! probe_clis / compose_command / launch_shell 三个接缝按平台各取一份,
//! 策略流程本身不分叉。

use crate::adapters::{AgentAdapter, EnvVar};
use crate::models::{AgentId, SessionMeta};
use crate::remote::RemoteOs;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

// cmd 命令构建不依赖 Win32,在各平台测试拒绝危险输入的边界。
#[cfg(any(target_os = "windows", test))]
mod cmd;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

// POSIX 共享层**正向**圈定,新平台不会静默继承(见 posix.rs 头注)。
// pub(crate) 三件是 macos.rs / linux.rs 经 `super::` 取用的中转。
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod posix;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use posix::{compose_command, probe_clis};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use posix::{percent_encode, pipe_to};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;
#[cfg(target_os = "windows")]
use windows::{compose_command, probe_clis};
// Win32 宽字符串的唯一实现,`links` 的注册表登记经这里取用
#[cfg(target_os = "windows")]
pub(crate) use windows::wide;

// 新平台必须给出自己的模块并接上 probe_clis / compose_command /
// launch_shell 三个接缝(windows.rs 是完整先例)——POSIX 共享层是正向
// cfg,漏接的接缝直接是编译错误,不存在静默沿用
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
compile_error!("wake terminal services: unsupported platform — add a platform module wired into the probe_clis / compose_command / launch_shell seams");

pub use platform::{ensure_app_icons, installed_terminals, terminals_for, TerminalApp};

#[derive(Debug, Clone)]
pub struct ResumeOutcome {
    pub ok: bool,
    pub command: String,
    pub error: Option<String>,
}

/// GUI 进程 PATH 不全(macOS/Linux 缺 ~/.local/bin 等),批量解析并缓存。
/// 只缓存命中:miss 常发生在用户看到提示后刚装好 CLI 的时刻,
/// 下次点击必须重新探测,不能要求重启 Wake。
static CLI_CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn resolve_clis(bins: &[&str]) -> HashMap<String, Option<String>> {
    let mut cache = CLI_CACHE.lock().unwrap();
    let map = cache.get_or_insert_with(HashMap::new);
    resolve_clis_with(map, bins, probe_clis)
}

fn resolve_clis_with(
    cache: &mut HashMap<String, String>,
    bins: &[&str],
    probe: impl FnOnce(&[&str]) -> HashMap<String, String>,
) -> HashMap<String, Option<String>> {
    let missing: Vec<&str> = bins
        .iter()
        .filter(|b| !cache.contains_key(**b))
        .copied()
        .collect();
    if !missing.is_empty() {
        let found = probe(&missing);
        for b in missing {
            if let Some(path) = found.get(b) {
                cache.insert(b.to_string(), path.clone());
            }
        }
    }
    bins.iter()
        .map(|b| (b.to_string(), cache.get(*b).cloned()))
        .collect()
}

/// 单 bin 解析(命中缓存则不起 shell)
fn resolve_cli(bin: &str) -> Option<String> {
    resolve_clis(&[bin]).get(bin).cloned().flatten()
}

pub fn cli_path(agent: AgentId) -> Option<String> {
    agent_bin(agent).and_then(resolve_cli)
}

/// 会话级二进制:OpenCode 2 next preview 与 stable 并存、装为 `opencode2`,
/// v2 会话(source = "opencode2")必须由它恢复,其余会话走 agent 默认 bin
fn session_bin(meta: &SessionMeta) -> Option<&'static str> {
    if meta.agent == AgentId::Opencode && meta.source.as_deref() == Some("opencode2") {
        Some("opencode2")
    } else {
        agent_bin(meta.agent)
    }
}

/// 明确区分“用来打开的终端”与“要在终端里跑的 agent CLI”。
/// 用 PATH 而非 shell PATH:POSIX 经 login shell 探测,Windows 则直接遍历
/// PATH × PATHEXT,这一份文案必须在三端都准确。
fn cli_not_found_error(agent: AgentId, bin: &str) -> String {
    format!(
        "Agent CLI `{bin}` for {} was not found on PATH — is it installed and available to Wake?",
        agent.display_name()
    )
}

pub fn agent_bin(agent: AgentId) -> Option<&'static str> {
    match agent {
        AgentId::ClaudeCode => Some("claude"),
        AgentId::Codex => Some("codex"),
        AgentId::Qoder => Some("qoder"),
        AgentId::Copilot => Some("copilot"),
        AgentId::Cursor => Some("cursor-agent"),
        AgentId::Opencode => Some("opencode"),
        // Kiro CLI 装出来的命令是 kiro-cli;`kiro` 是 Kiro IDE 的启动器,不能接着聊
        AgentId::Kiro => Some("kiro-cli"),
        AgentId::Gemini => Some("gemini"),
        AgentId::Pi => Some("pi"),
        AgentId::Omp => Some("omp"),
        AgentId::Grok => Some("grok"),
        AgentId::Kimi => Some("kimi"),
        AgentId::Antigravity => Some("agy"),
        // dsh 官方唯一分发形态是 npx(README 只有 `npx @deepseek-ai/dsh web`,
        // 不发全局命令);包名由 resume_args 作首参带上
        AgentId::Dsh => Some("npx"),
        AgentId::Hermes => Some("hermes"),
        AgentId::Openclaw => Some("openclaw"),
        AgentId::Codebuddy => Some("codebuddy"),
        // WorkBuddy 是桌面 app,没有 CLI
        AgentId::Workbuddy => None,
        // 千问办公同样只有桌面 app
        AgentId::QwenWork => None,
        // ZCode 同样是桌面 app;app 内的 zcode.cjs 是常驻运行时的一部分、
        // 持有 db.sqlite 的写锁,外面再起一个不安全
        AgentId::Zcode => None,
        // Craft Agents 是桌面 app;它的 craft-cli 只会连一台在跑的 Craft server
        // 发消息,不是能在终端里接着聊的界面
        AgentId::CraftAgents => None,
        AgentId::Devin => Some("devin"),
        // npm 包 @kilocode/cli 装出 `kilo` 与 `kilocode` 两个同一份的命令
        AgentId::Kilo => Some("kilo"),
        // Grok Bot 是桌面 app,bot 跑在云端电脑上,没有命令行
        AgentId::GrokBot => None,
        // 官方安装脚本装进 ~/.mimocode/bin 并写进 shell 的 PATH;npm 包同名
        AgentId::MimoCode => Some("mimo"),
        // 豆包工作是豆包电脑版里的模式,没有命令行
        AgentId::DoubaoWork => None,
        // Alma 是桌面 app;包里的 alma 命令是给 agent 管定时任务用的,不能接着聊
        AgentId::Alma => None,
        // 官方安装脚本装进 ~/.local/bin
        AgentId::Droid => Some("droid"),
        // Finch 只有桌面 app(会话在 app 里续,`finch://open?id=` 是 app 内深链、
        // 不是终端命令),不画 Open In
        AgentId::Finch => None,
    }
}

/// Native ids may come from database columns or transcript contents, not just
/// filenames. Quoting protects shell syntax, but cannot stop a leading `-`
/// from becoming a CLI option. Share Kooky's conservative id grammar across
/// local terminals, deep links and copied SSH commands.
fn is_resume_id(id: &str) -> bool {
    id.len() <= 200
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

fn resume_args(meta: &SessionMeta) -> Option<(Vec<String>, bool)> {
    let id = meta.id.as_str();
    if !is_resume_id(id) {
        return None;
    }
    match meta.agent {
        AgentId::ClaudeCode => Some((vec!["--resume".into(), id.into()], true)),
        AgentId::Codex => Some((vec!["resume".into(), id.into()], false)),
        // Qoder 的历史会话按 cwd 分桶，`--resume <id>` 需在原项目目录启动。
        AgentId::Qoder => Some((vec!["--resume".into(), id.into()], true)),
        AgentId::Copilot => Some((vec![format!("--resume={id}")], false)),
        AgentId::Cursor => Some((vec!["--resume".into(), id.into()], false)),
        // 参数形制与 kooky 的 resume 集成一致(空格/等号是各家 CLI 实测约束)
        // OpenCode 两代 CLI 同为 --session;v2 会话由 session_bin 换 opencode2
        AgentId::Opencode => Some((vec!["--session".into(), id.into()], false)),
        AgentId::Pi => Some((vec!["--session".into(), id.into()], false)),
        AgentId::Omp => Some((vec!["--resume".into(), id.into()], false)),
        AgentId::Grok => Some((vec!["--resume".into(), id.into()], false)),
        AgentId::Kimi => Some((vec!["--session".into(), id.into()], false)),
        AgentId::Antigravity => Some((vec![format!("--conversation={id}")], false)),
        // dsh 官方 tui bundle 未发布(rc.8 shipped profile 只有 web/headless,
        // help 里的 --profile tui --resume 当下无消费端),web 是唯一交互
        // surface 且无 per-session 深链——resume 退而求其次:cd 到会话 cwd
        // 按官方原样 `npx @deepseek-ai/dsh web` 拉起(workspace 由启动目录
        // 决定),会话在 UI 里即点即续。官方发布 tui bundle 后切回定点 resume
        AgentId::Dsh => Some((vec!["@deepseek-ai/dsh".into(), "web".into()], true)),
        // Hermes 会话不按 cwd 分桶(库里没有 cwd),任何目录都行;`--profile` 必带:
        // 它显式覆盖 sticky 的 active_profile,会话在哪个档案库里就开哪个档案
        // (主库 = "default"),否则别的档案激活期间会 "session not found"
        AgentId::Hermes => Some((
            vec![
                "--profile".into(),
                crate::adapters::hermes::profile_of(&meta.file_path),
                "--resume".into(),
                id.into(),
            ],
            false,
        )),
        // OpenClaw 的 TUI 只按 session **key**(agent:main:main)打开会话,
        // `--session-id` 只有一次性的 `openclaw agent` 认;Wake 存的是 session id,
        // 历史窗口(reset/rollover 之前的)也没有可续的 key——不提供 Open In
        AgentId::Openclaw => None,
        // CodeBuddy 的历史会话按 cwd 分桶(`--continue` 只看当前目录),
        // `--resume <id>`(别名 -r)同样在原项目目录启动最稳
        AgentId::Codebuddy => Some((vec!["--resume".into(), id.into()], true)),
        // WorkBuddy 只有桌面端、没有 CLI,没有可拼的 resume 命令——不画 Open In
        AgentId::Workbuddy => None,
        // 千问办公同样只有桌面端——不画 Open In
        AgentId::QwenWork => None,
        // ZCode:没有 CLI,`zcode://` scheme 的参数未公开——不画 Open In
        AgentId::Zcode => None,
        // Craft Agents:`craftagents://` 能定位会话,但要带全局 config.json 里的
        // 工作区 id(那个文件存着 server token,不读);也不是终端命令——不画 Open In
        AgentId::CraftAgents => None,
        // Devin 会话按 cwd 分桶(`devin list` 只列当前目录),`--resume <id>`
        // 在原项目目录启动
        AgentId::Devin => Some((vec!["--resume".into(), id.into()], true)),
        // Kilo 新版(OpenCode 分支)与 OpenCode 同形制;VS Code 扩展的会话与 CLI 同库,
        // 一样续得上。会话按项目目录记,在原目录启动工具才落在原处。旧版扩展的任务
        // 新版 CLI 不认(导入 kilo.db 之前它不在库里)——胜出副本是旧任务文件就不画
        AgentId::Kilo if crate::adapters::kilo::is_legacy_task(&meta.file_path) => None,
        AgentId::Kilo => Some((vec!["--session".into(), id.into()], true)),
        // Grok Bot:对话在云端、只有桌面 app,没有能接着聊的命令——不画 Open In
        AgentId::GrokBot => None,
        // MiMo Code(OpenCode 分支)与 OpenCode 同形制;会话按项目目录记,在原目录启动
        AgentId::MimoCode => Some((vec!["--session".into(), id.into()], true)),
        // 豆包工作:只有桌面 app,没有能按会话接着聊的命令或深链——不画 Open In
        AgentId::DoubaoWork => None,
        // Alma 没有续会话的命令;macOS 上由 `alma://thread/<id>` 深链在 app 里打开(只列 Alma 这个
        // 目标,见 `opens_without_cli`)
        AgentId::Alma => None,
        // Droid 的会话按工作目录分桶(`--resume --last` 只看当前目录),`--resume <id>`(别名 -r)
        // 在原项目目录启动;kooky 的 Droid 模板也是这一句
        AgentId::Droid => Some((vec!["--resume".into(), id.into()], true)),
        // Kiro CLI(3.x)`chat --resume-id <id>` 按会话选引擎:v1 / v2 的会话(`sessions/cli`)
        // 走 v2,其余走 v3。v3 会话按工作区分桶,在原项目目录启动
        AgentId::Kiro => Some((vec!["chat".into(), "--resume-id".into(), id.into()], true)),
        // Gemini CLI 没有按会话 id 续会话的形制
        AgentId::Gemini => None,
        // Finch 同理:只有桌面 app,`finch://open?id=` 只打开 app 内的会话
        AgentId::Finch => None,
    }
}

/// POSIX 单引号 quote 的唯一实现,不设平台 cfg:本地侧 posix.rs/macos.rs
/// 拼终端命令用它,远程侧 ssh_resume_command 拼**发给远端 shell** 的命令也
/// 用它(远端恒 POSIX,与本地平台无关,Windows 构建同样编译)。安全字符集
/// 含 `@` 只为 `user@host` 免引号展示——加引号同样合法,纯观感。
pub(crate) fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:=@".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `cd <cwd> && <VAR=值…> <bin> <args…>` 全 quote 的一条 POSIX 命令行——本地终端启动
/// (posix::compose_command)、kooky CLI 管道、远程 ssh 内层命令共用的唯一
/// 拼装点。环境变量只作用于这一条命令(`AgentAdapter::resume_env`,变量名是写死的
/// 标识符,只 quote 值)。与 sh_quote 同理不设 cfg。
pub(crate) fn sh_command_line(
    bin: &str,
    args: &[String],
    cwd: Option<&str>,
    env: &[EnvVar],
) -> String {
    let core = env
        .iter()
        .map(|(name, value)| format!("{name}={}", sh_quote(value)))
        .chain(
            std::iter::once(bin)
                .chain(args.iter().map(|s| s.as_str()))
                .map(sh_quote),
        )
        .collect::<Vec<_>>()
        .join(" ");
    match cwd {
        Some(dir) => format!("cd {} && {core}", sh_quote(dir)),
        None => core,
    }
}

/// 远程会话的 resume 命令(阶段 1 只复制到剪贴板,不代起终端)。
/// CLI 用**裸名**交远端 PATH 解析——本地 resolve_cli 的绝对路径对远端无意义,
/// 远端没装该 CLI 时由远端 shell 报 command not found(本地无从探测)。
/// 外层整条给用户贴进本地终端(POSIX/PowerShell 的单引号语义都兼容,
/// cmd.exe 不支持);内层按远端系统家族分方言:
///
/// - POSIX:`exec $SHELL -lic '…cd <远程cwd> && <agent CLI> <resume args>…'`。
///   sshd 给远端起的是非交互 shell:zsh 只读 .zshenv,bash 的 .bashrc 开头就对
///   非交互 return——nvm/volta/fnm 装的 claude、codex 全靠那些 rc 文件进 PATH,
///   直接跑就是 command not found(0.4.0 已知,用远程的人第一条就撞)。所以让
///   远端先起一个登录 + 交互 shell 再执行:`$SHELL` 由远端那个初始 shell 展开,
///   是该用户的登录 shell;-l 读 profile、-i 读 rc,PATH 与用户自己 ssh 进去
///   敲命令时一致;`-t` 给了 tty,交互 shell 不会抱怨。exec 不留一层空壳。
///   于是引号有三层(本地 shell → ssh → 远端 $SHELL -c),测试用 sh 逐层剥
/// - Windows:见 `windows_resume_command`
pub fn ssh_resume_command(meta: &SessionMeta, os: RemoteOs) -> Option<String> {
    if meta.host.is_empty() {
        return None;
    }
    let (args, _requires_cwd) = resume_args(meta)?;
    let bin = session_bin(meta)?;
    // cwd 是远程路径,本地 is_dir 判据无意义:非空就 cd,空则落 ssh 默认 home
    let cwd = (!meta.project_path.is_empty()).then_some(meta.project_path.as_str());
    let remote = match os {
        RemoteOs::Posix => format!(
            "exec $SHELL -lic {}",
            sh_quote(&sh_command_line(bin, &args, cwd, &[]))
        ),
        RemoteOs::Windows => windows_resume_command(bin, &args, cwd),
    };
    Some(format!(
        "ssh -t {} {}",
        sh_quote(&meta.host),
        sh_quote(&remote)
    ))
}

/// Windows 远端的恢复命令:
/// `powershell -NoProfile -Command "Set-Location -LiteralPath 'C:\…'; & 'claude' '--resume' '<id>'"`。
/// Windows 上没有 `$SHELL`/`-lic`,PowerShell 才是远端默认方言(远端默认 shell
/// 是 cmd 还是 PowerShell 都认这条 `powershell …` 调用)。内层按 PowerShell
/// 规则转义:路径与参数一律单引号(`'` 写作 `''`),`&` 调用运算符让带引号的
/// 程序名也被当成命令;`-NoProfile` 不读 profile(与 `-lic` 的登录 shell 不同,
/// Windows 的 CLI 由系统/用户 PATH 解析,不靠 profile)。外层仍是 `sh_quote`,
/// 与 POSIX 分支同形
fn windows_resume_command(bin: &str, args: &[String], cwd: Option<&str>) -> String {
    fn ps_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "''"))
    }
    let call = std::iter::once(bin.to_string())
        .chain(args.iter().cloned())
        .map(|a| ps_quote(&a))
        .collect::<Vec<_>>()
        .join(" ");
    let inner = match cwd {
        Some(dir) => format!("Set-Location -LiteralPath {}; & {call}", ps_quote(dir)),
        None => format!("& {call}"),
    };
    format!("powershell -NoProfile -Command \"{inner}\"")
}

/// 一个会话的可用恢复目标。"这个会话能怎么恢复"的知识只在这一层:本地是
/// 按 agent 过滤的终端/深链 app,远程(阶段 1)只有复制 ssh 命令一项——
/// 阶段 2 加一键 ssh 直开时在 resume_targets 里多返回一项,UI 零改动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeTarget {
    App(TerminalApp),
    /// 把 `ssh -t <host> '…resume…'` 整条放进剪贴板(远端 CLI 是否存在
    /// 本地无从探测,贴到终端后由远端 shell 裁决)
    CopySshCommand,
}

/// `adapters` 是 roster,用来问会话所在的 location:放在父会话目录里的子代理不能单独恢复
/// (`adapters::resumable`);要设环境变量的会话(`adapters::resume_env`,#83)只列能把
/// 变量带进去的目标——深链类 app 只认它们自己的数据目录
pub fn resume_targets(adapters: &[Box<dyn AgentAdapter>], meta: &SessionMeta) -> Vec<ResumeTarget> {
    // 有续会话命令的家列全部目标;没有的(Alma)只列本机能直接打开它会话的桌面 app,远程的只能
    // 复制 ssh 命令、也就没有。这几样是静态判断,先于下面查 roster 的两步——详情页每帧都调
    let has_cli = resume_args(meta).is_some();
    let local = meta.host.is_empty();
    if !is_resume_id(&meta.id) || !(has_cli || (local && platform::has_app_for(meta.agent))) {
        return Vec::new();
    }
    // 不能单独打开的会话(子代理)
    if !crate::adapters::resumable(adapters, meta) {
        return Vec::new();
    }
    if local {
        terminals_for(meta.agent, &crate::adapters::resume_env(adapters, meta))
            .into_iter()
            .filter(|term| has_cli || platform::opens_without_cli(*term))
            .map(ResumeTarget::App)
            .collect()
    } else {
        vec![ResumeTarget::CopySshCommand]
    }
}

/// 环境变量与 resume_targets 同一个来源:命令要带上会话所在 location 的目录(#83)。
/// `host_os` 是远程主机的系统家族(本地会话忽略),决定复制出来的 ssh 命令
/// 内层用 POSIX 还是 PowerShell 方言
pub fn resume_target(
    adapters: &[Box<dyn AgentAdapter>],
    meta: &SessionMeta,
    target: ResumeTarget,
    host_os: RemoteOs,
) -> ResumeOutcome {
    match target {
        ResumeTarget::App(term) => {
            resume_session_in(meta, term, &crate::adapters::resume_env(adapters, meta))
        }
        ResumeTarget::CopySshCommand => copy_ssh_outcome(meta, host_os),
    }
}

fn copy_ssh_outcome(meta: &SessionMeta, host_os: RemoteOs) -> ResumeOutcome {
    let Some(command) = ssh_resume_command(meta, host_os) else {
        return resume_unavailable(meta);
    };
    if platform::copy_to_clipboard(&command) {
        ResumeOutcome {
            ok: true,
            command,
            error: None,
        }
    } else {
        ResumeOutcome {
            ok: false,
            command: command.clone(),
            error: Some(format!(
                "Couldn't write to clipboard. Run manually: {command}"
            )),
        }
    }
}

fn resume_unavailable(meta: &SessionMeta) -> ResumeOutcome {
    ResumeOutcome {
        ok: false,
        command: String::new(),
        error: Some(if is_resume_id(&meta.id) {
            format!(
                "Resume isn't supported for {} yet",
                meta.agent.display_name()
            )
        } else {
            "Cannot resume: invalid session id (expected 1–200 ASCII letters, digits, '_', '.' or '-', starting with a letter or digit)".into()
        }),
    }
}

pub fn resume_session_in(meta: &SessionMeta, term: TerminalApp, env: &[EnvVar]) -> ResumeOutcome {
    // Reject before any deep-link dispatch, CLI lookup or clipboard fallback.
    if !is_resume_id(&meta.id) {
        return resume_unavailable(meta);
    }
    // 只开这条会话列得出的目标:Kooky 认不认、两家桌面版收不收(自家 agent、不用设环境
    // 变量)都在 terminals_for 一处,列表与启动不会各说各的
    if !terminals_for(meta.agent, env).contains(&term) {
        return ResumeOutcome {
            ok: false,
            command: String::new(),
            error: Some(format!("{} can't open this session", term.display_name())),
        };
    }
    // 深链类目标(macOS 的 Kooky / Claude Desktop / Codex Desktop)由平台
    // 整锅接管,不走 shell 命令构建;新增非 shell 目标在平台的
    // deep_link_resume 里声明,这里无需加旁路
    if let Some(outcome) = platform::deep_link_resume(meta, term, env) {
        return outcome;
    }
    let Some((args, requires_cwd)) = resume_args(meta) else {
        return resume_unavailable(meta);
    };
    let bin = session_bin(meta);
    let Some(cli) = bin.and_then(resolve_cli) else {
        return ResumeOutcome {
            ok: false,
            command: String::new(),
            error: Some(cli_not_found_error(meta.agent, bin.unwrap_or("?"))),
        };
    };
    let cwd_ok = !meta.project_path.is_empty() && Path::new(&meta.project_path).is_dir();
    let cwd = cwd_ok.then(|| meta.project_path.as_str());
    // 按用户选的宿主取方言:command 既是成功 toast 的展示面,也是失败时
    // 塞进剪贴板的那条,必须与真正跑的一致(Windows 的 cmd 宿主方言不同)
    let command = match compose_command(term, &cli, &args, cwd, env) {
        Ok(command) => command,
        Err(e) => {
            // An unsafe command must never become the manual/clipboard fallback.
            return ResumeOutcome {
                ok: false,
                command: String::new(),
                error: Some(format!("Cannot resume: {e}")),
            };
        }
    };
    if requires_cwd && !cwd_ok {
        let hint = clipboard_fallback(&command);
        return ResumeOutcome {
            ok: false,
            command,
            error: Some(format!(
                "Project directory no longer exists: {}. {hint}",
                meta.project_path
            )),
        };
    }

    // 起终端:POSIX 直接投喂拼好的 command;Windows 的 launch_shell 另收
    // 结构化件供 wt 拆分工作目录与调用段;其余宿主复用各自方言的 command。
    #[cfg(not(target_os = "windows"))]
    let result = platform::launch_shell(term, &command);
    #[cfg(target_os = "windows")]
    let result = platform::launch_shell(term, &cli, &args, cwd, env, &command);
    match result {
        Ok(()) => ResumeOutcome {
            ok: true,
            command,
            error: None,
        },
        Err(e) => {
            let hint = clipboard_fallback(&command);
            ResumeOutcome {
                ok: false,
                command,
                error: Some(format!("Couldn't open terminal ({e}). {hint}")),
            }
        }
    }
}

/// 失败兜底通知的后半句:剪贴板写成了才说 copied(Linux 可能三个剪贴板
/// 工具都不在),没写成把命令本体给出来——error 是失败通知唯一展示面
/// (workbench 只渲染 error 文案),命令不能只活在 ResumeOutcome.command 里
fn clipboard_fallback(command: &str) -> String {
    if platform::copy_to_clipboard(command) {
        "Command copied to clipboard — paste to run.".to_string()
    } else {
        format!("Run manually: {command}")
    }
}

/// Reject locations for which the OS backend cannot safely recycle files.
pub(crate) fn validate_trash_path(path: &Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    return super::windows_fs::ensure_recyclable(path);
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// 删除会话文件到系统回收站(可恢复)。虚拟路径 `<db>#<id>` 与已消失的
/// 文件在此过滤(不变量 3:SQLite 型只 tombstone),平台原语只收真实路径。
/// 返回真被移进回收站的那些路径(一个都没有 = 全是库存型会话,只是从 Wake 隐藏)。
/// 部分失败语义:平台实现可能删到一半报错(macOS 逐文件、Linux/Windows
/// 批量),调用方按"整批可疑"处理即可——已进回收站的文件可恢复,无害。
pub fn trash_paths(paths: &[String]) -> anyhow::Result<Vec<String>> {
    let existing: Vec<&str> = paths
        .iter()
        .map(|s| s.as_str())
        .filter(|p| Path::new(p).exists())
        .collect();
    // Preflight the entire batch before moving anything, including callers
    // outside the cleanup page. Never fall back to permanent deletion.
    for path in &existing {
        validate_trash_path(Path::new(path))?;
    }
    if !existing.is_empty() {
        platform::trash_existing(&existing)?;
    }
    Ok(existing.into_iter().map(String::from).collect())
}

/// Open the system trash for the user to inspect the reviewed batch. Never
/// empty it here: it can contain unrelated files.
pub fn open_trash() {
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        platform::open_dir(&home.join(".Trash").to_string_lossy());
    }
    #[cfg(target_os = "linux")]
    platform::open_dir("trash:///");
    #[cfg(target_os = "windows")]
    platform::open_dir("shell:RecycleBinFolder");
}

/// 致命错误提示。GPUI 窗口还没起来时这是唯一能让用户看见的通道,
/// 否则应用就是无提示秒退;stderr 始终先落一份。
pub fn show_fatal_alert(message: &str) {
    eprintln!("[wake] fatal: {message}");
    platform::alert_dialog(message);
}

/// 在文件管理器里打开这个位置:目录直接进入,文件则退回在父目录中选中它
/// ——SQLite 型的数据源是库文件,直接交给 opener 会把它丢给默认应用打开
pub fn open_in_file_manager(path: &str) {
    if Path::new(path).is_dir() {
        platform::open_dir(path);
    } else {
        reveal_in_file_manager(path);
    }
}

/// 选中文件。调用点都是 UI 线程的 on_click,而平台原语可能长阻塞
/// (Linux 的 D-Bus ShowItems 会等文件管理器 activation 冷启)——统一
/// 甩给短命线程,UI 零等待。
pub fn reveal_in_file_manager(path: &str) {
    let real = crate::adapters::sqlite_ro::strip_virtual_path(path).to_string();
    std::thread::spawn(move || platform::reveal_path(&real));
}

/// 起子进程并**收尸**,spawn 失败上抛。`status()` 不能用:把调用线程阻塞
/// 到进程结束(文件管理器冷启上百毫秒);裸 `spawn()` 丢掉 Child 也不行:
/// Unix 上 Child 的 Drop 不 wait,实测点几次就攒几个 `<defunct>`,直到
/// Wake 退出才回收。故 spawn 后交给一个短命线程 wait。Windows 无僵尸进程
/// 概念,但 wait 同样及时归还进程句柄,三端共用。
fn spawn_and_reap(mut cmd: Command) -> std::io::Result<()> {
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{cli_not_found_error, resolve_clis_with};
    use crate::models::AgentId;
    use crate::remote::RemoteOs;
    use std::cell::Cell;
    use std::collections::HashMap;

    #[test]
    fn cli_cache_reprobes_misses() {
        let mut cache = HashMap::new();
        let probes = Cell::new(0);

        for _ in 0..2 {
            let resolved = resolve_clis_with(&mut cache, &["omp"], |_| {
                probes.set(probes.get() + 1);
                HashMap::new()
            });
            assert_eq!(resolved.get("omp"), Some(&None));
        }

        assert_eq!(probes.get(), 2);
        assert!(cache.is_empty());
    }

    #[test]
    fn cli_cache_reuses_hits() {
        let mut cache = HashMap::new();
        let first = resolve_clis_with(&mut cache, &["omp"], |_| {
            HashMap::from([("omp".to_string(), "/opt/bin/omp".to_string())])
        });
        let probes = Cell::new(0);

        let second = resolve_clis_with(&mut cache, &["omp"], |_| {
            probes.set(probes.get() + 1);
            HashMap::new()
        });

        assert_eq!(
            first.get("omp").and_then(Option::as_deref),
            Some("/opt/bin/omp")
        );
        assert_eq!(second, first);
        assert_eq!(probes.get(), 0);
    }

    #[test]
    fn cli_not_found_error_names_agent_and_cli() {
        assert_eq!(
            cli_not_found_error(AgentId::Omp, "omp"),
            "Agent CLI `omp` for Oh My Pi was not found on PATH — is it installed and available to Wake?"
        );
    }

    #[test]
    fn cli_not_found_error_keeps_session_specific_cli() {
        assert_eq!(
            cli_not_found_error(AgentId::Opencode, "opencode2"),
            "Agent CLI `opencode2` for OpenCode was not found on PATH — is it installed and available to Wake?"
        );
    }

    fn remote_meta(agent: AgentId, id: &str, cwd: &str) -> crate::models::SessionMeta {
        crate::models::SessionMeta {
            key: format!("{}:devbox:{id}", agent.as_str()),
            id: id.into(),
            host: "devbox".into(),
            agent,
            title: String::new(),
            project_path: cwd.into(),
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
        }
    }

    #[test]
    fn resume_id_grammar_and_length_boundaries() {
        for id in [
            "a",
            "0",
            "ses_A1.b-2",
            "01937a56-3a2c-43af-af68-a8d4e00d60ed",
        ] {
            assert!(super::is_resume_id(id), "{id:?}");
        }
        assert!(super::is_resume_id(&"a".repeat(200)));
        assert!(!super::is_resume_id(&"a".repeat(201)));
        for id in [
            "", "-", "_abc", ".abc", "a b", "a/b", "a\\b", "a:b", "é", "a\0b",
        ] {
            assert!(!super::is_resume_id(id), "{id:?}");
        }
    }

    #[test]
    fn unsafe_ids_never_reach_resume_targets_or_commands() {
        use super::{ResumeTarget, TerminalApp};
        #[cfg(target_os = "macos")]
        let terminals = [
            TerminalApp::Terminal,
            TerminalApp::Kooky,
            TerminalApp::ClaudeDesktop,
            TerminalApp::CodexDesktop,
            TerminalApp::AlmaDesktop,
        ];
        #[cfg(target_os = "linux")]
        let terminals = [TerminalApp::GnomeTerminal];
        #[cfg(target_os = "windows")]
        let terminals = [TerminalApp::Cmd, TerminalApp::WindowsPowershell];

        for agent in AgentId::ALL {
            for id in [
                "--dangerously-skip-permissions",
                "--mcp-config=evil.json",
                "-x",
                r#"x" & echo BREAKOUT_MARKER & rem"#,
                "%COMSPEC%",
                "a\nb",
                "a\rb",
                "",
            ] {
                let mut meta = remote_meta(agent, id, "");
                assert!(super::resume_args(&meta).is_none(), "{agent:?}: {id:?}");
                assert!(super::resume_targets(&[], &meta).is_empty());
                assert!(super::ssh_resume_command(&meta, RemoteOs::Posix).is_none());
                let copied =
                    super::resume_target(&[], &meta, ResumeTarget::CopySshCommand, RemoteOs::Posix);
                assert!(!copied.ok);
                assert!(copied.command.is_empty());
                assert!(copied.error.unwrap().contains("invalid session id"));

                meta.host.clear();
                assert!(super::resume_targets(&[], &meta).is_empty());
                for term in terminals {
                    let outcome = super::resume_session_in(&meta, term, &[]);
                    assert!(!outcome.ok);
                    assert!(outcome.command.is_empty());
                    assert!(outcome.error.unwrap().contains("invalid session id"));
                }
            }
        }
    }

    #[test]
    fn valid_resume_ids_preserve_agent_arguments() {
        let id = "a0_B.c-123";
        for (agent, expected, requires_cwd) in [
            (AgentId::ClaudeCode, vec!["--resume", id], true),
            (AgentId::Codex, vec!["resume", id], false),
            (AgentId::Qoder, vec!["--resume", id], true),
            (AgentId::Copilot, vec!["--resume=a0_B.c-123"], false),
            (AgentId::Cursor, vec!["--resume", id], false),
            (AgentId::Opencode, vec!["--session", id], false),
            (AgentId::Pi, vec!["--session", id], false),
            (AgentId::Omp, vec!["--resume", id], false),
            (AgentId::Grok, vec!["--resume", id], false),
            (AgentId::Kimi, vec!["--session", id], false),
            (
                AgentId::Antigravity,
                vec!["--conversation=a0_B.c-123"],
                false,
            ),
            (AgentId::Dsh, vec!["@deepseek-ai/dsh", "web"], true),
            (
                AgentId::Hermes,
                vec!["--profile", "default", "--resume", id],
                false,
            ),
            (AgentId::Codebuddy, vec!["--resume", id], true),
            (AgentId::Devin, vec!["--resume", id], true),
            (AgentId::Kilo, vec!["--session", id], true),
            (AgentId::MimoCode, vec!["--session", id], true),
            (AgentId::Droid, vec!["--resume", id], true),
            (AgentId::Kiro, vec!["chat", "--resume-id", id], true),
        ] {
            let meta = remote_meta(agent, id, "");
            let (args, cwd) = super::resume_args(&meta).unwrap();
            assert_eq!(args, expected, "{agent:?}");
            assert_eq!(cwd, requires_cwd, "{agent:?}");
            assert_eq!(
                super::resume_targets(&[], &meta),
                vec![super::ResumeTarget::CopySshCommand]
            );
            assert!(super::ssh_resume_command(&meta, RemoteOs::Posix).is_some());
        }
    }

    /// Kilo 旧版扩展的任务没有 CLI 续得上(新版 `kilo --session` 只认 kilo.db 里的
    /// 会话);胜出副本是 kilo.db 那份时照常给
    #[test]
    fn kilo_legacy_tasks_have_no_resume() {
        let mut meta = remote_meta(
            AgentId::Kilo,
            "ses_migrated_0123456789abcdef0123456789",
            "/w",
        );
        meta.file_path =
            "/h/.vscode-server/data/User/globalStorage/kilocode.kilo-code/tasks/t1/api_conversation_history.json"
                .into();
        assert!(super::resume_args(&meta).is_none());
        assert!(super::resume_targets(&[], &meta).is_empty());
        meta.file_path =
            "/h/.local/share/kilo/kilo.db#ses_migrated_0123456789abcdef0123456789".into();
        assert!(super::resume_args(&meta).is_some());
    }

    #[test]
    fn ssh_resume_command_quotes_nested_layers() {
        let meta = remote_meta(AgentId::Codex, "abc-123", "/home/dev/my project");
        let cmd = super::ssh_resume_command(&meta, RemoteOs::Posix).unwrap();
        // 三层:本地 shell 剥一层给 ssh,远端登录 shell 剥一层给 exec 的
        // $SHELL -lic,再剥一层才是 cd && codex;每层的单引号都以 '\'' 逐级转义
        assert_eq!(
            cmd,
            r"ssh -t devbox 'exec $SHELL -lic '\''cd '\''\'\'''\''/home/dev/my project'\''\'\'''\'' && codex resume abc-123'\'''"
        );
    }

    /// 真拿 sh 逐层剥引号:每一层都是合法 POSIX,最里层就是 cd && resume,
    /// 且 `$SHELL` 一路以字面量穿到远端才展开
    #[cfg(unix)]
    #[test]
    fn ssh_resume_command_unquotes_layer_by_layer() {
        fn unquote(shell_words: &str) -> String {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("printf '%s' {shell_words}"))
                .output()
                .expect("sh");
            String::from_utf8(out.stdout).unwrap()
        }
        let meta = remote_meta(AgentId::Codex, "abc-123", "/home/dev/my project");
        let cmd = super::ssh_resume_command(&meta, RemoteOs::Posix).unwrap();
        let remote = unquote(cmd.strip_prefix("ssh -t devbox ").unwrap());
        let inner = unquote(remote.strip_prefix("exec $SHELL -lic ").unwrap());
        assert_eq!(inner, "cd '/home/dev/my project' && codex resume abc-123");
    }

    /// 恢复要带的环境变量(#83)写在 cd 之后、命令之前,值按 POSIX 规则 quote
    /// (sh_quote 过 sh 的往返见 ssh_resume_command_unquotes_layer_by_layer)
    #[test]
    fn resume_env_goes_between_cd_and_the_cli() {
        assert_eq!(
            super::sh_command_line(
                "/opt/bin/codex",
                &["resume".into(), "abc-123".into()],
                Some("/w/my project"),
                &[("CODEX_HOME", "/Users/o'neil/.codex api".into())],
            ),
            r"cd '/w/my project' && CODEX_HOME='/Users/o'\''neil/.codex api' /opt/bin/codex resume abc-123"
        );
    }

    /// 要带环境变量的会话(#83)不列两家桌面版——它们只在自己的数据目录里找会话——直接
    /// 点名也不打开:resume_session_in 只开这条会话列得出的目标
    #[cfg(target_os = "macos")]
    #[test]
    fn sessions_that_need_an_environment_skip_the_desktop_apps() {
        use super::TerminalApp;
        let env = [("CODEX_HOME", "/Users/me/.codex-api".to_string())];
        for (agent, app) in [
            (AgentId::Codex, TerminalApp::CodexDesktop),
            (AgentId::ClaudeCode, TerminalApp::ClaudeDesktop),
        ] {
            assert!(
                !super::terminals_for(agent, &env).contains(&app),
                "{agent:?}"
            );
            let mut meta = remote_meta(agent, "01937a56-3a2c-43af-af68-a8d4e00d60ed", "");
            meta.host.clear();
            let outcome = super::resume_session_in(&meta, app, &env);
            assert!(!outcome.ok, "{agent:?}");
            assert!(outcome.command.is_empty(), "must not send a link");
        }
    }

    #[test]
    fn ssh_resume_command_variants() {
        // 无 cwd:落 ssh 默认 home,不产出空 cd
        let meta = remote_meta(AgentId::ClaudeCode, "u-1", "");
        assert_eq!(
            super::ssh_resume_command(&meta, RemoteOs::Posix).unwrap(),
            r"ssh -t devbox 'exec $SHELL -lic '\''claude --resume u-1'\'''"
        );
        // opencode2 会话换二进制,与本地 resume 同一分流
        let mut meta = remote_meta(AgentId::Opencode, "s1", "/w");
        meta.source = Some("opencode2".into());
        assert_eq!(
            super::ssh_resume_command(&meta, RemoteOs::Posix).unwrap(),
            r"ssh -t devbox 'exec $SHELL -lic '\''cd /w && opencode2 --session s1'\'''"
        );
        // 本地会话不产出 ssh 命令
        let mut meta = remote_meta(AgentId::Codex, "abc", "/w");
        meta.host = String::new();
        assert!(super::ssh_resume_command(&meta, RemoteOs::Posix).is_none());
    }

    /// Windows 远端:内层是 PowerShell 方言(Set-Location -LiteralPath + & 调用),
    /// 路径与参数单引号包裹、`'` 写作 `''`;外层仍是 sh_quote,本地 shell 剥一层
    /// 之后就是原样的 powershell 命令,交给远端默认 shell(cmd / PowerShell)
    #[test]
    fn ssh_resume_command_windows_uses_powershell() {
        let meta = remote_meta(AgentId::Codex, "abc-123", r"C:\Users\dev\my project");
        let cmd = super::ssh_resume_command(&meta, RemoteOs::Windows).unwrap();
        assert_eq!(
            cmd,
            r#"ssh -t devbox 'powershell -NoProfile -Command "Set-Location -LiteralPath '\''C:\Users\dev\my project'\''; & '\''codex'\'' '\''resume'\'' '\''abc-123'\''"'"#
        );
        // 无 cwd:不产出 Set-Location
        let meta = remote_meta(AgentId::ClaudeCode, "u-1", "");
        assert_eq!(
            super::ssh_resume_command(&meta, RemoteOs::Windows).unwrap(),
            r#"ssh -t devbox 'powershell -NoProfile -Command "& '\''claude'\'' '\''--resume'\'' '\''u-1'\''"'"#
        );
        // 路径里的单引号按 PowerShell 规则写成 ''(看内层命令:外层还套着
        // sh_quote,单引号会被再转义一层)
        let remote = super::windows_resume_command(
            "codex",
            &["resume".into(), "abc-123".into()],
            Some(r"C:\Users\o'neil\proj"),
        );
        assert!(
            remote.contains(r"C:\Users\o''neil\proj"),
            "single quote must be doubled for PowerShell: {remote}"
        );
    }

    /// Windows 命令经本地 sh 剥一层外层引号后,应与 `windows_resume_command`
    /// 生成的 PowerShell 命令逐字相同
    #[cfg(unix)]
    #[test]
    fn ssh_resume_command_windows_unquotes_outer_layer() {
        let meta = remote_meta(AgentId::Codex, "abc-123", r"C:\Users\dev\my project");
        let cmd = super::ssh_resume_command(&meta, RemoteOs::Windows).unwrap();
        let remote = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "printf '%s' {}",
                cmd.strip_prefix("ssh -t devbox ").unwrap()
            ))
            .output()
            .expect("sh");
        assert_eq!(
            String::from_utf8(remote.stdout).unwrap(),
            r#"powershell -NoProfile -Command "Set-Location -LiteralPath 'C:\Users\dev\my project'; & 'codex' 'resume' 'abc-123'""#
        );
    }
}
