//! 候選窗與補字窗：GDI 繪製，不搶焦點，支援每螢幕 DPI 與深色模式。
//!
//! 顯示、隱藏、摧毀視窗都會同步送訊息回 `proc`，所以呼叫這些函式時不能借用 `state`。
use common::{gdi, theme_is_dark};
use std::{
    cell::{Cell, RefCell},
    mem::ManuallyDrop,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::{Rc, Weak},
    sync::Mutex,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{LibraryLoader::*, WindowsProgramming::MulDiv},
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

const CLASS: PCWSTR = w!("ChuanyeCandidateWindow");
/// 補字窗上的按鍵標示
const TAB: &str = "Tab";
/// 計時器的編號
const WAKE: usize = 1;

#[derive(Clone, Default)]
pub struct CandItem {
    pub text: String,
    pub learned: bool,
}

#[derive(Clone, Default)]
pub struct CandView {
    /// 標題列：正在選哪個音（例如 ㄕˋ ㄐㄧㄝˋ）
    pub reading: String,
    /// 展開時是全部候選，否則只有第一頁
    pub items: Vec<CandItem>,
    /// 一頁的字數；一頁排成一欄
    pub rows: usize,
    pub sel: usize,
    /// 全部候選的頁數，包含沒有顯示的
    pub pages: usize,
    /// 補字窗的各列，選取列顯示 Tab
    pub hints: Vec<String>,
    /// None 跟隨系統；預覽時指定深淺色
    pub dark: Option<bool>,
}

impl CandView {
    /// 一欄的列數
    fn column(&self) -> usize {
        self.rows.max(1)
    }
    /// 視窗的列數；候選不足一欄時比較少
    fn height(&self) -> usize {
        self.items.len().min(self.column())
    }
}

/// 使用者在視窗上的滑鼠操作
pub enum Action {
    /// `items` 或 `hints` 的索引
    Pick(usize),
    /// -1 / +1
    Page(i32),
    /// `wake_after` 的時間到了
    Wake,
}

pub struct CandWindow(Rc<Window>);

struct Window {
    hwnd: Cell<HWND>,
    owner: Cell<HWND>,
    state: RefCell<State>,
    on_action: Box<dyn Fn(Action)>,
}

#[derive(Default)]
struct State {
    view: CandView,
    fonts: Option<Fonts>,
    dpi: i32,
    row_h: i32,
    /// 看得到的欄
    cols: Vec<Column>,
    w: i32,
    h: i32,
    num_w: i32,
    head_h: i32,
    foot_h: i32,
    pad: i32,
}

struct Column {
    page: usize,
    x: i32,
    w: i32,
}

struct Fonts {
    dpi: i32,
    pt: i32,
    main: Font,
    small: Font,
    digit: Font,
}

struct Font(HFONT);

impl Font {
    fn new(pt: i32, dpi: i32, weight: FONT_WEIGHT, face: PCWSTR) -> Font {
        // SAFETY: 純計算
        Font(gdi::font(unsafe { MulDiv(pt, dpi, 72) }, weight, CLEARTYPE_QUALITY, face))
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        // SAFETY: 字型由 Font 獨占，每次繪製後都會從 DC 換下
        unsafe { _ = DeleteObject(self.0.into()) };
    }
}

/// 這個模組（DLL；預覽程式則是 exe）的位址
pub fn instance() -> HINSTANCE {
    static ANCHOR: u8 = 0;
    let mut m = HMODULE::default();
    // SAFETY: ANCHOR 在這個模組裡；不增加參考計數
    unsafe { _ = GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(&raw const ANCHOR as _), &mut m) };
    m.into()
}

/// 視窗類別由所有 `CandWindow` 共用。最後一個消失時註銷，DLL 卸載後才不會留下失效的視窗程序。
static CLASS_USERS: Mutex<usize> = Mutex::new(0);

impl CandWindow {
    pub fn new(on_action: impl Fn(Action) + 'static) -> CandWindow {
        let mut users = CLASS_USERS.lock().unwrap_or_else(|e| e.into_inner());
        if *users == 0 {
            // SAFETY: proc 的簽章正確，類別名稱是常數
            unsafe {
                RegisterClassExW(&WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    style: CS_IME | CS_DROPSHADOW,
                    lpfnWndProc: Some(proc),
                    hInstance: instance(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: CLASS,
                    ..Default::default()
                })
            };
        }
        *users += 1;
        CandWindow(Rc::new(Window { hwnd: Default::default(), owner: Default::default(), state: Default::default(), on_action: Box::new(on_action) }))
    }

    pub fn visible(&self) -> bool {
        let h = self.0.hwnd.get();
        // SAFETY: 只查詢視窗狀態
        !h.is_invalid() && unsafe { IsWindowVisible(h) }.as_bool()
    }

    pub fn hide(&self) {
        let h = self.0.hwnd.get();
        if !h.is_invalid() {
            // SAFETY: h 由這個執行緒建立
            unsafe { _ = ShowWindow(h, SW_HIDE) };
        }
    }

    pub fn destroy(&self) {
        let h = self.0.hwnd.take();
        if !h.is_invalid() {
            // SAFETY: h 由這個執行緒建立
            unsafe { _ = DestroyWindow(h) };
        }
    }

    /// 確定視窗存在，而且屬於 `owner`；不顯示它
    fn ensure(&self, owner: HWND) -> bool {
        if owner != self.0.owner.get() {
            self.destroy();                                  // 換了視窗：重建以取得正確的 owner 與 z-order
        }
        !self.0.hwnd.get().is_invalid() || self.create(owner)
    }

    /// 過 `ms` 毫秒後收到一次 [`Action::Wake`]；重複呼叫時重新計時
    pub fn wake_after(&self, owner: HWND, ms: u32) {
        if self.ensure(owner) {
            // SAFETY: 視窗屬於這個執行緒，摧毀時計時器一起消失
            unsafe { SetTimer(Some(self.0.hwnd.get()), WAKE, ms, None) };
        }
    }

    /// `caret` 是正在選的字在螢幕上的位置
    pub fn show(&self, owner: HWND, caret: RECT, view: CandView, pt: i32) {
        let win = &self.0;
        if !self.ensure(owner) {
            return;
        }
        let h = win.hwnd.get();
        // SAFETY: h 屬於這個執行緒；借用 state 的區塊只呼叫不送訊息的函式
        unsafe {
            let (work, dpi) = gdi::work_area(MonitorFromRect(&caret, MONITOR_DEFAULTTONEAREST));
            let (x, y, w, ht) = {
                let mut s = win.state.borrow_mut();
                s.view = view;
                s.dpi = dpi;
                s.use_fonts(pt);
                let dc = GetDC(Some(h));
                s.layout(dc, work.right - work.left);
                ReleaseDC(Some(h), dc);
                let mut y = caret.bottom + s.px(6);
                if y + s.h > work.bottom {
                    y = caret.top - s.h - s.px(4);           // 下方放不下就放上方
                }
                // 候選字與文件中的字左緣對齊
                let x = (caret.left - s.num_w).clamp(work.left, work.left.max(work.right - s.w));
                (x, y.clamp(work.top, work.top.max(work.bottom - s.h)), s.w, s.h)
            };
            _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, w, ht, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            _ = InvalidateRect(Some(h), None, false);
            _ = UpdateWindow(h);
        }
    }

    fn create(&self, owner: HWND) -> bool {
        let win = &self.0;
        // SAFETY: Weak 的指標交給視窗保管，WM_NCDESTROY 時收回
        let h = unsafe {
            CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, CLASS, w!(""), WS_POPUP, 0, 0, 1, 1, Some(owner), None, Some(instance()), Some(Rc::as_ptr(win) as _))
        };
        let Ok(h) = h else { return false };
        self.destroy();                                      // 建立期間若重入而先建了一個，只留新的
        win.hwnd.set(h);
        win.owner.set(owner);
        let round = DWMWCP_ROUNDSMALL;
        // SAFETY: 屬性大小正確；舊版 Windows 不支援時會失敗，不影響使用
        unsafe { _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &raw const round as _, size_of_val(&round) as u32) };
        true
    }

    #[allow(dead_code)]                                      // 預覽程式與測試使用
    pub fn hwnd(&self) -> HWND {
        self.0.hwnd.get()
    }
}
impl Drop for CandWindow {
    fn drop(&mut self) {
        self.destroy();
        let mut users = CLASS_USERS.lock().unwrap_or_else(|e| e.into_inner());
        *users -= 1;
        if *users == 0 {
            // SAFETY: 已經沒有這個類別的視窗
            unsafe { _ = UnregisterClassW(CLASS, Some(instance())) };
        }
    }
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// # Safety
/// `dc` 必須有效
unsafe fn extent(dc: HDC, s: &str) -> SIZE {
    let mut z = SIZE::default();
    unsafe { _ = GetTextExtentPoint32W(dc, &utf16(s), &mut z) };
    z
}

/// 圓角矩形。GDI 不做反鋸齒，所以四個角逐點和底色 `under` 混合
///
/// # Safety
/// `dc` 必須有效
unsafe fn round_rect(dc: HDC, r: RECT, radius: i32, color: COLORREF, under: COLORREF) {
    let radius = radius.min((r.right - r.left) / 2).min((r.bottom - r.top) / 2).max(0);
    let mix = |t: f32| COLORREF(gdi::mix(under.0, color.0, t));
    unsafe {
        SetBkColor(dc, color);
        for body in [RECT { left: r.left + radius, right: r.right - radius, ..r }, RECT { top: r.top + radius, bottom: r.bottom - radius, ..r }] {
            _ = ExtTextOutW(dc, 0, 0, ETO_OPAQUE, Some(&body), PCWSTR::null(), 0, None);
        }
        for y in 0..radius {
            for x in 0..radius {
                let (dx, dy) = ((radius - x) as f32 - 0.5, (radius - y) as f32 - 0.5);
                let c = mix((radius as f32 - dx.hypot(dy) + 0.5).clamp(0.0, 1.0));
                for (px, py) in [(r.left + x, r.top + y), (r.right - 1 - x, r.top + y), (r.left + x, r.bottom - 1 - y), (r.right - 1 - x, r.bottom - 1 - y)] {
                    _ = SetPixelV(dc, px, py, c);
                }
            }
        }
    }
}

impl State {
    /// 96 DPI 的像素換算成目前的 DPI
    fn px(&self, v: i32) -> i32 {
        // SAFETY: 純計算
        unsafe { MulDiv(v, self.dpi, 96) }
    }

    fn use_fonts(&mut self, pt: i32) {
        let dpi = self.dpi;
        if self.fonts.as_ref().is_some_and(|f| (f.dpi, f.pt) == (dpi, pt)) {
            return;
        }
        let ui = w!("Microsoft JhengHei UI");
        self.fonts = Some(Fonts {
            dpi,
            pt,
            main: Font::new(pt, dpi, FW_NORMAL, ui),
            small: Font::new((pt * 5 / 8).max(10), dpi, FW_NORMAL, ui),
            digit: Font::new((pt * 3 / 4).max(10), dpi, FW_SEMIBOLD, w!("Segoe UI")),
        });
    }

    /// # Safety
    /// `dc` 必須有效
    unsafe fn layout(&mut self, dc: HDC, max_w: i32) {
        let Some(f) = &self.fonts else { return };
        let v = &self.view;
        unsafe {
            let old = SelectObject(dc, f.main.0.into());
            let mut tm = TEXTMETRICW::default();
            _ = GetTextMetricsW(dc, &mut tm);
            if !v.hints.is_empty() {
                let text = v.hints.iter().map(|s| extent(dc, s).cx).max().unwrap_or(0);
                SelectObject(dc, f.small.0.into());
                let tab = extent(dc, TAB).cx;
                SelectObject(dc, old);
                (self.pad, self.head_h, self.foot_h) = (self.px(3), 0, 0);
                self.row_h = tm.tmHeight + self.px(if v.hints.len() == 1 { 2 } else { 6 });
                self.num_w = self.px(7);                     // 補字的左緣對齊游標
                self.w = (self.num_w + text + self.px(10) + tab + self.px(8) + self.num_w).min(max_w);
                self.h = self.row_h * v.hints.len() as i32 + self.pad * 2;
                return;
            }
            let rows = v.column();
            // 有 ● 的欄才留 ● 的位置
            let texts: Vec<i32> = v.items.chunks(rows).map(|c| c.iter().map(|i| extent(dc, &i.text).cx).max().unwrap_or(0) + self.px(if c.iter().any(|i| i.learned) { 32 } else { 18 })).collect();
            SelectObject(dc, f.digit.0.into());
            let digit_w = extent(dc, "8").cx;
            SelectObject(dc, f.small.0.into());
            let head = if v.reading.is_empty() { SIZE::default() } else { extent(dc, &v.reading) };
            let foot = if v.pages > 1 { extent(dc, &format!("{0} / {0}", v.pages)) } else { SIZE::default() };
            SelectObject(dc, old);

            self.pad = self.px(6);
            self.row_h = tm.tmHeight + self.px(8);
            self.num_w = digit_w + self.px(24);
            self.head_h = if v.reading.is_empty() { 0 } else { head.cy + self.px(6) };
            self.foot_h = if v.pages > 1 { foot.cy + self.px(10) } else { 0 };
            self.h = self.head_h + self.row_h * v.height() as i32 + self.foot_h + self.pad * 2;
            let widths: Vec<i32> = texts.iter().map(|t| self.num_w + t).collect();
            let min_w = (head.cx + self.px(28)).max(foot.cx + self.px(72)).max(self.px(120));
            // 螢幕放不下所有欄時，從左邊開始捲動，直到看得到正在選的那一欄
            let page = v.sel / rows;
            let first = (0..page).find(|&f| widths[f..=page].iter().sum::<i32>() <= max_w).unwrap_or(page);
            let mut x = 0;
            let cols = (first..).zip(&widths[first..]).map_while(|(page, &w)| {
                let c = Column { page, x, w };
                x += w;
                (x <= max_w || page == first).then_some(c)
            });
            self.cols = cols.collect();
            // 捲動時寬度不變
            self.w = if self.cols.len() < widths.len() { max_w } else { x.max(min_w) };
            if let [only] = &mut self.cols[..] {
                only.w = self.w;
            }
        }
    }

    /// 配色和 logo、設定視窗相同：每一欄是一道水流，選到的字是水面上的陽光，也是游標。
    /// 所有文字對背景的對比都 >= 4.5:1（WCAG AA），候選字本身 >= 7:1；由 tests/check_contrast.py 檢查
    ///
    /// # Safety
    /// `dc` 必須有效
    unsafe fn paint(&self, dc: HDC) {
        let Some(f) = &self.fonts else { return };
        let v = &self.view;
        let is_dark = v.dark.unwrap_or_else(|| theme_is_dark(w!("AppsUseLightTheme")));
        let pick = |dark: (u8, u8, u8), light: (u8, u8, u8)| {
            let (r, g, b) = if is_dark { dark } else { light };
            COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
        };
        let bg = pick((16, 32, 44), (252, 254, 254));
        let fg = pick((237, 245, 248), (11, 34, 54));
        let dim = pick((163, 184, 196), (75, 98, 114));
        // 數字鍵會選的那一欄
        let lane = pick((24, 46, 61), (232, 243, 247));
        // 選到的字
        let hi = pick((12, 90, 130), (11, 90, 140));
        let hi_fg = pick((255, 255, 255), (255, 255, 255));
        let hi_dim = pick((217, 235, 242), (217, 235, 242));
        let sun = pick((255, 207, 77), (255, 207, 77));
        // 學過的字
        let mark = pick((88, 208, 204), (11, 90, 140));
        let edge = pick((53, 80, 95), (190, 207, 216));

        let px = |n| self.px(n);
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        // SAFETY: dc 有效，字型在 self.fonts 裡，字串與矩形在呼叫期間有效
        let fill = |r: RECT, c| unsafe {
            SetBkColor(dc, c);
            _ = ExtTextOutW(dc, 0, 0, ETO_OPAQUE, Some(&r), PCWSTR::null(), 0, None);
        };
        // SAFETY: 同上
        let round = |r: RECT, radius, c, under| unsafe { round_rect(dc, r, px(radius), c, under) };
        // SAFETY: 同上
        let text = |font: &Font, c, mut r: RECT, s: &str, align| unsafe {
            SelectObject(dc, font.0.into());
            SetTextColor(dc, c);
            SetBkMode(dc, TRANSPARENT);
            DrawTextW(dc, &mut utf16(s), &mut r, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        };

        let (w, h) = (self.w, self.h);
        // SAFETY: dc 有效
        let old = unsafe { SelectObject(dc, f.main.0.into()) };
        fill(rect(0, 0, w, h), edge);
        fill(rect(1, 1, w - 1, h - 1), bg);
        let mut top = self.pad;
        if !v.hints.is_empty() {
            // SAFETY: dc 有效
            let tab = px(8) + unsafe {
                SelectObject(dc, f.small.0.into());
                extent(dc, TAB).cx
            };
            let key_y = top + v.sel as i32 * self.row_h;
            let key = rect(w - self.num_w - tab, key_y + px(2), w - self.num_w, key_y + self.row_h - px(2));
            for (i, hint) in v.hints.iter().enumerate() {
                let y = top + i as i32 * self.row_h;
                let color = if i == v.sel && v.hints.len() > 1 { fg } else { dim };
                text(&f.main, color, rect(self.num_w, y, key.left - px(4), y + self.row_h), hint, DT_LEFT | DT_END_ELLIPSIS);
            }
            round(key, 4, lane, bg);
            text(&f.small, dim, key, TAB, DT_CENTER);
            // SAFETY: 還原進入 paint 時的字型
            unsafe { SelectObject(dc, old) };
            return;
        }
        if self.head_h > 0 {
            text(&f.small, dim, rect(px(14), top, w - px(8), top + self.head_h - px(2)), &v.reading, DT_LEFT);
            top += self.head_h;
        }
        let rows = v.column();
        let bottom = top + self.row_h * v.height() as i32;
        let many = self.cols.len() > 1;
        if let Some(c) = self.cols.iter().find(|c| many && c.page == v.sel / rows) {
            round(rect(c.x + px(4), top, c.x + c.w - px(4), bottom), 7, lane, bg);
        }
        let cells = self.cols.iter().flat_map(|c| (c.page * rows..).zip(v.items.chunks(rows).nth(c.page).unwrap_or_default()).map(move |i| (c, i)));
        for (col, (i, item)) in cells {
            let on = i == v.sel;
            let y = top + (i % rows) as i32 * self.row_h;
            let r = rect(col.x + px(4), y, col.x + col.w - px(4), y + self.row_h);
            if on {
                round(r, 7, hi, if many { lane } else { bg });
                // 除了底色再加一筆，不只靠顏色分辨
                round(rect(r.left + px(5), r.top + px(8), r.left + px(8), r.bottom - px(8)), 2, sun, hi);
            }
            if col.page == v.sel / rows {
                // 數字鍵只選這一欄
                text(&f.digit, if on { hi_dim } else { dim }, rect(r.left + px(10), r.top, r.left + self.num_w - px(4), r.bottom), &(i % rows + 1).to_string(), DT_CENTER);
            }
            text(&f.main, if on { hi_fg } else { fg }, rect(r.left + self.num_w, r.top, r.right, r.bottom), &item.text, DT_LEFT);
            if item.learned {
                text(&f.small, if on { hi_dim } else { mark }, rect(r.right - px(22), r.top, r.right - px(4), r.bottom), "●", DT_CENTER);
            }
        }
        if self.foot_h > 0 {
            let r = rect(px(14), bottom + px(4), w - px(14), h - px(4));
            text(&f.main, dim, r, "‹", DT_LEFT);
            text(&f.main, dim, r, "›", DT_RIGHT);
            text(&f.small, dim, r, &format!("{} / {}", v.sel / rows + 1, v.pages), DT_CENTER);
        }
        // SAFETY: old 是這個 dc 原本的字型
        unsafe { SelectObject(dc, old) };
    }

    fn click(&self, x: i32, y: i32) -> Option<Action> {
        if !self.view.hints.is_empty() {
            if !(0..self.w).contains(&x) || !(0..self.h).contains(&y) {
                return None;
            }
            let row = (y - self.pad).max(0).checked_div(self.row_h)? as usize;
            return Some(Action::Pick(row.min(self.view.hints.len() - 1)));
        }
        let top = self.pad + self.head_h;
        let row = (y - top).checked_div(self.row_h).filter(|_| y >= top)? as usize;
        if row < self.view.height() {
            let col = self.cols.iter().find(|c| (c.x..c.x + c.w).contains(&x))?;
            Some(col.page * self.view.column() + row).filter(|&i| i < self.view.items.len()).map(Action::Pick)
        } else if y > self.h - self.foot_h && self.view.pages > 1 {
            Some(Action::Page(if x < self.w / 2 { -1 } else { 1 }))
        } else {
            None
        }
    }
}

impl Window {
    /// 回傳 None 表示交給 DefWindowProc
    fn message(&self, h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let action = match m {
            WM_DESTROY => {
                if self.hwnd.get() == h {
                    self.hwnd.take();                        // owner 被關閉時一起消失
                }
                return None;
            }
            WM_PAINT => {
                // SAFETY: 標準的雙緩衝繪製；GDI 不送訊息，所以可以借用 state
                unsafe {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(h, &mut ps);
                    let s = self.state.borrow();
                    let mem = CreateCompatibleDC(Some(dc));
                    let bm = CreateCompatibleBitmap(dc, s.w, s.h);
                    let old = SelectObject(mem, bm.into());
                    s.paint(mem);
                    _ = BitBlt(dc, 0, 0, s.w, s.h, Some(mem), 0, 0, SRCCOPY);
                    SelectObject(mem, old);
                    _ = DeleteObject(bm.into());
                    _ = DeleteDC(mem);
                    _ = EndPaint(h, &ps);
                }
                return Some(LRESULT(0));
            }
            WM_TIMER if w.0 == WAKE => {
                // SAFETY: 計時器屬於這個視窗
                unsafe { _ = KillTimer(Some(h), WAKE) };
                Some(Action::Wake)
            }
            WM_LBUTTONUP => self.state.borrow().click(l.0 as i16 as i32, (l.0 >> 16) as i16 as i32),
            WM_MOUSEWHEEL => (self.state.borrow().view.pages > 1).then_some(Action::Page(if (w.0 >> 16) as i16 > 0 { -1 } else { 1 })),
            _ => return None,
        };
        if let Some(a) = action {
            (self.on_action)(a);                             // 可能更新、隱藏甚至摧毀這個視窗
        }
        Some(LRESULT(0))
    }
}

/// GWLP_USERDATA 放 `Weak<Window>`：擁有者先消失時，遲來的訊息只會交給 DefWindowProc
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: WM_NCCREATE 的參數是 create() 傳入的指標，當時 Rc 還活著；
    // USERDATA 只由這裡寫入，到 WM_NCDESTROY 才收回
    unsafe {
        match m {
            WM_NCCREATE => {
                let win = (*(l.0 as *const CREATESTRUCTW)).lpCreateParams as *const Window;
                Rc::increment_strong_count(win);
                let weak = Rc::downgrade(&Rc::from_raw(win));
                SetWindowLongPtrW(h, GWLP_USERDATA, weak.into_raw() as _);
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => return LRESULT(1),
            _ => {
                let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Window;
                if !p.is_null() {
                    if m == WM_NCDESTROY {
                        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                        drop(Weak::from_raw(p));
                    } else if let Some(win) = ManuallyDrop::new(Weak::from_raw(p)).upgrade() {
                        // panic 不能穿過視窗程序，否則整個應用程式會中止
                        let r = catch_unwind(AssertUnwindSafe(|| win.message(h, m, w, l))).unwrap_or(Some(LRESULT(0)));
                        if let Some(r) = r {
                            return r;
                        }
                    }
                }
            }
        }
        DefWindowProcW(h, m, w, l)
    }
}
