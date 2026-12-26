//! 快捷鍵：註冊、查詢按鍵狀態
use common::Hotkey;
use windows::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::*};

/// 向 Windows 註冊快捷鍵；已經被其他程式使用時回傳 false
pub fn register(hwnd: HWND, id: i32, key: Hotkey) -> bool {
    let mods = [(key.ctrl(), MOD_CONTROL), (key.alt(), MOD_ALT), (key.shift(), MOD_SHIFT)];
    let mods = mods.into_iter().filter(|(on, _)| *on).fold(MOD_NOREPEAT, |all, (_, m)| all | m);
    // SAFETY: 只傳入數值；hwnd 不屬於這個執行緒時會失敗
    unsafe { RegisterHotKey(Some(hwnd), id, mods, key.vk() as u32) }.is_ok()
}

/// 沒有被其他程式使用
pub fn available(hwnd: HWND, key: Hotkey) -> bool {
    const PROBE: i32 = 99;
    let free = register(hwnd, PROBE, key);
    // SAFETY: 只移除上一行註冊的快捷鍵
    unsafe { _ = UnregisterHotKey(Some(hwnd), PROBE) };
    free
}

/// 按鍵現在是否按著
pub fn is_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: 只查詢鍵盤狀態
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// 整組快捷鍵都還按著
pub fn is_held(key: Hotkey) -> bool {
    let parts = [(true, VIRTUAL_KEY(key.vk() as u16)), (key.ctrl(), VK_CONTROL), (key.alt(), VK_MENU), (key.shift(), VK_SHIFT)];
    parts.into_iter().all(|(used, vk)| !used || is_down(vk))
}
