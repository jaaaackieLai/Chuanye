//! 把文字送到目前的應用程式：模擬輸入 Unicode 字元，不使用剪貼簿。
//! 不能直接輸入時，改成把文字放進剪貼簿，並說明原因。
use crate::keys::is_down;
use common::retry;
use std::ffi::c_void;
use windows::Win32::{
    Foundation::{CloseHandle, GlobalFree, HANDLE, HWND},
    Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
        Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// `owner` 是這個程式的視窗，`target` 是開始聆聽時的前景視窗。沒有直接輸入時回傳要告訴使用者的話
pub fn insert(owner: HWND, target: HWND, text: &str) -> Result<(), String> {
    let copy = |notice| copy(owner, text, notice);
    // SAFETY: 只查詢前景視窗
    let same = || unsafe { GetForegroundWindow() } == target;
    if !same() || target.is_invalid() {
        return copy("視窗已切換，文字已複製");           // 直接輸入會進入錯的視窗
    }
    if is_higher(target) {
        return copy("這個視窗以系統管理員身分執行，文字已複製，請自行貼上");
    }
    if !modifiers_released() {
        return copy("文字已複製，請放開按鍵後貼上");      // 按著 Ctrl 輸入會變成快速鍵
    }
    if !same() {
        return copy("視窗已切換，文字已複製");
    }
    if send(&keystrokes(text)) { Ok(()) } else { copy("無法輸入到這個視窗，文字已複製") }
}

/// 依 UTF-16 送出，每個單位都有按下與放開
fn keystrokes(text: &str) -> Vec<INPUT> {
    text.encode_utf16().flat_map(|unit| [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP].map(|up| key(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE | up))).collect()
}

fn key(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, ..Default::default() } } }
}

/// 全部送出才算成功；一次送完，使用者的按鍵就不會插在中間
fn send(keys: &[INPUT]) -> bool {
    // SAFETY: 大小欄位正確
    unsafe { SendInput(keys, size_of::<INPUT>() as i32) as usize == keys.len() }
}

/// 單獨放開 Alt 會打開應用程式的選單。快捷鍵只有 Alt 時，先送一個沒有作用的鍵
pub fn mask_alt() {
    const UNASSIGNED: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
    send(&[key(UNASSIGNED, 0, KEYBD_EVENT_FLAGS(0)), key(UNASSIGNED, 0, KEYEVENTF_KEYUP)]);
}

/// 等使用者放開修飾鍵，最多 1 秒
fn modifiers_released() -> bool {
    retry(100, 10, || ![VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN].into_iter().any(is_down))
}

/// 視窗的權限比這個程式高時，Windows 會擋下模擬的按鍵，而且不回報錯誤
fn is_higher(target: HWND) -> bool {
    let mut pid = 0;
    // SAFETY: 控制代碼用完就關閉
    unsafe {
        GetWindowThreadProcessId(target, Some(&mut pid));
        let theirs = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok().and_then(|p| {
            let level = integrity(p);
            _ = CloseHandle(p);
            level
        });
        // 連權限都查不到的，通常就是權限比較高的程式
        theirs.is_none_or(|t| integrity(GetCurrentProcess()).is_some_and(|ours| t > ours))
    }
}

/// 完整性等級：一般程式是 0x2000，系統管理員是 0x3000
///
/// # Safety
/// `process` 必須有效
unsafe fn integrity(process: HANDLE) -> Option<u32> {
    // SAFETY: label 的對齊與大小足夠放 TOKEN_MANDATORY_LABEL 和它指向的 SID
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let (mut label, mut len) = ([0u64; 16], 0);
        let got = GetTokenInformation(token, TokenIntegrityLevel, Some(label.as_mut_ptr() as *mut c_void), size_of_val(&label) as u32, &mut len);
        _ = CloseHandle(token);
        got.ok()?;
        let sid = (*(label.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
        let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last as u32))
    }
}

/// 放進剪貼簿，並回傳要告訴使用者的話
fn copy(owner: HWND, text: &str, notice: &str) -> Result<(), String> {
    Err(if set_clipboard(owner, text) { notice.into() } else { "無法輸入，剪貼簿也正在被其他程式使用".into() })
}

fn set_clipboard(owner: HWND, text: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: 記憶體的大小是 units 的位元組數；SetClipboardData 成功後由系統擁有
    unsafe {
        // 其他程式可能正在讀剪貼簿，稍後再試。一定要有 owner，否則清空後不能放入內容
        if !retry(20, 10, || OpenClipboard(Some(owner)).is_ok()) {
            return false;
        }
        let done = (|| {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(&units[..]))?;
            let p = GlobalLock(memory);
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(units.as_ptr(), p as *mut u16, units.len());
                _ = GlobalUnlock(memory);
            }
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).inspect_err(|_| {
                _ = GlobalFree(Some(memory));
            })
        })();
        _ = CloseClipboard();
        done.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 「𠮷」和表情符號在 UTF-16 是兩個單位，少一個就會變成亂碼
    #[test]
    fn every_utf16_unit_is_pressed_and_released() {
        let sent: Vec<(u16, u16, u32)> = keystrokes("你𠮷").iter().map(|k| unsafe { (k.Anonymous.ki.wVk.0, k.Anonymous.ki.wScan, k.Anonymous.ki.dwFlags.0) }).collect();
        assert_eq!(sent, [(0, 0x4F60, 4), (0, 0x4F60, 6), (0, 0xD842, 4), (0, 0xD842, 6), (0, 0xDFB7, 4), (0, 0xDFB7, 6)]);
    }

    #[test]
    fn system_windows_are_higher() {
        // SAFETY: 桌面視窗屬於系統程式，一般程式查不到它的權限
        assert!(is_higher(unsafe { GetDesktopWindow() }));
        // SAFETY: 目前程序的虛擬控制代碼永遠有效
        assert!(unsafe { integrity(GetCurrentProcess()) }.is_some_and(|l| l >= 0x1000));
    }
}
