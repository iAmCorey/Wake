//! 用完就删的索引:没装过 Wake、从没建过索引的人跑 `wake-cli wrapped` 时,在系统临时目录里现建一份,
//! 数完就删。扫描与 `wake-cli index` 是同一条,只是不存正文与标题(`scanner::scan_once`),默认的索引
//! 位置一个文件都不多。
//!
//! 里面有全部会话的项目路径,所以目录只有自己能进(`private_temp_dir`),也不能留下:正常收场、出错、
//! panic 走 Drop;Ctrl-C、kill、关终端不跑 Drop,Unix 上由 `remove_after_exit` 起的看守进程删。断电与
//! Windows 的 Ctrl-C 删不了,留给下一次跑的 `sweep`。扫描时别家打不开的库会先拷一份再读(`sqlite_ro`
//! 拷贝那一档,带正文与凭证),那些副本也建在这个目录里(`keep_copies_in`),跟着一起没

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use chrono::NaiveDate;

use crate::adapters::sqlite_ro::{
    keep_copies_in, private_temp_dir, temp_dir_prefix, CopiesInside, TempDirGuard,
};
use crate::adapters::AgentAdapter;
use crate::db::Store;
use crate::scanner::{scan_once, ScanEvents};
use crate::wrapped::{self, YearReview};

/// 目录名 `wake-wrapped-<pid>-<n>` 中间那段
const TAG: &str = "wrapped";
/// 比这还旧的同名目录是没删成的,不会是正在跑的那次
const STALE: Duration = Duration::from_secs(24 * 60 * 60);

/// 持有期间索引在,放手就删。库是只数数的那种(`Store::create_counts_only`,搜不出东西),所以不往外
/// 交,只给数这一年的 `year_review`。**字段顺序就是放手顺序**:库先关、目录后删(Windows 上开着的
/// 文件删不掉),别家库的副本在两者之间收回系统临时目录
pub struct TempIndex {
    store: Arc<Store>,
    adapters: Vec<Box<dyn AgentAdapter>>,
    _copies: CopiesInside,
    _dir: TempDirGuard,
}

impl TempIndex {
    pub fn build(events: &dyn ScanEvents) -> Result<Self> {
        let temp = std::env::temp_dir();
        sweep(&temp);
        let dir = private_temp_dir(TAG)
            .with_context(|| format!("can't create a temporary folder in {}", temp.display()))?;
        #[cfg(unix)]
        remove_after_exit(dir.path());
        let copies = keep_copies_in(dir.path());
        let (store, adapters) = scan_once(&dir.path().join("wake.db"), events)?;
        Ok(Self {
            store,
            adapters,
            _copies: copies,
            _dir: dir,
        })
    }

    pub fn year_review(&self, year: i32, today: NaiveDate) -> Result<YearReview> {
        wrapped::year_review(&self.store, &self.adapters, year, today)
    }
}

/// 清掉以前没删成的。只认 `private_temp_dir(TAG)` 起的名字(整个名字都要对上,`wake-wrapped-backup`
/// 这种别人起的不算)、只认真目录(链接不跟);删不掉的(`/tmp` 里别的用户的)不管
fn sweep(temp: &Path) {
    for entry in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let ours = is_ours(&entry.file_name().to_string_lossy());
        let stale = || {
            let meta = entry.metadata().ok()?; // 不跟链接
            Some(meta.is_dir() && meta.modified().ok()?.elapsed().ok()? > STALE)
        };
        if ours && stale() == Some(true) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// `wake-wrapped-<pid>-<n>`,两段都是数字
fn is_ours(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix(&temp_dir_prefix(TAG))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, n)| number(pid) && number(n))
}

/// 起一个进程守着:它的标准输入是一根管道,写端只有本进程拿着(std 的管道是 CLOEXEC,本进程起的别的
/// 子进程不会替它留着)。本进程一没(怎么没的都算,`kill -9` 也算)写端就关了,`cat` 读到结尾,接着
/// 删掉目录。自成一组进程:Ctrl-C 与超时后的 `kill -9` 都是发给整组的,看守不能跟着没;标准输出、
/// 错误输出放手,不然等着读完输出的调用方会一直等到它退出。不在本进程里接信号来删:扫描线程还在写,
/// 删到一半它又把目录建回来(2026-12-22 实测)。起不来就算了,还有 `sweep`
#[cfg(unix)]
fn remove_after_exit(dir: &Path) {
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};
    let watcher = Command::new("/bin/sh")
        .args(["-c", r#"cat; rm -rf -- "$0""#])
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if let Ok(mut watcher) = watcher {
        std::mem::forget(watcher.stdin.take()); // 写端一直开着,到本进程结束
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_leftovers_of_ours_are_swept() {
        let temp = tempfile::tempdir().unwrap();
        let make = |name: String, age: Duration| {
            let dir = temp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("wake.db"), b"x").unwrap();
            let when = std::time::SystemTime::now() - age;
            // 目录的 mtime 在 Windows 上要带特殊旗标才改得动,那边只核对"新的不删"
            let aged = std::fs::File::open(&dir).and_then(|f| f.set_modified(when));
            (dir, aged.is_ok())
        };
        let ours = temp_dir_prefix(TAG);
        let (old, aged) = make(format!("{ours}1-0"), STALE * 2);
        let (fresh, _) = make(format!("{ours}2-0"), Duration::ZERO);
        let (other, _) = make(format!("{}1-0", temp_dir_prefix("kilo")), STALE * 2);
        let lookalikes = ["backup", "1", "1-", "1-0-old", "x-0"]
            .map(|rest| make(format!("{ours}{rest}"), STALE * 2).0);
        sweep(temp.path());
        assert_eq!(old.exists(), !aged);
        assert!(fresh.exists(), "可能是正在跑的那次");
        assert!(other.exists(), "别家的临时目录不归这里管");
        for dir in lookalikes {
            assert!(dir.exists(), "{} 不是这里起的名字", dir.display());
        }
    }
}
