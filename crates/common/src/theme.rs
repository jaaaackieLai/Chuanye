//! Windows 目前是深色還是淺色
use windows::{
    Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    core::{PCWSTR, w},
};

/// `name`：AppsUseLightTheme（應用程式）或 SystemUsesLightTheme（工作列）
pub fn theme_is_dark(name: PCWSTR) -> bool {
    let (mut v, mut n) = (1u32, size_of::<u32>() as u32);
    // SAFETY: v 與 n 的大小符合 RRF_RT_REG_DWORD；讀不到時 v 維持 1（淺色）
    unsafe { _ = RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), name, RRF_RT_REG_DWORD, None, Some(&raw mut v as _), Some(&mut n)) };
    v == 0
}
