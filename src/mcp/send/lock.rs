//! 跨进程发送锁：MCP / `serve` / `send` 共用同一把锁，串行化对微信窗口的点击操作。

#[cfg(windows)]
mod imp {
    use crate::win;

    /// 跨进程命名互斥量（`Local\wechat-automation-send`）。
    pub(crate) struct SendLock {
        handle: win::HANDLE,
    }

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_ABANDONED: u32 = 0x80;
    const WAIT_TIMEOUT: u32 = 0x102;

    impl SendLock {
        pub(crate) fn acquire(timeout_ms: u32) -> Result<SendLock, String> {
            let name = win::wide("Local\\wechat-automation-send");
            let handle = unsafe { win::CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
            if handle.is_null() {
                let error = unsafe { win::GetLastError() };
                return Err(format!("CreateMutexW 失败 (GetLastError={})", error));
            }
            let rc = unsafe { win::WaitForSingleObject(handle, timeout_ms) };
            // WAIT_ABANDONED：上一个持有者异常退出，锁已归当前进程所有。
            if rc == WAIT_OBJECT_0 || rc == WAIT_ABANDONED {
                return Ok(SendLock { handle });
            }
            unsafe {
                win::CloseHandle(handle);
            }
            if rc == WAIT_TIMEOUT {
                Err("BUSY".to_string())
            } else {
                Err(format!("WaitForSingleObject 失败 (rc={})", rc))
            }
        }
    }

    impl Drop for SendLock {
        fn drop(&mut self) {
            unsafe {
                win::ReleaseMutex(self.handle);
                win::CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    const LOCK_UN: i32 = 8;
    const EWOULDBLOCK: i32 = 11;

    extern "C" {
        fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
    }

    /// flock 锁：进程崩溃时内核自动释放；锁文件本身不存任何数据。
    pub(crate) struct SendLock {
        file: File,
    }

    fn lock_path() -> Result<PathBuf, String> {
        use crate::platform::linux::paths;
        if let Some(runtime) = paths::runtime_dir() {
            return Ok(runtime.join("wechat-automation-send.lock"));
        }
        let state = paths::state_dir().ok_or_else(|| "无法确定 Linux 状态目录（HOME / XDG_STATE_HOME 未设置）".to_string())?;
        crate::platform::linux::fs::ensure_private_dir(&state)?;
        Ok(state.join("wechat-automation-send.lock"))
    }

    impl SendLock {
        pub(crate) fn acquire(timeout_ms: u32) -> Result<SendLock, String> {
            let path = lock_path()?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .mode(0o600)
                .open(&path)
                .map_err(|err| format!("打开发送锁 {} 失败: {}", path.display(), err))?;
            let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
            loop {
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
                if rc == 0 {
                    return Ok(SendLock { file });
                }
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(EWOULDBLOCK) {
                    return Err(format!("flock 发送锁失败: {}", err));
                }
                if Instant::now() >= deadline {
                    return Err("BUSY".to_string());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for SendLock {
        fn drop(&mut self) {
            unsafe {
                flock(self.file.as_raw_fd(), LOCK_UN);
            }
        }
    }
}

pub(crate) use imp::SendLock;
