//! 畫圖共用的部分：字型、螢幕的工作區，和 32 位元的點陣圖。
use std::mem::ManuallyDrop;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::Gdi::*,
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    },
    core::{PCWSTR, Result},
};

/// 逐色混合兩個 RGB 顏色：`k` 是 0 時為 `a`，1 時為 `b`
pub fn mix(a: u32, b: u32, k: f32) -> u32 {
    let one = |shift: u32| {
        let (a, b) = ((a >> shift & 0xFF) as f32, (b >> shift & 0xFF) as f32);
        ((a + (b - a) * k + 0.5) as u32) << shift
    };
    one(16) | one(8) | one(0)
}

/// `height` 是字高（像素）；用 `DeleteObject` 釋放
pub fn font(height: i32, weight: FONT_WEIGHT, quality: FONT_QUALITY, face: PCWSTR) -> HFONT {
    // SAFETY: face 是以 0 結尾的常數字串
    unsafe { CreateFontW(-height, 0, 0, 0, weight.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, quality, 0, face) }
}

/// 螢幕的工作區與 DPI
pub fn work_area(monitor: HMONITOR) -> (RECT, i32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut y) = (96, 96);
    // SAFETY: 輸出參數都在堆疊上；monitor 無效時只會失敗
    unsafe {
        _ = GetMonitorInfoW(monitor, &mut info);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y).is_err() {
            dpi = 96;
        }
    }
    (info.rcWork, dpi as i32)
}

/// 由上而下的點陣圖，內容一開始是 0。先畫在這裡，再放到畫面上
pub struct Canvas {
    pub dc: HDC,
    pub size: (i32, i32),
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Result<Canvas> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: info 的大小欄位正確；成功時 bits 指向 w×h 個 u32，到刪除點陣圖為止
        unsafe {
            let dc = CreateCompatibleDC(None);
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => Ok(Canvas { dc, size: (w, h), bitmap, old: SelectObject(dc, bitmap.into()), bits: bits as _ }),
                Err(e) => {
                    _ = DeleteDC(dc);
                    Err(e)
                }
            }
        }
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: 先等 GDI 畫完；bits 指向 w×h 個 u32，&mut self 保證沒有另一個參考
        unsafe {
            _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.size.0 * self.size.1) as usize)
        }
    }

    /// 只留下點陣圖，由呼叫者用 `DeleteObject` 釋放
    pub fn into_bitmap(self) -> HBITMAP {
        let c = ManuallyDrop::new(self);
        // SAFETY: 不會再執行 Drop，所以 DC 只釋放一次
        unsafe {
            SelectObject(c.dc, c.old);
            _ = DeleteDC(c.dc);
        }
        c.bitmap
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: 三個物件都由 new 建立，只在這裡釋放
        unsafe {
            SelectObject(self.dc, self.old);
            _ = DeleteObject(self.bitmap.into());
            _ = DeleteDC(self.dc);
        }
    }
}
