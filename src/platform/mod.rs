//! 平台相关实现：Windows 走既有 `win` 模块，Linux 走 `platform::linux`。

#[cfg(target_os = "linux")]
pub mod linux;
