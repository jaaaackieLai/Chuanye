//! 安裝後的檔案在哪裡：登錄的 DLL 和模型。更新後，已經開著的程式仍然載入舊版 DLL，要靠登錄值找到新版。
use crate::ids::CLSID_CHUANYE;
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::System::Registry::*,
    core::{HSTRING, PCWSTR},
};

/// 登錄的字串；沒有這個值，或太長時為 None
pub fn reg_string(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<OsString> {
    let mut buf = [0u16; 1024];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: 呼叫者給的字串以 0 結尾；len 是 buf 的位元組數，成功時內容以 0 結尾
    unsafe { RegGetValueW(root, key, value, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut len)) }.ok().ok()?;
    Some(OsString::from_wide(&buf[..(len as usize / 2).saturating_sub(1)]))
}

/// 載入模型：開發時和 `binary` 放在一起，檔名是 `name`。
/// 安裝後在上一層，檔名 `installed` 帶內容雜湊：模型沒變時，更新版本不必再放一份
pub fn load_beside<M>(binary: &Path, name: &str, installed: &str, load: impl Fn(&Path) -> Option<M>) -> Option<M> {
    load(&binary.with_file_name(name)).or_else(|| load(&binary.with_file_name("..").join(installed)))
}

/// COM 註冊的機碼，在 HKEY_LOCAL_MACHINE 之下
pub fn class_key() -> String {
    format!(r"SOFTWARE\Classes\CLSID\{{{CLSID_CHUANYE:?}}}")
}

/// 登錄的輸入法 DLL，位元數和這個程式相同；沒有安裝時為 None。
///
/// 只讀 HKEY_LOCAL_MACHINE：只有系統管理員能寫入，所以以管理員身分執行的程式也能放心載入這個 DLL。
pub fn installed_dll() -> Option<PathBuf> {
    let key = HSTRING::from(format!(r"{}\InprocServer32", class_key()));
    reg_string(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr()), PCWSTR::null()).map(PathBuf::from).filter(|p| p.is_absolute())
}

#[cfg(test)]
mod tests {
    #[test]
    fn class_key_uses_registry_guid_format() {
        assert_eq!(super::class_key(), r"SOFTWARE\Classes\CLSID\{7B0E5D0C-3E5B-4C53-9A0F-6D1B8E2F4A71}");
    }
}
