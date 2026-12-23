//! Claude Code 的会话清理(issue #80):它会把超过 `cleanupPeriodDays`(默认 30 天)没动过的转录
//! 悄悄删掉,Wake 跟着磁盘删行,用户事后才发现。这里只算"哪些会话快到期了",给界面在删除**之前**
//! 提醒;只读设置文件与 Wake 本来就在读的转录,不改任何东西,也不进索引库。
//!
//! 口径(2026-12-23 核实,出处在 issue #80 的调研记录里):
//! - **期限**:`<Claude home>/settings.json` 的 `cleanupPeriodDays`,没设 30;整数、最小 1,别的值
//!   Claude Code 报校验错并暂停清理。managed 设置给了值就按它的(生效的 managed 来源只有一个:
//!   服务端下发的排在本地文件前面,不跨来源拼;本地文件那一层是 `managed-settings.json` 加
//!   `managed-settings.d/*.json`,按文件名顺序后者盖前者)。设置文件读不出、值不合法时
//!   Claude Code 自己不清,这里也给 None、不提醒。项目级设置里的值也会生效,但取决于清理那一刻
//!   是哪个项目里的 Claude Code 在跑,算不了,不读。
//! - **到期日 = 转录文件的修改时间 + 期限**(2.1.71 的源码是 `stat().mtime`),不是最后一条消息的
//!   时间:桌面端会在对话结束很久之后再碰文件,两者能差几十天。清理随 Claude Code 进程在后台跑,
//!   这个时刻是"最早什么时候可能被删"。
//! - **桌面端豁免**:在 Claude 桌面端 / Cowork 开的,**或**最后一次在那里续的,不限期保留(怎么认
//!   在 `adapters::claude::desktop_kept`)。设了 `desktopSessionCleanupPeriodDays` 才有期限(两个
//!   期限都过了才删);managed 设置给了 `cleanupPeriodDays` 时豁免作废。
//! - **只算默认根**(`~/.claude/projects`)项目目录里的转录:子代理的转录随父会话一起删,不单独
//!   算;自定义 location(多半是拷贝,没有 Claude Code 在清)与远程镜像(设置读不到)不算。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use serde_json::Value;

use crate::adapters::claude;
use crate::adapters::parse_utils::{is_absent, stat_stamp};
use crate::cleanup::DAY;
use crate::db::Store;
use crate::models::AgentId;

/// 提前几天提醒
pub const WINDOW_DAYS: i64 = 7;
/// 没设 `cleanupPeriodDays` 时 Claude Code 用的值
const DEFAULT_DAYS: i64 = 30;

/// 这台机器上 Claude Code 的清理期限
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// 多少天没动过就删
    pub days: i64,
    /// 桌面端的会话多少天没动过就删;None = 不限期保留
    pub desktop_days: Option<i64>,
    /// 期限是组织的 managed 设置定的:用户在自己的设置里改不了
    pub managed: bool,
}

/// 一条快到期的会话
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub key: String,
    pub title: String,
    pub project_name: String,
    /// 最早什么时候可能被删(epoch ms);不晚于现在 = 下次清理就可能删
    pub due_at: i64,
}

/// 现在的期限与 `WINDOW_DAYS` 天内到期的会话(最早到期的在前)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub policy: Policy,
    pub due: Vec<Due>,
}

/// 各份转录"算不算桌面端会话"的结论,跨几次 `report` 留着:判断要读文件(头几行与末尾 256 KB),
/// 而索引一有动静界面就重算一次——文件没变(修改时间、大小、来源徽章都一样)就不重读。只留上一次
/// 用到的那些,不会越攒越多
#[derive(Default)]
pub struct DesktopMemo(Mutex<HashMap<String, Verdict>>);

/// 一份转录的结论与得出它时的依据
struct Verdict {
    stamp: (i64, i64),
    source: Option<String>,
    desktop: bool,
}

/// 本机默认的 Claude Code 现在的清理期限。读不出(设置坏了,Claude Code 自己也暂停清理)给 None
pub fn policy() -> Option<Policy> {
    let home = claude::default_home()?;
    Policy::read(&home, &managed_sources(&home))
}

/// 本机默认的 Claude Code 在这个期限下快到期的会话
pub fn report(store: &Store, policy: &Policy, memo: &DesktopMemo, now_ms: i64) -> Result<Report> {
    match claude::default_home() {
        Some(home) => report_in(store, &home, policy, memo, now_ms),
        None => Ok(Report {
            policy: *policy,
            due: Vec::new(),
        }),
    }
}

/// `report` 的本体:Claude 的目录由调用方给(测试用临时目录)
pub fn report_in(
    store: &Store,
    home: &Path,
    policy: &Policy,
    memo: &DesktopMemo,
    now_ms: i64,
) -> Result<Report> {
    let root = home.join("projects");
    let horizon = now_ms + WINDOW_DAYS * DAY;
    // 两个期限里短的那个定库里先筛到哪;现 stat 的修改时间才作数(库里的可能还没跟上)
    let rows = store.sessions_untouched_since(
        AgentId::ClaudeCode,
        horizon.saturating_sub(span(policy.days)),
    )?;
    // 两种会话同一个期限(managed 给了期限)时不必分,省掉读文件
    let one_period = policy.desktop_days == Some(policy.days);
    let mut known = memo.0.lock().unwrap();
    let mut seen = HashMap::new();
    let mut due = Vec::new();
    for row in rows {
        let path = Path::new(&row.file_path);
        if path.parent().and_then(Path::parent) != Some(root.as_path()) {
            continue;
        }
        // 已经不在磁盘上的,下一轮扫描会删行
        let Some(stamp) = stat_stamp(path) else {
            continue;
        };
        if stamp.0.saturating_add(span(policy.days)) > horizon {
            continue;
        }
        let desktop = !one_period
            && match known.remove(&row.file_path) {
                Some(verdict) if verdict.stamp == stamp && verdict.source == row.source => {
                    let desktop = verdict.desktop;
                    seen.insert(row.file_path, verdict);
                    desktop
                }
                _ => match claude::desktop_kept(row.source.as_deref(), path) {
                    Ok(desktop) => {
                        let source = row.source;
                        seen.insert(
                            row.file_path,
                            Verdict {
                                stamp,
                                source,
                                desktop,
                            },
                        );
                        desktop
                    }
                    // 这一刻读不出:这一轮按会被删的算(宁可多提醒一次),结论不记,下一轮再读
                    Err(_) => false,
                },
            };
        let Some(days) = policy.days_for(desktop) else {
            continue;
        };
        let due_at = stamp.0.saturating_add(span(days));
        if due_at <= horizon {
            due.push(Due {
                key: row.key,
                title: row.title,
                project_name: row.project_name,
                due_at,
            });
        }
    }
    *known = seen;
    due.sort_by(|a, b| a.due_at.cmp(&b.due_at).then_with(|| a.key.cmp(&b.key)));
    Ok(Report {
        policy: *policy,
        due,
    })
}

/// 这么多天是多少毫秒。有人把期限写成一长串 9 当"永不清理",乘出来不能溢出(溢出成负数,所有
/// 会话就都成了"随时会被删")
fn span(days: i64) -> i64 {
    days.saturating_mul(DAY)
}

/// managed 设置的各个来源,优先级从高到低:服务端下发的(本机的缓存),再是各平台的本地文件。
/// MDM(macOS 的 plist、Windows 的注册表)下发的读不到,不算
fn managed_sources(home: &Path) -> Vec<PathBuf> {
    let dir = if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else if cfg!(windows) {
        r"C:\Program Files\ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    vec![
        home.join("remote-settings.json"),
        Path::new(dir).join("managed-settings.json"),
    ]
}

impl Policy {
    /// `managed` 是 managed 设置的各个来源(优先级从高到低)。读不出、值不合法都给 None:那种
    /// 情况下 Claude Code 自己暂停清理
    pub fn read(home: &Path, managed: &[PathBuf]) -> Option<Self> {
        let user = settings(&home.join("settings.json"))?;
        // 生效的来源只有一个:第一个给了内容的。不跨来源拼
        let mut source = serde_json::Map::new();
        for path in managed {
            source = managed_source(path)?;
            if !source.is_empty() {
                break;
            }
        }
        let source = Value::Object(source);
        let managed_days = days_at(&source, "cleanupPeriodDays", 1)?;
        let managed_desktop = days_at(&source, "desktopSessionCleanupPeriodDays", 0)?;
        let user_days = days_at(&user, "cleanupPeriodDays", 1)?;
        let user_desktop = days_at(&user, "desktopSessionCleanupPeriodDays", 0)?;
        let days = managed_days.or(user_days).unwrap_or(DEFAULT_DAYS);
        let desktop_days = match (managed_days, managed_desktop.or(user_desktop)) {
            // managed 给了期限:桌面端的会话不再豁免
            (Some(_), _) => Some(days),
            // 0 = 不限期(默认)
            (None, None | Some(0)) => None,
            // 两个期限都过了才删
            (None, Some(desktop)) => Some(desktop.max(days)),
        };
        Some(Self {
            days,
            desktop_days,
            managed: managed_days.is_some(),
        })
    }

    /// 这种会话多少天没动过就删;None = 不限期保留
    fn days_for(&self, desktop: bool) -> Option<i64> {
        if desktop {
            self.desktop_days
        } else {
            Some(self.days)
        }
    }
}

/// 一份设置文件。不存在、空文件 = 空设置(Claude Code 同样把空文件当成没有设置,照常按默认期限
/// 清);读不出、不是 JSON 对象给 None。开头的 BOM(Windows 记事本存的)不算内容
fn settings(path: &Path) -> Option<Value> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if is_absent(&e) => return Some(Value::Null),
        Err(_) => return None,
    };
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Some(Value::Null);
    }
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
}

/// 一个 managed 来源的内容:这份文件,加上旁边同名 `.d` 目录里的 `*.json` 片段(本地文件那一层是
/// `managed-settings.json` + `managed-settings.d/`),按文件名顺序后者盖前者。都不存在 = 空;
/// 有哪一份读不出给 None
fn managed_source(path: &Path) -> Option<serde_json::Map<String, Value>> {
    let mut files = vec![path.to_path_buf()];
    match fs::read_dir(path.with_extension("d")) {
        Ok(entries) => {
            let mut drop_ins: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .collect();
            drop_ins.sort();
            files.extend(drop_ins);
        }
        Err(e) if is_absent(&e) => {}
        Err(_) => return None,
    }
    let mut merged = serde_json::Map::new();
    for file in files {
        if let Value::Object(object) = settings(&file)? {
            merged.extend(object);
        }
    }
    Some(merged)
}

/// `key` 上的天数:没写 = Some(None),不是不小于 `min` 的整数 = None(校验错)
fn days_at(settings: &Value, key: &str, min: i64) -> Option<Option<i64>> {
    let Some(value) = settings.get(key) else {
        return Some(None);
    };
    let days = value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|days| days.fract() == 0.)
            .map(|days| days as i64)
    })?;
    (days >= min).then_some(Some(days))
}
