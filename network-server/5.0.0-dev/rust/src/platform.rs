// SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(target_os = "linux")]
#[path = "platform_linux.rs"]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "windows")]
#[path = "platform_windows.rs"]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::*;
