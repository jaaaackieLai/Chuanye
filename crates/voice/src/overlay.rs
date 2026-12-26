//! 聆聽窗：螢幕下方的分層視窗。不搶焦點，也不擋滑鼠。
use crate::{
    orb::{self, Phase},
    window,
};
use common::gdi::{Canvas, font, work_area};
use std::time::Instant;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::WindowsProgramming::MulDiv,
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("ChuanyeListening");
/// 離工作區底部的距離（96 DPI）
const MARGIN: i32 = 48;
/// 訊息的高度、文字離左右邊緣的距離（96 DPI）與字的大小
const MESSAGE_HEIGHT: i32 = 44;
const PADDING: i32 = 22;
const TEXT_PT: i32 = 11;
const FADE_SECONDS: f32 = 0.16;
/// 文字先放大這麼多倍再縮小。微軟正黑體在小字時不做反鋸齒，直接畫會有鋸齒
const FINE: i32 = 4;

pub struct Overlay {
    hwnd: HWND,
    /// 淡入淡出；系統關閉動畫時為 false
    animate: bool,
    /// 左右中心、下緣（螢幕座標）與 DPI
    anchor: (i32, i32, i32),
    picture: Picture,
    phase: Phase,
    phase_at: Instant,
    shown_at: Instant,
    last: Instant,
    level: f32,
    opacity: f32,
    visible: bool,
}

/// 一種畫面固定不變的部分：大小與文字。只有訊息有文字，聆聽和辨識由光球表示
#[derive(Default)]
struct Picture {
    size: (i32, i32),
    scale: f32,
    /// 文字的覆蓋率（0～255）
    text: Vec<u8>,
}

impl Overlay {
    pub fn new() -> Result<Overlay> {
        let hwnd = window::create(CLASS, WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        let now = Instant::now();
        Ok(Overlay { hwnd, animate: true, anchor: anchor(HWND::default()), picture: Picture::default(), phase: Phase::Message, phase_at: now, shown_at: now, last: now, level: 0.0, opacity: 0.0, visible: false })
    }

    /// 下次 `show` 時移到 `near` 所在的螢幕。每次開始聽寫都要呼叫，因為上一則訊息可能還在別的螢幕上
    pub fn place(&mut self, near: HWND) {
        self.anchor = anchor(near);
    }

    /// 換成另一個階段；還沒顯示時會出現
    pub fn show(&mut self, phase: Phase, label: &str) {
        let now = Instant::now();
        if !self.visible {
            self.animate = animations_enabled();
            if self.opacity == 0.0 {                         // 淡出到一半時接著淡入，不會閃一下
                (self.shown_at, self.last, self.level) = (now, now, 0.0);
            }
        }
        (self.phase, self.phase_at, self.visible) = (phase, now, true);
        self.picture = Picture::new(self.anchor.2, phase, label);
        self.draw(now);
        // WS_EX_TOPMOST 只把視窗放進置頂的一層。之後變成前景的置頂視窗會排在它上面，
        // 實際使用時它也會落到一般視窗下面，所以每次顯示都重新移到最上層
        // SAFETY: 視窗屬於這個執行緒
        unsafe { _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }

    /// 開始淡出；`update` 回傳 false 時才完全消失
    pub fn hide(&mut self) {
        self.visible = false;
    }

    /// 畫下一格；`level` 是 0～1 的音量。回傳 false 表示視窗已經隱藏，不用再呼叫
    pub fn update(&mut self, level: f32) -> bool {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32();
        self.last = now;
        // 變大時快、變小時慢，看起來才像跟著聲音
        let time = if level > self.level { 0.05 } else { 0.20 };
        self.level += (level - self.level) * (1.0 - (-dt / time).exp());
        let step = if self.animate { dt / FADE_SECONDS } else { 1.0 };
        self.opacity = (self.opacity + if self.visible { step } else { -step }).clamp(0.0, 1.0);
        if !self.visible && self.opacity == 0.0 {
            // SAFETY: 視窗屬於這個執行緒
            unsafe { _ = ShowWindow(self.hwnd, SW_HIDE) };
            return false;
        }
        self.draw(now);
        true
    }

    fn draw(&self, now: Instant) {
        let phase = match self.phase {
            Phase::Transcribing(_) => Phase::Transcribing((now - self.phase_at).as_secs_f32()),
            p => p,
        };
        let pixels = self.picture.paint((now - self.shown_at).as_secs_f32(), self.level, phase);
        let opacity = if self.animate { self.opacity } else { 1.0 };
        let _ = self.present(&pixels, (opacity * 255.0) as u8);
    }

    fn present(&self, pixels: &[u32], opacity: u8) -> Result<()> {
        let (w, h) = self.picture.size;
        let mut canvas = Canvas::new(w, h)?;
        canvas.pixels().copy_from_slice(pixels);
        // SAFETY: 視窗屬於這個執行緒
        unsafe {
            let at = POINT { x: self.anchor.0 - w / 2, y: self.anchor.1 - h };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: opacity, AlphaFormat: AC_SRC_ALPHA as u8 };
            UpdateLayeredWindow(self.hwnd, None, Some(&at), Some(&SIZE { cx: w, cy: h }), Some(canvas.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA)?;
            if !IsWindowVisible(self.hwnd).as_bool() {
                _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: 視窗屬於這個執行緒
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

/// 整張畫面：光球，或訊息加上文字。測試與範例也用它輸出圖片，回傳（寬, 高, 像素）
pub fn paint(dpi: i32, time: f32, level: f32, phase: Phase, label: &str) -> (usize, usize, Vec<u32>) {
    let picture = Picture::new(dpi, phase, label);
    (picture.size.0 as usize, picture.size.1 as usize, picture.paint(time, level, phase))
}

impl Picture {
    fn new(dpi: i32, phase: Phase, label: &str) -> Picture {
        // SAFETY: 純計算
        let px = |v| unsafe { MulDiv(v, dpi, 96) };
        let scale = dpi as f32 / 96.0;
        if phase != Phase::Message {
            let side = px(orb::SIZE as i32);
            return Picture { size: (side, side), scale, text: Vec::new() };
        }
        let (width, text) = draw_text(label, dpi, px(MESSAGE_HEIGHT), px(PADDING)).unwrap_or((px(MESSAGE_HEIGHT), Vec::new()));
        Picture { size: (width, px(MESSAGE_HEIGHT)), scale, text }
    }

    fn paint(&self, time: f32, level: f32, phase: Phase) -> Vec<u32> {
        let mut pixels = orb::render((self.size.0 as usize, self.size.1 as usize), self.scale, time, level, phase);
        for (p, &cover) in pixels.iter_mut().zip(&self.text).filter(|(_, c)| **c > 0) {
            let k = cover as u32;                            // 白色的文字
            *p = [24, 16, 8, 0].iter().map(|s| (255 * k + (*p >> s & 0xFF) * (255 - k)) / 255 << s).sum();
        }
        pixels
    }
}

/// 一行文字的（寬度, 覆蓋率），寬度包含左右的 `padding`。GDI 不會寫入 alpha，所以在黑底畫白字，再把亮度當成覆蓋率
fn draw_text(label: &str, dpi: i32, height: i32, padding: i32) -> Option<(i32, Vec<u8>)> {
    let mut text: Vec<u16> = label.encode_utf16().collect();
    // SAFETY: 字型在換下之後才刪除
    unsafe {
        let font = font(MulDiv(TEXT_PT * FINE, dpi, 72), FW_NORMAL, ANTIALIASED_QUALITY, w!("Microsoft JhengHei UI"));
        let measure = CreateCompatibleDC(None);
        let old = SelectObject(measure, font.into());
        let mut extent = SIZE::default();
        _ = GetTextExtentPoint32W(measure, &text, &mut extent);
        SelectObject(measure, old);
        _ = DeleteDC(measure);
        let width = (extent.cx + FINE - 1) / FINE + padding * 2;
        let result = Canvas::new(width * FINE, height * FINE).ok().map(|mut big| {
            let old = SelectObject(big.dc, font.into());
            SetTextColor(big.dc, COLORREF(0xFF_FFFF));
            SetBkMode(big.dc, TRANSPARENT);
            let mut area = RECT { left: 0, top: 0, right: width * FINE, bottom: height * FINE };
            DrawTextW(big.dc, &mut text, &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(big.dc, old);
            (width, shrink(big.pixels(), width as usize, height as usize))
        });
        _ = DeleteObject(font.into());
        result
    }
}

/// 每 FINE×FINE 個像素取平均
fn shrink(big: &[u32], w: usize, h: usize) -> Vec<u8> {
    let n = FINE as usize;
    let sum = |x: usize, y: usize| (0..n * n).map(|i| big[(y * n + i / n) * w * n + x * n + i % n] & 0xFF).sum::<u32>();
    (0..w * h).map(|i| (sum(i % w, i / w) / (n * n) as u32) as u8).collect()
}

/// `near` 所在螢幕的下方中央與 DPI
fn anchor(near: HWND) -> (i32, i32, i32) {
    // SAFETY: near 可以是無效的視窗，這時使用主螢幕
    let (work, dpi) = work_area(unsafe { MonitorFromWindow(near, MONITOR_DEFAULTTOPRIMARY) });
    // SAFETY: 純計算
    ((work.left + work.right) / 2, work.bottom - unsafe { MulDiv(MARGIN, dpi, 96) }, dpi)
}

fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    // SAFETY: on 的型別符合 SPI_GETCLIENTAREAANIMATION
    unsafe { _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&raw mut on as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    on.as_bool()
}
