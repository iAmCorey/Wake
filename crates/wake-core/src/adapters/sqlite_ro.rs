use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;
use std::fs;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 只读打开的别家 SQLite 连接;若走了 copy 降级,临时目录随 drop 清理。
pub struct SqliteRo {
    pub conn: Connection,
    _tmp: Option<TempDirGuard>,
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 只读读取别家 SQLite,与 codex.rs 同一约定:readonly 直开(探测查询验证可用)
/// → copy 三件套到临时目录 → 放弃。绝不写、绝不 immutable=1(WAL 并发写下不安全)。
pub fn open_sqlite_ro(db: &Path, tag: &str) -> Option<SqliteRo> {
    if !db.is_file() {
        return None;
    }
    if let Ok(conn) = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        let probe: rusqlite::Result<i64> =
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0));
        if probe.is_ok() {
            return Some(SqliteRo { conn, _tmp: None });
        }
    }
    let tmp = private_temp_dir(tag)?;
    let guard = TempDirGuard(tmp.clone());
    let db_copy = tmp.join("db.sqlite");
    fs::copy(db, &db_copy).ok()?;
    for suffix in ["-wal", "-shm"] {
        let src = PathBuf::from(format!("{}{suffix}", db.display()));
        if src.is_file() {
            let _ = fs::copy(&src, tmp.join(format!("db.sqlite{suffix}")));
        }
    }
    let conn = Connection::open_with_flags(&db_copy, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    Some(SqliteRo {
        conn,
        _tmp: Some(guard),
    })
}

/// 拷贝那一档的临时目录:每次一个新目录(进程内计数)。同一 tag 的两个实例(Hermes 多档案、Codex
/// 默认 + 自定义根、多 host 镜像)并发走到这里时不能共用,否则互相覆盖 db.sqlite、先退出的一方
/// remove_dir_all 把另一方的连接从脚下抽走(2026-09-22 review)。目录只新建、不沿用已有的,Unix 上
/// 权限 0700:别家的库里常带凭证(Alma 的 API key、Kilo / MiMo 的 token),Linux 的 /tmp 是各用户共用
/// 的,同名目录可能是别人先建好的——撞上就换个名字,几次都撞上就放弃这一档
fn private_temp_dir(tag: &str) -> Option<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    for _ in 0..8 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wake-{tag}-{}-{n}", std::process::id()));
        match builder.create(&dir) {
            Ok(()) => return Some(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// 查不到是没有这张表;查询本身出错(文件不是 SQLite、读到一半出错)往上交,别当成没有——
/// 拷贝那一档不探测,不是 SQLite 的文件也"打得开",查表才报错
pub fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    match conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |_| Ok(()),
    ) {
        Ok(()) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(e) => Err(e),
    }
}

/// 某张表现有的列名;表不存在或读不出给空集。逐版 ALTER 的别家库靠它做列级
/// 降级——缺列给默认值,老库不得整家消失(ZCode 按库 mtime 缓存探测结果;
/// Hermes 的 `HermesSchema` 是同一件事的 OnceLock 版)
pub fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return HashSet::new();
    };
    stmt.query_map([], |r| r.get::<_, String>(1))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// SQLite 型数据源没有每会话独立文件,用 `<db路径>#<会话id>` 作虚拟 file_path。
/// 该路径磁盘上不存在:trash 会自动跳过(仅 tombstone),watcher 不追踪。
pub fn virtual_path(db: &Path, id: &str) -> String {
    format!("{}#{id}", db.display())
}

/// 挂在 `db` 名下的全部虚拟路径都落在这个半开区间里:按字节序比,`$` 紧跟在 `#` 后面
/// (`Store::file_paths_in` 拿它走 file_path 的唯一索引,不整表扫)
pub fn virtual_path_bounds(db: &Path) -> (String, String) {
    (virtual_path(db, ""), format!("{}$", db.display()))
}

/// virtual_path 的逆:`<文件>#<id>` → (文件, id);没有 `#` 给 None。不看磁盘——真实路径里也可能
/// 有 `#`,是不是虚拟路径由调用方认(strip_virtual_path 看存在性,Grok Bot 看后缀)
pub fn split_virtual_path(path: &str) -> Option<(&str, &str)> {
    path.rsplit_once('#')
}

/// 磁盘上不存在的路径剥掉 `#<id>` 还原库文件本体,真实存在的路径原样返回(文件管理器 reveal 用)。
/// 格式知识只在本文件。
pub fn strip_virtual_path(path: &str) -> &str {
    if Path::new(path).exists() {
        path
    } else {
        split_virtual_path(path).map_or(path, |(db, _)| db)
    }
}

/// 扫描代次:用户要的刷新(全量扫描、记忆同步)开头加一(scanner `enter_scan_gate`),
/// `db_cache_stamp` 把它算进戳
static SCAN_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_scan_epoch() {
    SCAN_EPOCH.fetch_add(1, Ordering::Relaxed);
}

/// 行缓存的失效戳(只拿来比相等):主库与 `-wal` 的 mtime 取新者,再带上扫描代次。
/// WAL 库的新写入往往只落 `-wal`(写端尚未 checkpoint;远程 rsync 镜像更是永远没人
/// checkpoint 主库),只看主库 mtime 会让缓存抱着旧快照不放、新会话直到重启才出现。
/// 扫描代次让每次刷新至少重读一次源库,一轮之内照旧按 mtime 省掉重复读取:别家库的
/// mtime 不总会动——Windows 的 NTFS 在写句柄关掉之前不保证更新修改时间,OpenCode
/// 这类常驻进程一直开着自己的库,在它里面删掉的会话刷新后照样列着、直到重启 Wake(#70)
pub fn db_cache_stamp(db: &Path) -> i64 {
    let stamp = |p: &Path| {
        std::fs::metadata(p)
            .map(|m| super::parse_utils::mtime_ms(&m))
            .unwrap_or(0)
    };
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let mtime = stamp(db).max(stamp(Path::new(&wal)));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (mtime, SCAN_EPOCH.load(Ordering::Relaxed)).hash(&mut h);
    h.finish() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 拷贝那一档每次一个新目录,Unix 上只有自己读得进去
    #[test]
    fn copy_fallback_dirs_are_fresh_and_private() {
        let a = private_temp_dir("test").unwrap();
        let b = private_temp_dir("test").unwrap();
        assert_ne!(a, b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&a).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let _ = (fs::remove_dir(&a), fs::remove_dir(&b));
    }
}
