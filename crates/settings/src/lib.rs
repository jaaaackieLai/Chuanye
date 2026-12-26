//! 設定程式。安裝檔也用它替目前使用者啟用或停用輸入法：/enable、/disable、/default。
//! 啟用時也依設定啟動語音聽寫的背景程式，停用時關閉它。
//! 更新：/check（每日排程，安靜）、/update（使用者主動檢查）。
//! 語音聽寫：/voice（安裝檔呼叫，下載語音模型）。
mod controls;
mod dialogs;
mod paint;
mod schedule;
mod theme;
mod update_ui;
mod voice_ui;
mod window;

use common::{AppConfig, ids, load_config};
use std::{mem::transmute, process::ExitCode, sync::OnceLock};
use windows::{
    Win32::{
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::{
            Controls::{ICC_HOTKEY_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx},
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        },
    },
    core::{BOOL, HSTRING, PCSTR, PCWSTR, s, w},
};

const VERSION: &str = env!("CY_VERSION");
/// 更新來源，例如 `https://github.com/<帳號>/<專案>/releases`；`run` 一開始就設定
static BASE: OnceLock<&str> = OnceLock::new();

fn base() -> &'static str {
    BASE.get().expect("run 還沒有設定更新來源")
}

pub fn run(base: &'static str) -> ExitCode {
    let _ = BASE.set(base);
    let arg = std::env::args_os().nth(1).and_then(|a| a.into_string().ok());
    let arg = arg.as_deref();
    if arg == Some("/enable") {
        voice::startup::stop();                              // 先關掉執行中的語音聽寫，下面的 apply 再啟動這個版本的程式
    }
    match arg {
        Some("/enable") => {
            schedule::register();                            // 排程與語音聽寫失敗不影響輸入法本身
            voice::startup::apply(&load_config());
            return tip(s!("InstallLayoutOrTip"), 0);
        }
        Some("/disable") => {
            schedule::unregister();
            voice::startup::apply(&AppConfig { voice: false, ..Default::default() });
            return tip(s!("InstallLayoutOrTip"), 1 /* ILOT_UNINSTALL */);
        }
        Some("/default") => return tip(s!("SetDefaultLayoutOrTip"), 0),
        Some("/check") => return update_ui::background(),
        _ => {}
    }
    let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES | ICC_HOTKEY_CLASS };
    // SAFETY: controls 的大小欄位正確
    let _ = unsafe { InitCommonControlsEx(&controls) };
    if matches!(arg, Some("/update" | "/voice")) {
        // SAFETY: 這個程式還沒有建立任何視窗
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if arg == Some("/update") {
            update_ui::interactive(None);
        } else {
            voice_ui::install();
        }
    } else {
        window::run();
    }
    ExitCode::SUCCESS
}

/// 呼叫 input.dll 的函式，替目前使用者加入、移除輸入法，或設為預設
fn tip(function: PCSTR, flags: u32) -> ExitCode {
    type InstallFn = unsafe extern "system" fn(PCWSTR, u32) -> BOOL;
    // SAFETY: InstallLayoutOrTip 與 SetDefaultLayoutOrTip 的型別都是 InstallFn（微軟文件）
    let ok = unsafe {
        LoadLibraryExW(w!("input.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .ok()
            .and_then(|dll| GetProcAddress(dll, function))
            .is_some_and(|f| transmute::<_, InstallFn>(f)(PCWSTR(HSTRING::from(ids::TIP).as_ptr()), flags).as_bool())
    };
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
