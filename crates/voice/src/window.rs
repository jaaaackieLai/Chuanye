//! 建立視窗。背景程式的隱藏視窗和聆聽窗共用
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, Result, w},
};

/// 沒有邊框、還沒顯示的視窗，屬於呼叫的執行緒。`class` 必須是常數
pub fn create(class: PCWSTR, style: WINDOW_EX_STYLE) -> Result<HWND> {
    // SAFETY: 類別名稱是常數；訊息都交給 DefWindowProcW
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: instance, lpszClassName: class, ..Default::default() });
        CreateWindowExW(style, class, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance), None)
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: 原樣轉交系統給的參數
    unsafe { DefWindowProcW(h, m, w, l) }
}
