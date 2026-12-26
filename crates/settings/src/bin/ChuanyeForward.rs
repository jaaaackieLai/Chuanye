//! 轉接程式：開啟目前安裝的設定程式，並轉達參數。
//!
//! 2.2.0 以前的 DLL 只會開啟和自己同資料夾的設定程式。更新後，已經開著的程式仍然載入那些 DLL，
//! 所以安裝檔把這個程式放進舊資料夾，用設定程式的名稱。它和舊 DLL 一起在重新開機後刪除。
#![windows_subsystem = "windows"]

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let Some(exe) = common::installed_dll().map(|d| d.with_file_name("ChuanyeSettings.exe")) else { return ExitCode::FAILURE };
    // 登錄指向自己的資料夾時不執行，否則會一直啟動自己
    if std::env::current_exe().is_ok_and(|me| me.parent() == exe.parent()) {
        return ExitCode::FAILURE;
    }
    match Command::new(exe).args(std::env::args_os().skip(1)).spawn() {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
