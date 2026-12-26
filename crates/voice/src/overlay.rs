//! 聆聽窗：螢幕下方的分層視窗，畫面是膠囊。不搶焦點，也不擋滑鼠。
//! 視窗每一格都跟著膠囊移動、改變大小，工作區以外的部分不畫，膠囊看起來像從工作列冒出來、再沉回去。
use crate::{
    capsule::{self, Motion, Phase, Text},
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
/// 字的大小，以及畫一行字的框高（96 DPI）
const TEXT_PT: i32 = 11;
const TEXT_BOX: i32 = 44;
/// 文字先放大這麼多倍再縮小。微軟正黑體在小字時不做反鋸齒，直接畫會有鋸齒
const FINE: i32 = 4;

pub struct Overlay {
    hwnd: HWND,
    /// 系統關閉動畫時為 false，膠囊直接出現和消失
    animate: bool,
    /// 左右中心、工作區底部（螢幕座標）與 DPI
    anchor: (i32, i32, i32),
    scene: Scene,
    last: Instant,
}

impl Overlay {
    pub fn new() -> Result<Overlay> {
        let hwnd = window::create(CLASS, WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        Ok(Overlay { hwnd, animate: true, anchor: anchor(HWND::default()), scene: Scene::default(), last: Instant::now() })
    }

    /// 下次 `show` 時移到 `near` 所在的螢幕。每次開始聽寫都要呼叫，因為上一則訊息可能還在別的螢幕上
    pub fn place(&mut self, near: HWND) {
        self.anchor = anchor(near);
    }

    /// 換成另一個階段；還沒顯示時從工作列冒出來
    pub fn show(&mut self, phase: Phase, label: &str) {
        if !self.scene.active() {
            (self.animate, self.last) = (animations_enabled(), Instant::now());
        }
        self.scene.show(self.anchor.2, phase, label);
        self.draw();
        self.raise();
    }

    /// 開始收起；`update` 回傳 false 時才完全消失
    pub fn hide(&mut self) {
        self.scene.hide();
    }

    /// 畫下一格；`level` 是 0～1 的音量。回傳 false 表示視窗已經隱藏，不用再呼叫
    pub fn update(&mut self, level: f32) -> bool {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32();
        self.last = now;
        if !self.scene.step(dt, level, self.animate) {
            self.conceal();
            return false;
        }
        self.draw();
        true
    }

    fn draw(&self) {
        match self.scene.frame() {
            Some(frame) => _ = self.present(&frame),
            None => self.conceal(),
        }
    }

    fn present(&self, frame: &Frame) -> Result<()> {
        let (w, h) = (frame.size.0 as i32, frame.size.1 as i32);
        let mut canvas = Canvas::new(w, h)?;
        canvas.pixels().copy_from_slice(&frame.pixels);
        // SAFETY: 視窗屬於這個執行緒
        unsafe {
            let at = POINT { x: self.anchor.0 + frame.at.0, y: self.anchor.1 + frame.at.1 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            UpdateLayeredWindow(self.hwnd, None, Some(&at), Some(&SIZE { cx: w, cy: h }), Some(canvas.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA)?;
            if !IsWindowVisible(self.hwnd).as_bool() {
                _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.raise();
            }
        }
        Ok(())
    }

    /// WS_EX_TOPMOST 只把視窗放進置頂的一層。之後變成前景的置頂視窗會排在它上面，
    /// 實際使用時它也會落到一般視窗下面，所以每次顯示都重新移到最上層
    fn raise(&self) {
        // SAFETY: 視窗屬於這個執行緒
        unsafe { _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }

    fn conceal(&self) {
        // SAFETY: 視窗屬於這個執行緒
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() {
                _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: 視窗屬於這個執行緒
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

/// 膠囊的動作和文字，不含視窗。範例工具也用它輸出圖片
#[derive(Default)]
pub struct Scene {
    dpi: i32,
    motion: Motion,
    /// 「辨識中」與訊息的文字
    texts: [Label; 2],
}

/// 一行文字的大小（像素）與覆蓋率（0～255）
#[derive(Default)]
struct Label {
    size: (usize, usize),
    cover: Vec<u8>,
}

/// 一格畫面：左上角相對於螢幕下方中央、工作區底部的位置，以及大小與像素
pub struct Frame {
    pub at: (i32, i32),
    pub size: (usize, usize),
    pub pixels: Vec<u32>,
}

impl Scene {
    /// 換成 `phase`；`dpi` 是膠囊所在螢幕的 DPI。辨識和訊息的寬度跟著 `label` 的長度
    pub fn show(&mut self, dpi: i32, phase: Phase, label: &str) {
        if dpi != self.dpi {
            (self.dpi, self.texts) = (dpi, Default::default());
        }
        let slot = match phase {
            Phase::Listening => None,
            Phase::Transcribing => Some(0),
            Phase::Message => Some(1),
        };
        let width = slot.map_or(0.0, |i| {
            self.texts[i] = draw_text(label, dpi).unwrap_or_default();
            self.texts[i].size.0 as f32 * 96.0 / dpi as f32
        });
        self.motion.show(phase, width);
    }

    pub fn hide(&mut self) {
        self.motion.hide();
    }

    /// 還在畫面上，或正在出現、收起
    pub fn active(&self) -> bool {
        self.motion.active()
    }

    /// 往下一格走 `dt` 秒。回傳 false 表示已經消失
    pub fn step(&mut self, dt: f32, level: f32, animate: bool) -> bool {
        self.motion.step(dt, level, animate)
    }

    /// 這一格的畫面。膠囊完全在工作區以外時是 None
    pub fn frame(&self) -> Option<Frame> {
        let (m, scale) = (&self.motion, if self.dpi > 0 { self.dpi as f32 / 96.0 } else { 1.0 });
        let (half_w, half_h, pad) = (m.width * scale / 2.0, m.height * scale / 2.0, capsule::PAD * scale);
        let cy = -m.lift * scale;
        if cy - half_h >= 0.0 {
            return None;
        }
        let (left, right) = ((-half_w - pad).floor() as i32, (half_w + pad).ceil() as i32);
        let top = (cy - half_h - pad).floor() as i32;
        let bottom = ((cy + half_h + pad).ceil() as i32).min(0);  // 工作區以外的部分不畫
        let size = ((right - left) as usize, (bottom - top) as usize);
        let texts = self.texts.each_ref().map(|t| (!t.cover.is_empty()).then(|| Text { size: t.size, cover: &t.cover }));
        let pixels = capsule::render(m, scale, size, (-left as f32, cy - top as f32), texts);
        Some(Frame { at: (left, top), size, pixels })
    }
}

/// 一行文字，左右不留空白。GDI 不會寫入 alpha，所以在黑底畫白字，再把亮度當成覆蓋率
fn draw_text(label: &str, dpi: i32) -> Option<Label> {
    let mut text: Vec<u16> = label.encode_utf16().collect();
    // SAFETY: 字型在換下之後才刪除
    unsafe {
        let height = MulDiv(TEXT_BOX, dpi, 96);
        let font = font(MulDiv(TEXT_PT * FINE, dpi, 72), FW_NORMAL, ANTIALIASED_QUALITY, w!("Microsoft JhengHei UI"));
        let measure = CreateCompatibleDC(None);
        let old = SelectObject(measure, font.into());
        let mut extent = SIZE::default();
        _ = GetTextExtentPoint32W(measure, &text, &mut extent);
        SelectObject(measure, old);
        _ = DeleteDC(measure);
        let width = (extent.cx + FINE - 1) / FINE;
        let result = Canvas::new(width * FINE, height * FINE).ok().map(|mut big| {
            let old = SelectObject(big.dc, font.into());
            SetTextColor(big.dc, COLORREF(0xFF_FFFF));
            SetBkMode(big.dc, TRANSPARENT);
            let mut area = RECT { left: 0, top: 0, right: width * FINE, bottom: height * FINE };
            DrawTextW(big.dc, &mut text, &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(big.dc, old);
            Label { size: (width as usize, height as usize), cover: shrink(big.pixels(), width as usize, height as usize) }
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

/// `near` 所在螢幕的下方中央、工作區底部與 DPI
fn anchor(near: HWND) -> (i32, i32, i32) {
    // SAFETY: near 可以是無效的視窗，這時使用主螢幕
    let (work, dpi) = work_area(unsafe { MonitorFromWindow(near, MONITOR_DEFAULTTOPRIMARY) });
    ((work.left + work.right) / 2, work.bottom, dpi)
}

fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    // SAFETY: on 的型別符合 SPI_GETCLIENTAREAANIMATION
    unsafe { _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&raw mut on as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    on.as_bool()
}
