//! 跨进程发送锁：MCP / `serve` / `send` 共用同一把命名互斥量，串行化对微信
//! 窗口的点击操作。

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

