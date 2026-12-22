//! 数据目录独占进程锁：阻止两个宿主实例同时写入同一份 dataDir。
//!
//! 基于 Rust 标准库 `File::try_lock()`（底层 Windows LockFileEx / Unix flock），
//! 进程异常崩溃时由操作系统内核自动释放，绝不残留死锁文件。

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;
use std::sync::OnceLock;

pub(crate) const DATA_DIR_LOCK_FILE: &str = ".fast-window.lock";
pub(crate) const DATA_DIR_IN_USE_CODE: &str = "FAST_WINDOW_DATA_DIR_IN_USE";

static HELD_LOCK: OnceLock<File> = OnceLock::new();

/// 获取进程级数据目录独占锁；若本进程已持有则幂等放行。
pub(crate) fn acquire(base_dir: &Path) -> Result<(), String> {
    if HELD_LOCK.get().is_some() {
        return Ok(());
    }
    let file = try_acquire_file(base_dir)?;
    let _ = HELD_LOCK.set(file);
    Ok(())
}

pub(crate) fn try_acquire_file(base_dir: &Path) -> Result<File, String> {
    fs::create_dir_all(base_dir).map_err(|error| {
        format!(
            "创建数据根目录 {} 失败: {error}",
            base_dir.display()
        )
    })?;
    let lock_path = base_dir.join(DATA_DIR_LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| format!("打开数据目录锁文件 {} 失败: {error}", lock_path.display()))?;

    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(format!(
            "{DATA_DIR_IN_USE_CODE}: 数据目录 {} 已被另一个 Fast Window 实例占用",
            base_dir.display()
        )),
        Err(TryLockError::Error(error)) => Err(format!(
            "锁定数据目录 {} 失败: {error}",
            base_dir.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_lock_rejects_concurrent_acquire_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(format!(
            "fast-window-data-dir-lock-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        let first = try_acquire_file(&dir).expect("first lock should succeed");
        let conflict = try_acquire_file(&dir).expect_err("second lock must fail");
        assert!(
            conflict.contains(DATA_DIR_IN_USE_CODE),
            "expected {DATA_DIR_IN_USE_CODE}, got: {conflict}"
        );

        drop(first);
        let second = try_acquire_file(&dir).expect("lock should succeed after drop");
        drop(second);
        let _ = fs::remove_dir_all(&dir);
    }
}
