use crate::{Hotkey, home};
use std::{
    env,
    ffi::OsString,
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::OnceLock,
};
use windows::{
    Win32::{
        Foundation::MAX_PATH,
        Storage::FileSystem::{GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA},
        System::{
            Com::CoTaskMemFree,
            SystemInformation::GetSystemDirectoryW,
            WindowsProgramming::{GetPrivateProfileIntW, WritePrivateProfileStringW},
        },
        UI::Shell::{FOLDERID_Profile, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::{HSTRING, h},
};

#[derive(Clone, Debug, PartialEq)]
pub struct AppConfig {
    pub ed: engine::Config,
    pub font_pt: i32,
    /// 只用右邊的 Shift 切換中英
    pub disable_left_shift: bool,
    pub beep: bool,
    /// 英文模式顯示補字，按 Tab 補完
    pub english_hint: bool,
    /// 每天檢查 GitHub 上有沒有新版
    pub update_check: bool,
    /// 用快捷鍵啟用語音聽寫
    pub voice: bool,
    pub voice_key: Hotkey,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig { ed: engine::Config::default(), font_pt: 14, disable_left_shift: false, beep: false, english_hint: true, update_check: true, voice: false, voice_key: Hotkey::default() }
    }
}

/// 每頁候選字數可以設定的範圍
pub const MIN_PAGE_SIZE: usize = 4;
pub const MAX_PAGE_SIZE: usize = 9;

/// 開關的名稱；讀取和寫入共用
const FLAGS: [(&str, fn(&mut AppConfig) -> &mut bool); 8] = [
    ("commit_on_punctuation", |c| &mut c.ed.commit_on_punct),
    ("learn", |c| &mut c.ed.learn),
    ("rerank", |c| &mut c.ed.rerank),
    ("disable_left_shift", |c| &mut c.disable_left_shift),
    ("beep", |c| &mut c.beep),
    ("english_hint", |c| &mut c.english_hint),
    ("update_check", |c| &mut c.update_check),
    ("voice", |c| &mut c.voice),
];

/// `%USERPROFILE%\.chuanye`（測試時用環境變數 CHUANYE_HOME 隔離）；取不到時為 None。
///
/// 不放 AppData：MSIX 封裝的程式（新版記事本、終端機等）寫 AppData 會被導向各自的私有副本，學習紀錄就不共用了。
pub fn user_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(home) = env::var_os("CHUANYE_HOME").filter(|h| (1..MAX_PATH as usize).contains(&h.encode_wide().count())) {
            return Some(home.into());
        }
        profile().map(|p| home::locate(&p))
    })
    .as_deref()
}

fn profile() -> Option<PathBuf> {
    // SAFETY: 成功時得到以 0 結尾的字串，複製後依規定用 CoTaskMemFree 釋放
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Profile, KF_FLAG_DEFAULT, None).ok()?;
        let s = OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0 as _));
        Some(s.into())
    }
}

/// System32。啟動系統的程式時用完整路徑，才不會執行到別處的同名檔案
pub fn system_dir() -> PathBuf {
    let mut buf = [0u16; MAX_PATH as usize];
    // SAFETY: 系統資料夾的路徑不會超過 MAX_PATH
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    OsString::from_wide(&buf[..len]).into()
}

/// 測試中：設定了 CHUANYE_HOME。這時也不使用真正的登錄值，見 voice 的 startup.rs
pub fn isolated() -> bool {
    env::var_os("CHUANYE_HOME").is_some()
}

/// 沒有使用者資料夾時為空路徑，設定一律用預設值
pub fn config_path() -> PathBuf {
    user_dir().map_or_else(PathBuf::new, |d| d.join("config.ini"))
}

/// 檔案修改時間；0 = 不存在
pub fn config_stamp() -> u64 {
    let mut d = WIN32_FILE_ATTRIBUTE_DATA::default();
    // SAFETY: d 的型別符合 GetFileExInfoStandard。這個函式每次按鍵都可能呼叫，只查屬性，不開檔
    if unsafe { GetFileAttributesExW(&HSTRING::from(config_path().as_path()), GetFileExInfoStandard, &raw mut d as _) }.is_err() {
        return 0;
    }
    (d.ftLastWriteTime.dwHighDateTime as u64) << 32 | d.ftLastWriteTime.dwLowDateTime as u64
}

pub fn load_config() -> AppConfig {
    let mut c = AppConfig::default();
    if user_dir().is_none() {
        return c;
    }
    let path = HSTRING::from(config_path().as_path());
    // SAFETY: 所有字串都以 0 結尾，且在呼叫期間有效
    let int = |key: &str, default: i32, lo: i32, hi: i32| unsafe { GetPrivateProfileIntW(h!("chuanye"), &HSTRING::from(key), default, &path) }.clamp(lo, hi);
    for (key, field) in FLAGS {
        let v = field(&mut c);
        *v = int(key, *v as i32, 0, 1) != 0;
    }
    c.ed.page_size = int("page_size", c.ed.page_size as i32, MIN_PAGE_SIZE as i32, MAX_PAGE_SIZE as i32) as usize;
    c.font_pt = int("font_size", c.font_pt, 9, 32);
    c.voice_key = Hotkey::from_value(int("voice_key", 0, i32::MIN, i32::MAX)).unwrap_or_default();
    c
}

/// 任何一項寫入失敗都回傳 false
pub fn save_config(c: &AppConfig) -> bool {
    let Some(dir) = user_dir() else { return false };
    let _ = fs::create_dir(dir);                             // 已存在也算成功；真的失敗時下面會寫不進去
    let path = HSTRING::from(config_path().as_path());
    let mut copy = c.clone();
    let flags = FLAGS.map(|(key, field)| (key, *field(&mut copy) as i32));
    let numbers = [("page_size", c.ed.page_size as i32), ("font_size", c.font_pt), ("voice_key", c.voice_key.value() as i32)];
    // SAFETY: 所有字串都以 0 結尾，且在呼叫期間有效；不用 all()，失敗時仍要寫完其餘項目
    numbers.into_iter().chain(flags).fold(true, |ok, (k, v)| ok & unsafe { WritePrivateProfileStringW(h!("chuanye"), &HSTRING::from(k), &HSTRING::from(v.to_string()), &path) }.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    // user_dir 只初始化一次，所以全部放在同一個測試
    #[test]
    fn round_trip_defaults_and_clamping() {
        let home = env::temp_dir().join(format!("chuanye-config-{}", std::process::id()));
        // SAFETY: 這個測試程式只有這一個測試會讀寫環境變數
        unsafe { env::set_var("CHUANYE_HOME", &home) };
        assert_eq!(user_dir(), Some(home.as_path()));
        assert_eq!(config_stamp(), 0);
        assert_eq!(load_config(), AppConfig::default());

        let mut c = AppConfig { font_pt: 24, disable_left_shift: true, beep: true, english_hint: false, update_check: false, voice: true, voice_key: Hotkey::from_value(0x78).unwrap(), ..Default::default() };
        c.ed = engine::Config {
            page_size: 5,
            commit_on_punct: true,
            learn: false,
            rerank: false,
            ..Default::default()
        };
        assert!(save_config(&c));
        assert_eq!(load_config(), c);
        assert_ne!(config_stamp(), 0);

        // 只有穩定一種選字方式，所以不寫 mode。不給改的按鍵設定也不寫
        let saved = fs::read_to_string(config_path()).unwrap();
        for gone in ["mode=", "pick_after_cursor=", "space_opens_candidates=", "esc_clears_all=", "shift_toggle="] {
            assert!(!saved.contains(gone), "{gone}");
        }

        // 舊版的設定檔可能有 mode=1 或 mode=2，照樣讀得進來
        fs::write(config_path(), "[chuanye]\nmode=2\nshift_toggle=0\nesc_clears_all=0\nlayout=1\npage_size=1\nfont_size=99\nlearn=-3\nbeep=x\n").unwrap();
        let c = load_config();
        assert_eq!((c.ed.page_size, c.font_pt, c.ed.learn, c.beep, c.disable_left_shift), (4, 32, false, false, false));
        assert_eq!((c.voice, c.voice_key), (false, Hotkey::default()));
        // 單獨的 Z、超出 16 位元、不是數字：都改用預設的快捷鍵
        for bad in ["90", "67162", "-1", "x"] {
            fs::write(config_path(), format!("[chuanye]\nvoice=1\nvoice_key={bad}\n")).unwrap();
            let c = load_config();
            assert_eq!((c.voice, c.voice_key), (true, Hotkey::default()), "{bad}");
        }
        fs::remove_dir_all(home).unwrap();
    }
}
