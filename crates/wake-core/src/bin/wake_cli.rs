//! wake-cli:从终端查 Wake 的会话索引(查询只读;`index` / `refresh` 写它)。
//!
//!   wake-cli search QUERY [OPTIONS]   全文搜索
//!   wake-cli sessions [OPTIONS]       最近的会话
//!   wake-cli show KEY [OPTIONS]       读一份转录
//!   wake-cli projects [OPTIONS]       有会话历史的项目
//!   wake-cli setup                    路径、进 PATH、给 agent 的说明
//!   wake-cli index                    库不存在时建一次(见 scanner::build_index)
//!   wake-cli refresh                  库已在、Wake 没开时增量刷一轮(见 scanner::refresh_index)
//!   wake-cli context                  当前目录所在项目最近的会话,给 SessionStart 钩子
//!   wake-cli wrapped [--style NAME]   这一年的总结画成一张图,存进当前目录(见 wrapped.rs)
//!   wake-cli --version | --help
//!
//! 输出就是 MCP 工具那份文本、一字不改(tests/cli.rs 逐字节卡),所以 docs 与
//! 将来的 Skill 只需描述一份格式。解析在 `wake_core::cli`,这里只做 I/O 与退
//! 出码。查询一律只读打开索引(工具走 `mcp::open_index`;`setup` / `context` 不读会话
//! 文件,直接 `Store::open_read_only`、不建 roster),**绝不 open_or_rebuild**;
//! 写库的只有 `index` 与 `refresh` 两个子命令,都先拿 `db::IndexLock`——规矩与
//! 理由在 `scanner::build_index` / `refresh_index`,别在这里复述或放宽。`wrapped` 在没有
//! 索引的机器上建的是临时目录里的一份,用完就删(见 temp_index.rs)。
//!
//! **结果不许走 println!**:Rust 忽略 SIGPIPE,`wake-cli show K | head` 会让
//! println! panic 成 101。所有输出统一经 cli::emit,BrokenPipe 由 write 收场。
use std::io::{self, IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use wake_core::cli::{self, Action, CliError, Report, Stream};
use wake_core::db::{self, LockHolder, Store};
use wake_core::mcp::{self, tools, Usage};
use wake_core::scanner::{self, NullEvents, Outcome, ScanEvents, ScanProgress, Skip};
use wake_core::temp_index::TempIndex;
use wake_core::wrapped::{self, Look, YearReview};

fn main() -> ExitCode {
    // args()(而非 args_os)对非 UTF-8 参数是 panic,退出码 101 —— Linux 上
    // 目录名可以不是 UTF-8,而 `--project "$PWD"` 正是主用法,不能崩
    let argv: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect()
    {
        Ok(v) => v,
        Err(bad) => {
            return write(
                CliError {
                    message: format!("argument is not valid UTF-8: {}", bad.to_string_lossy()),
                    with_usage: false,
                }
                .report(),
            )
        }
    };
    let inv = match cli::parse(&argv) {
        Ok(i) => i,
        Err(e) => return write(e.report()),
    };
    match inv.action {
        Action::Help => write(ok(cli::help())),
        Action::Version => write(ok(format!("wake-cli {}", mcp::SERVER_VERSION))),
        Action::Setup => write(ok(setup(&inv.db))),
        Action::Index => write(index(&db_path(&inv.db))),
        Action::Refresh => write(refresh(&db_path(&inv.db))),
        Action::Context => context(&inv.db),
        Action::Wrapped { look } => wrapped(&inv.db, look),
        Action::Tool { tool, args } => run(&inv.db, tool, &args),
    }
}

fn ok(text: String) -> Report {
    Report {
        stream: Stream::Stdout,
        text,
        code: 0,
    }
}

/// 顺带说一句、不算出错:走 stderr,退出码照旧是 0
fn note(message: String) -> Report {
    Report {
        stream: Stream::Stderr,
        text: format!("wake-cli: {message}"),
        code: 0,
    }
}

/// db 路径只在真要用库时求值:`path_or_default` 落到 default_db_path 时有副
/// 作用(首次会把旧 vibex 库拷过来),--help / --version 不该碰用户的文件系统
fn db_path(db: &Option<PathBuf>) -> PathBuf {
    db::path_or_default(db.as_deref())
}

fn run(db: &Option<PathBuf>, tool: &str, args: &serde_json::Value) -> ExitCode {
    // 只读打开 + 按库配置建 roster,与 wake-mcp 同一条(不变量 8⑥);库不存在
    // 或太老由 open_read_only 给出 "launch Wake once"
    let (store, adapters) = match mcp::open_index(&db_path(db)) {
        Ok(x) => x,
        Err(e) => return write(refuse(e)),
    };
    let cache = tools::TranscriptCache::default();
    write(cli::report(tools::invoke(
        &store, &adapters, &cache, tool, args,
    )))
}

/// 新会话开场的上下文:当前目录(钩子在会话目录里跑)所在项目最近的会话。没有就一个字都
/// 不写、退 0——钩子的输出原样进 agent 的上下文,连空行都是噪音。缺库、读不出照常走诊断
/// 出口,钩子那头自己吞掉
fn context(db: &Option<PathBuf>) -> ExitCode {
    // 只在被要求时使用(#64):新会话开场什么都不加,与 wake-mcp 同一个开关、同一个判法。钩子把
    // stderr 丢掉,这句只有在终端里自己跑的人看得见
    if Usage::from_env() == Usage::OnRequest {
        return write(note(format!(
            "{} is on, so new sessions get no context until you ask",
            mcp::ON_REQUEST_ENV
        )));
    }
    let dir = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => return write(refuse(format!("cannot read the current directory: {e}"))),
    };
    // 只读索引(会话行与消息单元)、不读会话文件,不必把 roster 建起来(与 setup 同理);库不存在或
    // 太老由 open_read_only 给出 "launch Wake once"。哪天要读会话文件了,改回 open_index
    let store = match Store::open_read_only(&db_path(db)) {
        Ok(store) => store,
        Err(e) => return write(refuse(format!("{e:#}"))),
    };
    match tools::session_start_context(&store, &dir).transpose() {
        None => ExitCode::SUCCESS,
        Some(result) => write(cli::report(result)),
    }
}

/// 这一年的总结画成一张图,存进当前目录(文件名是 `wrapped::file_name`;同名的覆盖——就是上次画的
/// 那张);1 月画去年。补 Claude Code 的输入历史要知道它的 home,所以建 roster(同 `run`)。图上是
/// 英文(wake-core 不做 i18n),界面语言在 app 里。
///
/// 没装过 Wake 的人也能跑:默认位置上没有索引就在临时目录里现建一份(`TempIndex`),数完就删、图还
/// 没画它已经不在了。`--db` 点名的库不在照旧报错——那是路径写错了,不是没有索引
fn wrapped(db: &Option<PathBuf>, asked: Option<Look>) -> ExitCode {
    let today = chrono::Local::now().date_naive();
    let year = wrapped::default_year(today);
    let review = if db.is_none() && db::no_default_index() {
        TempIndex::build(progress_events(&READING))
            .and_then(|index| index.year_review(year, today))
            .and_then(|review| {
                // 刚把整台机器找了一遍,什么都没有:别给一张全是 0 的图。只有 agent 自己跑的活
                // (定时任务、子代理)时会话与提问都是 0、token 不是,那张图有索引时画得出来
                let empty = review.sessions == 0 && review.prompts == 0 && review.tokens == 0;
                anyhow::ensure!(
                    !empty,
                    "found no coding agent sessions from {year} on this computer"
                );
                Ok(review)
            })
    } else {
        match mcp::open_index(&db_path(db)) {
            Ok((store, adapters)) => wrapped::year_review(&store, &adapters, year, today),
            Err(e) => return write(refuse(e)),
        }
    };
    let saved = review.and_then(|review| save_year(&review, asked));
    write(cli::report(saved.map_err(Into::into)))
}

/// `wrapped` 的后一半:出图、存下来,返回说图在哪的那一句
fn save_year(review: &YearReview, asked: Option<Look>) -> anyhow::Result<String> {
    use wake_core::text::{plural, thousands};
    let (year, sessions, days) = (review.year, review.sessions, review.active_days());
    let look = review.look(asked.unwrap_or_default());
    let png = look.render(review, &wrapped::English, look.size().0)?;
    let path = std::env::current_dir()?.join(wrapped::file_name(year, look));
    save_beside(&path, &png)?;
    if let Some(asked) = asked.filter(|asked| *asked != look) {
        let _ = write(note(format!(
            "{} needs {} active days and your {year} has {days}, so this is {}",
            asked.slug(),
            wrapped::POSTER_MIN_DAYS,
            look.slug()
        )));
    }
    Ok(format!(
        "Saved your {year} to {} ({} session{} across {} day{}).",
        path.display(),
        thousands(sessions),
        plural(sessions),
        thousands(days),
        plural(days),
    ))
}

/// 先写进旁边一个新建的临时文件再改名成 `path`:画到一半被打断不留半张图。临时文件独占创建
/// (`create_new`,同 Warp 的启动配置):同名的文件或链接已经在了就换个名字,不会截断它、也不会
/// 顺着链接写到别处;写或改名失败就删掉它,不留下一张完整的图在临时名下
fn save_beside(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let pid = std::process::id();
    for n in 0..100u32 {
        let partial = path.with_extension(format!("png.{pid}-{n}.partial"));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let written = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                drop(file);
                std::fs::rename(&partial, path)
            });
        if written.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        return written;
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("no free temporary name next to {}", path.display()),
    ))
}

/// 建一次索引,然后说一句人话。建不建、凭什么敢建全在 `scanner::build_index`,
/// 这里只剩措辞。场景是"装了 Wake 但从没启动过":skill 让 agent 跑这一条自救
fn index(path: &Path) -> Report {
    match scanner::build_index(path, progress_events(&INDEXING)) {
        Ok(Outcome::Done(tally)) => cli::report(Ok(format!(
            "Indexed {tally} into {}.\n\
             Launch Wake to keep it current — it watches the agents' files while it runs. \
             With the app closed, `wake-cli refresh` brings the index up to date.",
            path.display()
        ))),
        Ok(Outcome::Skipped(skip)) => skipped(path, skip),
        Ok(Outcome::Busy(holder)) => cli::report(Ok(busy_text(&holder))),
        Err(e) => cli::report(Err(e.into())),
    }
}

/// 增量刷一轮已有的索引,然后说一句人话。刷不刷、凭什么敢刷全在 `scanner::refresh_index`
fn refresh(path: &Path) -> Report {
    match scanner::refresh_index(path, progress_events(&INDEXING)) {
        Ok(Outcome::Done(tally)) => cli::report(Ok(format!(
            "Refreshed the index at {}: {tally}.",
            path.display()
        ))),
        Ok(Outcome::Skipped(skip)) => skipped(path, skip),
        Ok(Outcome::Busy(holder)) => cli::report(Ok(busy_text(&holder))),
        Err(e) => cli::report(Err(e.into())),
    }
}

/// 没干活的缘由翻成人话:库已在是正常收场(退 0);其余三种都是 `--db` 拿错了路径——与
/// 查询命令的缺库同款,退 2。"跑起来了然后失败"的那类(退 1)全在 `cli::report`
fn skipped(path: &Path, skip: Skip) -> Report {
    match skip {
        Skip::Exists => cli::report(Ok(format!(
            "An index already exists at {}. Launch Wake to update or rebuild it, \
             or run `wake-cli refresh` while Wake is closed.",
            path.display()
        ))),
        Skip::Missing => refuse(format!(
            "{}, or run `wake-cli index`",
            db::missing_index(path)
        )),
        Skip::NotAnIndex => refuse(format!(
            "{} is not a Wake index — pass Wake's own database (`wake-cli setup` prints its path)",
            path.display()
        )),
        Skip::MirrorsElsewhere => refuse(format!(
            "{} is not the path Wake opens this index at — its remote-host mirrors are not next \
             to it; run refresh on the path `wake-cli setup` prints",
            path.display()
        )),
    }
}

/// 拿错了库的诊断:stderr、`wake-cli: ` 前缀、退 2——与 argv 错同一条出口
/// (`CliError::report`),别在这里手拼 Report;`cli::report` 那张表里的 2 是"值不对",不走它
fn refuse(message: String) -> Report {
    CliError {
        message,
        with_usage: false,
    }
    .report()
}

/// 索引被别的进程持有时说的话:GUI 不会中途让出,直说它在跑;另一个 wake-cli
/// 几秒就完,点名让人看得出是谁
fn busy_text(holder: &LockHolder) -> String {
    if holder.app {
        "Wake is running and keeps the index current itself; nothing to do.".to_string()
    } else {
        format!("Another process is writing the index right now ({holder}); nothing to do.")
    }
}

/// 进度只给终端看:扫描要几秒到几十秒,没有反馈像卡死;管道与 agent 调用时
/// stderr 保持安静(它是诊断通道,tests/cli.rs 也这么断言)
fn progress_events(line: &'static TtyProgress) -> &'static dyn ScanEvents {
    if io::stderr().is_terminal() {
        line
    } else {
        &NullEvents
    }
}

/// 终端上的进度:格式在 `cli::progress_line` / `reading_line`(有单测),这里只负责"写到 stderr"。写失败一律忽略——进度条不是结果;stderr 无缓冲,不需要 flush
struct TtyProgress(fn(&ScanProgress, &mut dyn Write) -> io::Result<()>);

static INDEXING: TtyProgress = TtyProgress(cli::progress_line);
static READING: TtyProgress = TtyProgress(cli::reading_line);

impl ScanEvents for TtyProgress {
    fn on_progress(&self, p: &ScanProgress) {
        let _ = (self.0)(p, &mut io::stderr().lock());
    }
    fn on_sessions_changed(&self) {}
}

fn setup(db: &Option<PathBuf>) -> String {
    let cli_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("wake-cli"));
    // sibling_named 取的就是 current_exe 同级目录,从 wake-cli 调恰好对
    let mcp_bin = mcp::sibling_file("wake-mcp");
    let path = db_path(db);
    // 只探库,不必为一行提示把整份 roster 建起来
    let db_error = Store::open_read_only(&path).err().map(|e| format!("{e:#}"));
    cli::setup_text(&cli::SetupFacts {
        cli_bin: &cli_bin,
        mcp_bin: mcp_bin.as_deref(),
        db: &path,
        db_error,
    })
}

/// 唯一的输出出口。下游关掉管道(`wake-cli search x | head`)是正常收场,保持
/// 原本的退出码;stderr 也可能被关,同理别 panic
fn write(r: Report) -> ExitCode {
    let res = match r.stream {
        Stream::Stdout => cli::emit(&r.text, &mut io::stdout().lock()),
        Stream::Stderr => cli::emit(&r.text, &mut io::stderr().lock()),
    };
    match res {
        Ok(()) => ExitCode::from(r.code),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::from(r.code),
        Err(e) => {
            let _ = writeln!(io::stderr(), "wake-cli: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_never_writes_through_whatever_is_already_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wake-2026.png");
        // 第一个临时名上已经有个文件:不截断它,换下一个名字
        let taken = path.with_extension(format!("png.{}-0.partial", std::process::id()));
        std::fs::write(&taken, b"someone else's").unwrap();
        save_beside(&path, b"picture").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"picture");
        assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's");
        // 同名的旧图照常覆盖
        save_beside(&path, b"newer").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"newer");
    }

    #[test]
    fn a_failed_save_leaves_no_picture_behind() {
        let dir = tempfile::tempdir().unwrap();
        // 目标是个非空目录,改名必定失败
        let path = dir.path().join("wake-2026.png");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), b"x").unwrap();
        assert!(save_beside(&path, b"picture").is_err());
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("wake-2026.png")]);
    }
}
