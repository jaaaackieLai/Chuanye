//! 設定視窗的配色：跟著 Windows 的淺色、深色或高對比。對比由 tests/check_contrast.py 檢查
use common::{isolated, theme_is_dark};
use windows::{
    Win32::{
        Graphics::Gdi::*,
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW},
        },
    },
    core::w,
};

/// 顏色都是 0xRRGGBB
#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// 高對比：側欄也使用系統的顏色，不畫水流
    pub contrast: bool,
    pub bg: u32,
    pub fg: u32,
    /// 說明文字
    pub dim: u32,
    /// 項目之間的分隔線
    pub line: u32,
    /// 控制項的外框
    pub edge: u32,
    /// 控制項的底色
    pub field: u32,
    /// 已選取或已開啟的控制項，以及上面的文字
    pub acc: u32,
    pub on_acc: u32,
}

const LIGHT: Palette = Palette { dark: false, contrast: false, bg: 0xF6FAFB, fg: 0x0B2236, dim: 0x4B6272, line: 0xD5E1E7, edge: 0x748A98, field: 0xFFFFFF, acc: 0x0B5A8C, on_acc: 0xFFFFFF };
const DARK: Palette = Palette { dark: true, contrast: false, bg: 0x10202C, fg: 0xEDF5F8, dim: 0xA3B8C4, line: 0x24394A, edge: 0x6B8798, field: 0x182C3B, acc: 0x58D0CC, on_acc: 0x06222F };

/// 側欄：和 logo 的底板同色，不分深淺
pub const RAIL_TOP: u32 = 0x07264A;
pub const RAIL_BOTTOM: u32 = 0x0C5A82;
pub const RAIL_TEXT: u32 = 0xD9EBF2;
pub const RAIL_SELECTED: u32 = 0xFFFFFF;
/// 側欄選取的標記，和 logo 中間那一筆同色
pub const SUN: u32 = 0xFFCF4D;

impl Palette {
    pub fn current() -> Palette {
        // 測試可以指定，才能擷取兩種畫面，而不更動使用者的 Windows 設定
        let forced = std::env::var("CHUANYE_THEME").ok().filter(|_| isolated());
        match forced.as_deref() {
            Some("dark") => DARK,
            Some("light") => LIGHT,
            Some("contrast") => Palette::system(),
            _ if high_contrast() => Palette::system(),
            _ if theme_is_dark(w!("AppsUseLightTheme")) => DARK,
            _ => LIGHT,
        }
    }

    /// 高對比時使用者自己選了顏色，全部照用
    fn system() -> Palette {
        let get = |i| {
            // SAFETY: 只查詢系統顏色
            let c = unsafe { GetSysColor(i) };
            swap(c)
        };
        let (bg, fg, acc, on_acc) = (get(COLOR_WINDOW), get(COLOR_WINDOWTEXT), get(COLOR_HIGHLIGHT), get(COLOR_HIGHLIGHTTEXT));
        Palette { dark: bg & 0xFF < 0x80, contrast: true, bg, fg, dim: fg, line: fg, edge: fg, field: bg, acc, on_acc }
    }
}

/// 0xRRGGBB 和 COLORREF（0xBBGGRR）互轉
pub fn swap(c: u32) -> u32 {
    (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF
}

fn high_contrast() -> bool {
    let mut info = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    // SAFETY: info 的大小欄位正確
    let read = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, info.cbSize, Some(&raw mut info as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    read.is_ok() && info.dwFlags.contains(HCF_HIGHCONTRASTON)
}
