//! 原子写，对应 Kotlin core/io/AtomicFiles.kt：
//! 写 tmp 并落盘 → rename（最多 5 次，间隔 30ms*(n+1)）；仍失败就保留 tmp 并明确报错，
//! 绝不用 copy 兜底（copy 中途崩溃会把正式库截断成半截文件）。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

fn tmp_path(path: &Path) -> PathBuf {
    // 随机后缀：并发写同一库时不会互相覆盖，也不会固定文件名被预置占用。
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".{}.tmp", uuid::Uuid::new_v4()));
    PathBuf::from(os)
}

pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = tmp_path(path);
    {
        // 先写 tmp 并落盘，再 rename：断电/崩溃时不会留下半截库文件
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }

    let mut rename_err = None;
    for attempt in 0..5 {
        match fs::rename(&tmp, path) {
            Ok(()) => {
                // 目录项落盘（Windows 上目录 fsync 不可靠，跳过）。
                #[cfg(unix)]
                if let Some(parent) = path.parent() {
                    if let Ok(dir) = fs::File::open(parent) {
                        let _ = dir.sync_all();
                    }
                }
                return Ok(());
            }
            Err(e) => {
                rename_err = Some(e);
                thread::sleep(Duration::from_millis(30 * (attempt as u64 + 1)));
            }
        }
    }

    // 绝不用 copy 兜底：中途崩溃会把正式库截断成半截文件。
    // 目标被占用时明确报错并保留 tmp，用户可稍后重试。
    let err = rename_err.unwrap_or_else(|| io::Error::other("重命名失败"));
    Err(io::Error::new(
        err.kind(),
        format!(
            "保存失败（目标文件可能被占用）：{err}；临时文件保留在 {}",
            tmp.display()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_creates_overwrites_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!("sp-fsutil-{}", uuid::Uuid::new_v4()));
        let path = dir.join("sub").join("a.spv");
        write_atomic(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(!tmp_path(&path).exists(), "tmp 文件应已被清理");
        fs::remove_dir_all(&dir).ok();
    }
}
