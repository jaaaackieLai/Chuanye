//! 產品識別碼、使用者資料夾、設定檔，以及畫圖的工具。DLL、設定程式與語音聽寫共用。
mod config;
pub mod gdi;
mod home;
mod hotkey;
pub mod ids;
mod installed;
mod theme;

pub use config::{AppConfig, MAX_PAGE_SIZE, MIN_PAGE_SIZE, config_path, config_stamp, isolated, load_config, save_config, system_dir, user_dir};
pub use hotkey::Hotkey;
pub use installed::{class_key, installed_dll, load_beside, reg_string};
pub use theme::theme_is_dark;

/// 每隔 `every` 毫秒試一次，直到成功；`times` 次都失敗時回傳 false
pub fn retry(times: u32, every: u64, mut attempt: impl FnMut() -> bool) -> bool {
    (0..times).any(|_| {
        let done = attempt();
        if !done {
            std::thread::sleep(std::time::Duration::from_millis(every));
        }
        done
    })
}
