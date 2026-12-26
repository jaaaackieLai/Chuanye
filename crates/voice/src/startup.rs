//! 登入 Windows 時自動啟動，以及同時只執行一份。
//!
//! 測試時（設定了 CHUANYE_HOME）登錄機碼和視窗類別都用另一個名稱，不會影響使用者正在使用的程式。
use common::{AppConfig, isolated, reg_string, system_dir};
use std::{env, path::Path, process::Command};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM},
        System::{
            Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW, RegSetKeyValueW},
            Threading::{CreateMutexW, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        },
        UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE},
    },
    core::{HSTRING, PCWSTR, w},
};

const EXE: &str = "ChuanyeVoice.exe";
const VALUE: PCWSTR = w!("ChuanyeVoice");
const TEST_KEY: PCWSTR = w!(r"Software\Chuanye Test");
/// 等舊的一份結束的時間；它可能正在載入語音模型
const EXIT_MS: u32 = 10_000;

fn run_key() -> PCWSTR {
    if isolated() { TEST_KEY } else { w!(r"Software\Microsoft\Windows\CurrentVersion\Run") }
}

/// 背景程式的視窗類別。新的一份用它找到舊的
pub fn window_class() -> PCWSTR {
    if isolated() { w!("ChuanyeVoiceTest") } else { w!("ChuanyeVoice") }
}

/// 依設定啟用或停用：更新登入時自動啟動的項目，並啟動（取代舊的一份）或關閉程式
pub fn apply(c: &AppConfig) -> bool {
    if !c.voice {
        unregister();
        stop();
        return true;
    }
    // 工作資料夾用 System32：這個程式會一直執行，不能占住安裝檔的暫存資料夾
    let Some(exe) = env::current_exe().ok().map(|e| e.with_file_name(EXE)) else { return false };
    register(&exe) & Command::new(exe).current_dir(system_dir()).spawn().is_ok()
}

pub fn register(exe: &Path) -> bool {
    let command: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
    // SAFETY: command 以 0 結尾，長度是位元組數
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, run_key(), VALUE, REG_SZ.0, Some(command.as_ptr() as _), size_of_val(&command[..]) as u32) }.is_ok()
}

pub fn unregister() {
    // SAFETY: 字串都是常數
    unsafe { _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, run_key(), VALUE) };
}

/// 登入時會執行的命令
pub fn registered() -> Option<String> {
    reg_string(HKEY_CURRENT_USER, run_key(), VALUE).map(|s| s.to_string_lossy().into_owned())
}

/// 測試結束後清掉測試專用的登錄機碼
pub fn remove_test_key() {
    // SAFETY: 字串是常數
    unsafe { _ = RegDeleteKeyW(HKEY_CURRENT_USER, TEST_KEY) };
}

fn running() -> Option<HWND> {
    // SAFETY: 字串是常數
    unsafe { FindWindowW(window_class(), None) }.ok()
}

pub fn is_running() -> bool {
    running().is_some()
}

/// 請正在執行的一份結束，並等它結束
pub fn stop() {
    let Some(hwnd) = running() else { return };
    let mut pid = 0;
    // SAFETY: 控制代碼用完就關閉；視窗可能在途中消失，那也表示它結束了
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process = OpenProcess(PROCESS_SYNCHRONIZE, false, pid);
        _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        if let Ok(p) = process {
            WaitForSingleObject(p, EXIT_MS);
            _ = CloseHandle(p);
        }
    }
}

/// 取代正在執行的一份。false 表示舊的沒有結束，或另一份也剛好在啟動。
/// Mutex 的控制代碼留到程式結束
pub fn take_over() -> bool {
    stop();
    // SAFETY: 類別名稱是以 0 結尾的常數；name 在呼叫期間有效
    unsafe {
        let name = HSTRING::from(format!("Local\\{}", window_class().to_string().unwrap_or_default()));
        let Ok(mutex) = CreateMutexW(None, false, &name) else { return false };
        matches!(WaitForSingleObject(mutex, EXIT_MS), WAIT_OBJECT_0 | WAIT_ABANDONED)
    }
}
