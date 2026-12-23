//! Claude Code 清理期限的提醒(issue #80):哪些会话算快到期。fixture 全合成,在各自的临时目录里搭

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use wake_core::db::Store;
use wake_core::retention::{report_in, DesktopMemo, Policy, Report};

/// 测试里的"现在"(2025-06-15 前后;文件的修改时间都往回推)
const NOW: i64 = 1_750_000_000_000;
const DAY: i64 = 86_400_000;

const CLI: &str =
    r#"{"type":"user","uuid":"u1","entrypoint":"cli","message":{"role":"user","content":"hi"}}"#;
const DESKTOP: &str = r#"{"type":"user","uuid":"u2","entrypoint":"claude-desktop","message":{"role":"user","content":"hi"}}"#;
/// 桌面端转录开头那种不带入口的记录
const BARE: &str = r#"{"type":"queue-operation","operation":"enqueue"}"#;

struct Bed {
    _dir: tempfile::TempDir,
    home: PathBuf,
    store: Store,
    memo: DesktopMemo,
}

impl Bed {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".claude");
        fs::create_dir_all(home.join("projects")).unwrap();
        let store = Store::open(&dir.path().join("index.db")).unwrap();
        Self {
            _dir: dir,
            home,
            store,
            memo: DesktopMemo::default(),
        }
    }

    fn settings(&self, json: &str) {
        fs::write(self.home.join("settings.json"), json).unwrap();
    }

    /// 写一个文件并入库:修改时间是 `age_days` 天前,库里记的修改时间与来源由调用方给
    fn file(&self, path: &Path, lines: &[&str], age_days: i64, source: Option<&str>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, lines.join("\n") + "\n").unwrap();
        let mtime = NOW - age_days * DAY;
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(mtime as u64))
            .unwrap();
        self.index(path, mtime, source);
    }

    fn index(&self, path: &Path, mtime: i64, source: Option<&str>) {
        let id = path.file_stem().unwrap().to_str().unwrap();
        let meta = wake_core::models::SessionMeta {
            file_path: path.to_string_lossy().into_owned(),
            source: source.map(str::to_string),
            ..common::meta(&format!("claude-code:{id}"), id)
        };
        self.store.write_meta_only(&[(meta, mtime)]).unwrap();
    }

    /// 默认根下项目目录里的一份转录
    fn session(&self, id: &str, lines: &[&str], age_days: i64, source: Option<&str>) {
        let path = self.home.join("projects/-proj").join(format!("{id}.jsonl"));
        self.file(&path, lines, age_days, source);
    }

    fn report(&self, managed: &[PathBuf]) -> Option<Report> {
        let policy = Policy::read(&self.home, managed)?;
        Some(report_in(&self.store, &self.home, &policy, &self.memo, NOW).unwrap())
    }

    /// 到期的那几条的 id,按到期先后
    fn due(&self) -> Vec<String> {
        let report = self.report(&[]).expect("a usable policy");
        dated(&report)
            .into_iter()
            .map(|(id, _)| id.to_string())
            .collect()
    }
}

/// 到期的那几条:(id, 最早什么时候可能被删),按到期先后
fn dated(report: &Report) -> Vec<(&str, i64)> {
    report
        .due
        .iter()
        .map(|due| (due.title.as_str(), due.due_at))
        .collect()
}

#[test]
fn default_period_without_a_settings_file() {
    let bed = Bed::new();
    bed.session("overdue", &[CLI], 40, Some("CLI"));
    bed.session("soon", &[CLI], 25, Some("CLI"));
    bed.session("fresh", &[CLI], 10, Some("CLI"));
    let report = bed.report(&[]).unwrap();
    assert_eq!(report.policy.days, 30);
    // 最早到期的在前;到期日 = 文件的修改时间 + 30 天
    assert_eq!(
        dated(&report),
        [("overdue", NOW - 10 * DAY), ("soon", NOW + 5 * DAY)],
        "40 天没动的已经过期,25 天的 5 天后到期,10 天的不在 7 天窗口里"
    );
}

#[test]
fn custom_period_from_user_settings() {
    let bed = Bed::new();
    bed.settings(r#"{"cleanupPeriodDays": 60, "model": "opus"}"#);
    bed.session("soon", &[CLI], 58, Some("CLI"));
    bed.session("fresh", &[CLI], 40, Some("CLI"));
    assert_eq!(bed.report(&[]).unwrap().policy.days, 60);
    assert_eq!(bed.due(), ["soon"]);
}

#[test]
fn unusable_settings_mean_no_report() {
    // Claude Code 自己在这些情况下暂停清理:文件不是 JSON 对象,或值不是不小于 1 的整数
    for broken in [
        "{",
        "[]",
        r#"{"cleanupPeriodDays": 0}"#,
        r#"{"cleanupPeriodDays": -3}"#,
        r#"{"cleanupPeriodDays": "30"}"#,
        r#"{"cleanupPeriodDays": 1.5}"#,
        r#"{"desktopSessionCleanupPeriodDays": -1}"#,
    ] {
        let bed = Bed::new();
        bed.settings(broken);
        bed.session("old", &[CLI], 90, Some("CLI"));
        assert_eq!(bed.report(&[]), None, "{broken}");
    }
    // managed 设置读不出也一样:它可能给了一个看不到的期限
    let bed = Bed::new();
    let managed = bed.home.join("managed-settings.json");
    fs::write(&managed, "not json").unwrap();
    bed.session("old", &[CLI], 90, Some("CLI"));
    assert_eq!(bed.report(&[managed]), None);
}

#[test]
fn desktop_sessions_are_kept() {
    let bed = Bed::new();
    // 桌面端开的:索引里的来源徽章就说明了,不用读文件
    bed.session("desktop", &[BARE, DESKTOP], 90, Some("Desktop"));
    // 桌面会话里继承来的入口,徽章记成 SDK:第一个入口的原值是桌面端就保留
    bed.session("inherited", &[BARE, DESKTOP, CLI], 90, Some("SDK"));
    // 命令行开、最后在桌面端续的
    bed.session("cli-then-desktop", &[CLI, DESKTOP], 90, Some("CLI"));
    // 从桌面端会话分出来、在命令行里续的分支:徽章取自己写的行(CLI),文件里第一个入口还是
    // 复制来的桌面端那一行
    bed.session("desktop-branch", &[DESKTOP, CLI], 90, Some("CLI"));
    bed.session("cli", &[CLI, CLI], 90, Some("CLI"));
    // 没挂徽章 = 解析时一个入口都没读到(老版本写的转录):按命令行的算,不再翻文件
    bed.session("unmarked", &[BARE], 90, None);
    assert_eq!(bed.due(), ["cli", "unmarked"]);
}

#[test]
fn last_entrypoint_is_found_behind_a_large_tail() {
    let bed = Bed::new();
    // 最后在桌面端续,之后跟着一行比读尾部的窗口还大的记录(不带入口)
    let big = format!(
        r#"{{"type":"tool-result","text":"{}"}}"#,
        "x".repeat(300 * 1024)
    );
    bed.session(
        "cli-then-desktop",
        &[CLI, DESKTOP, big.as_str()],
        90,
        Some("CLI"),
    );
    assert_eq!(bed.due(), Vec::<String>::new());
}

#[test]
fn desktop_limit_applies_once_both_periods_pass() {
    let bed = Bed::new();
    bed.settings(r#"{"desktopSessionCleanupPeriodDays": 45}"#);
    bed.session("desktop-soon", &[DESKTOP], 40, Some("Desktop"));
    bed.session("desktop-fresh", &[DESKTOP], 31, Some("Desktop"));
    let report = bed.report(&[]).unwrap();
    assert_eq!(report.policy.days, 30);
    assert_eq!(dated(&report), [("desktop-soon", NOW + 5 * DAY)]);

    // 比 cleanupPeriodDays 短的桌面端期限不生效:仍按 30 天
    let bed = Bed::new();
    bed.settings(r#"{"desktopSessionCleanupPeriodDays": 7}"#);
    bed.session("desktop", &[DESKTOP], 20, Some("Desktop"));
    assert_eq!(bed.due(), Vec::<String>::new());
    assert_eq!(
        Policy::read(&bed.home, &[]),
        Some(Policy {
            days: 30,
            desktop_days: Some(30),
            managed: false,
        })
    );
}

#[test]
fn managed_period_wins_and_ends_the_desktop_exemption() {
    let bed = Bed::new();
    bed.settings(r#"{"cleanupPeriodDays": 60}"#);
    let managed = bed.home.join("managed-settings.json");
    fs::write(&managed, r#"{"cleanupPeriodDays": 14}"#).unwrap();
    bed.session("cli", &[CLI], 10, Some("CLI"));
    bed.session("desktop", &[DESKTOP], 12, Some("Desktop"));
    bed.session("fresh", &[CLI], 3, Some("CLI"));
    let report = bed
        .report(&[managed, bed.home.join("missing.json")])
        .unwrap();
    assert_eq!(report.policy.days, 14);
    assert_eq!(
        dated(&report),
        [("desktop", NOW + 2 * DAY), ("cli", NOW + 4 * DAY)]
    );
}

#[test]
fn only_transcripts_in_the_default_root_count() {
    let bed = Bed::new();
    let projects = bed.home.join("projects");
    bed.session("root", &[CLI], 90, Some("CLI"));
    // 子代理的转录随父会话一起删,不单独算
    bed.file(
        &projects.join("-proj/root/subagents/agent-a1.jsonl"),
        &[CLI],
        90,
        Some("CLI"),
    );
    // 别处的拷贝(自定义 location):没有 Claude Code 在清
    bed.file(
        &bed.home.join("backup/-proj/copy.jsonl"),
        &[CLI],
        90,
        Some("CLI"),
    );
    // 库里还记着、磁盘上已经没了
    bed.index(&projects.join("-proj/gone.jsonl"), NOW - 90 * DAY, None);
    // 库里记的修改时间还是旧的,文件刚被碰过:以文件为准
    bed.session("touched", &[CLI], 2, Some("CLI"));
    bed.index(&projects.join("-proj/touched.jsonl"), NOW - 90 * DAY, None);
    assert_eq!(bed.due(), ["root"]);
}

#[test]
fn verdicts_follow_the_file_when_it_changes() {
    let bed = Bed::new();
    bed.session("resumed", &[CLI], 90, Some("CLI"));
    assert_eq!(bed.due(), ["resumed"]);
    // 同一份转录后来在桌面端续过:文件变了,上一次记下的结论不再用
    bed.session("resumed", &[CLI, DESKTOP], 40, Some("CLI"));
    assert_eq!(bed.due(), Vec::<String>::new());
    // 没变的文件第二次问还是同一个答案
    assert_eq!(bed.due(), Vec::<String>::new());
}

#[test]
fn huge_periods_do_not_overflow() {
    // 有人把期限写成一长串 9 当"永不清理":天数乘成毫秒不能溢出成负数
    for forever in ["999999999999", "9223372036854775807", "1e30"] {
        let bed = Bed::new();
        bed.settings(&format!(r#"{{"cleanupPeriodDays": {forever}}}"#));
        bed.session("old", &[CLI], 4000, Some("CLI"));
        assert_eq!(bed.due(), Vec::<String>::new(), "{forever}");
    }
}

#[test]
fn empty_settings_file_means_defaults() {
    // 空文件、只有 BOM 的文件:Claude Code 当成没有设置,照常按 30 天清
    for blank in ["", "  \n", "\u{feff}", "\u{feff}{}"] {
        let bed = Bed::new();
        bed.settings(blank);
        bed.session("old", &[CLI], 90, Some("CLI"));
        assert_eq!(bed.report(&[]).unwrap().policy.days, 30, "{blank:?}");
        assert_eq!(bed.due(), ["old"], "{blank:?}");
    }
}

#[test]
fn one_managed_source_applies() {
    // 服务端下发的排在本地文件前面,且不跨来源拼:本地文件里的桌面端期限不作数
    let bed = Bed::new();
    let server = bed.home.join("remote-settings.json");
    let file = bed.home.join("managed-settings.json");
    fs::write(&server, r#"{"cleanupPeriodDays": 7}"#).unwrap();
    fs::write(
        &file,
        r#"{"cleanupPeriodDays": 90, "desktopSessionCleanupPeriodDays": 400}"#,
    )
    .unwrap();
    let sources = [server.clone(), file.clone()];
    assert_eq!(
        Policy::read(&bed.home, &sources),
        Some(Policy {
            days: 7,
            desktop_days: Some(7),
            managed: true,
        })
    );
    // 服务端的缓存是空对象(没下发任何设置):轮到本地文件
    fs::write(&server, "{}").unwrap();
    assert_eq!(Policy::read(&bed.home, &sources).unwrap().days, 90);
    // 没有 managed 设置给期限:期限是用户自己的,桌面端的会话照常保留
    fs::write(&file, r#"{"model": "opus"}"#).unwrap();
    assert_eq!(
        Policy::read(&bed.home, &sources),
        Some(Policy {
            days: 30,
            desktop_days: None,
            managed: false,
        })
    );
}

#[test]
fn managed_drop_ins_override_the_base_file() {
    let bed = Bed::new();
    let file = bed.home.join("managed-settings.json");
    let drop_ins = bed.home.join("managed-settings.d");
    fs::create_dir_all(&drop_ins).unwrap();
    // 只有片段、没有主文件也算
    fs::write(
        drop_ins.join("10-retention.json"),
        r#"{"cleanupPeriodDays": 7}"#,
    )
    .unwrap();
    fs::write(drop_ins.join("notes.txt"), "not a settings file").unwrap();
    assert_eq!(Policy::read(&bed.home, &[file.clone()]).unwrap().days, 7);
    // 按文件名顺序,后面的盖前面的;主文件垫底
    fs::write(&file, r#"{"cleanupPeriodDays": 90}"#).unwrap();
    fs::write(
        drop_ins.join("20-longer.json"),
        r#"{"cleanupPeriodDays": 14}"#,
    )
    .unwrap();
    assert_eq!(Policy::read(&bed.home, &[file.clone()]).unwrap().days, 14);
    // 有一份片段读不出:期限可能藏在里面,不提醒
    fs::write(drop_ins.join("30-broken.json"), "{").unwrap();
    assert_eq!(Policy::read(&bed.home, &[file]), None);
}
