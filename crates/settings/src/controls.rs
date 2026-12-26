//! 控制項的外觀。控制項本身是標準的按鈕與快捷鍵欄位，狀態也存在控制項裡，這裡只負責畫
use crate::{
    paint::{Surface, mix},
    theme::{Palette, RAIL_SELECTED, RAIL_TEXT, SUN},
    window::{FONT, FONT_SIZES, NAV, NAV_LAST, OUTSET, PAGE, PAGE_SIZES, SAVE, SWITCHES, Ui, ui},
};
use common::{Hotkey, gdi};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::WindowsProgramming::MulDiv,
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::{GetFocus, GetKeyState, IsWindowEnabled, MOD_CONTROL, RegisterHotKey, SetFocus, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT, VK_SPACE},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub struct Fonts {
    pub body: HFONT,
    pub strong: HFONT,
    pub title: HFONT,
}

impl Fonts {
    /// 用到程式結束，所以不釋放
    pub fn new(dpi: i32) -> Fonts {
        // SAFETY: 純計算
        let font = |pt: i32, weight: FONT_WEIGHT| gdi::font(unsafe { MulDiv(pt, dpi, 72) }, weight, CLEARTYPE_QUALITY, w!("Microsoft JhengHei UI"));
        Fonts { body: font(10, FW_NORMAL), strong: font(10, FW_BOLD), title: font(14, FW_BOLD) }
    }
}

enum Kind {
    /// 側欄的分頁
    Nav,
    /// 一排數字的第幾個、共幾個
    Number(i32, i32),
    Switch,
    Button { main: bool },
}

fn kind(id: i32) -> Kind {
    match id {
        NAV..=NAV_LAST => Kind::Nav,
        PAGE..FONT => Kind::Number(id - PAGE, PAGE_SIZES as i32),
        FONT.. => Kind::Number(id - FONT, FONT_SIZES.len() as i32),
        _ if SWITCHES.iter().any(|s| s.0 == id) => Kind::Switch,
        _ => Kind::Button { main: id == SAVE },
    }
}

/// 正在畫的控制項
struct Look<'a> {
    ui: &'a Ui,
    p: Palette,
    w: i32,
    h: i32,
    on: bool,
    hot: bool,
    pressed: bool,
    focused: bool,
}

/// 回應按鈕的 NM_CUSTOMDRAW：全部自己畫，系統不用再畫
pub fn draw(ui: &Ui, n: &NMCUSTOMDRAW) -> LRESULT {
    let hwnd = n.hdr.hwndFrom;
    if n.dwDrawStage != CDDS_PREERASE && n.dwDrawStage != CDDS_PREPAINT {
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    let r = client(hwnd);
    let send = |msg| {
        // SAFETY: hwnd 是正在通知我們的按鈕
        unsafe { SendMessageW(hwnd, msg, None, None) }.0 as u32
    };
    let state = send(BM_GETSTATE);
    let look = Look { ui, p: ui.palette(), w: r.right, h: r.bottom, on: send(BM_GETCHECK) == BST_CHECKED.0, hot: state & BST_HOT != 0, pressed: state & BST_PUSHED != 0, focused: focused(hwnd) };
    if let Ok(mut s) = Surface::new(r.right, r.bottom) {
        s.clear(look.p.bg);
        let text = window_text(hwnd);
        match kind(n.hdr.idFrom as i32) {
            Kind::Nav => look.nav(&mut s, &text, hwnd),
            Kind::Number(i, count) => look.number(&mut s, &text, i, count),
            Kind::Switch => look.switch(&mut s, &text),
            // SAFETY: 只查詢狀態
            Kind::Button { main } => look.button(&mut s, &text, main, unsafe { IsWindowEnabled(hwnd) }.as_bool()),
        }
        s.present(n.hdc, 0, 0);
    }
    LRESULT(CDRF_SKIPDEFAULT as isize)
}

impl Look<'_> {
    fn px(&self, v: i32) -> i32 {
        self.ui.px(v)
    }

    fn one(&self) -> i32 {
        self.px(1).max(1)
    }

    /// 滑鼠停在上面或按下時，顏色往文字的顏色靠近一點
    fn touch(&self, color: u32) -> u32 {
        mix(color, self.p.fg, if self.pressed { 0.14 } else if self.hot { 0.06 } else { 0.0 })
    }

    fn nav(&self, s: &mut Surface, text: &str, hwnd: HWND) {
        let (ui, p) = (self.ui, self.p);
        let mut at = [POINT::default()];
        // SAFETY: 兩個視窗都有效
        unsafe { _ = MapWindowPoints(Some(hwnd), GetParent(hwnd).ok(), &mut at) };
        ui.with_rail(|rail| s.copy(rail, at[0].x, at[0].y));
        let whole = [0, 0, self.w, self.h];
        if p.contrast && self.on {
            s.round(whole, 0.0, p.acc, 1.0);
        } else if self.on || self.hot {
            s.round(whole, 0.0, RAIL_SELECTED, if self.on { 0.10 } else { 0.06 });
        }
        if self.on && !p.contrast {
            s.round([-self.px(3), self.px(7), self.px(5), self.h - self.px(7)], self.px(3) as f32, SUN, 1.0);
        }
        let color = match (p.contrast, self.on) {
            (true, true) => p.on_acc,
            (true, false) => p.fg,
            (false, true) => RAIL_SELECTED,
            (false, false) => RAIL_TEXT,
        };
        if self.focused {
            s.outline([self.px(9), self.px(4), self.w - self.px(6), self.h - self.px(4)], self.px(5) as f32, self.px(2), color);
        }
        s.text(if self.on { ui.fonts.strong } else { ui.fonts.body }, color, [self.px(24), 0, self.w, self.h], text, DT_LEFT);
    }

    /// 整排數字共用一個外框，每個按鈕各畫自己的那一段
    fn number(&self, s: &mut Surface, text: &str, i: i32, count: i32) {
        let p = self.p;
        let group = [-i * self.w, 0, (count - i) * self.w, self.h];
        s.frame(group, self.px(5) as f32, self.one(), p.edge, self.touch(p.field));
        if self.on {
            s.round(group, self.px(5) as f32, p.acc, 1.0);
        }
        let color = if self.on { p.on_acc } else { p.fg };
        if self.focused {
            s.outline([self.px(3), self.px(3), self.w - self.px(3), self.h - self.px(3)], self.px(3) as f32, self.px(2), color);
        }
        s.text(if self.on { self.ui.fonts.strong } else { self.ui.fonts.body }, color, [0, 0, self.w, self.h], text, DT_CENTER);
    }

    fn switch(&self, s: &mut Surface, text: &str) {
        let p = self.p;
        let out = self.px(OUTSET);
        if self.focused {
            s.outline([0, self.one(), self.w, self.h - self.one()], self.px(6) as f32, self.px(2), p.acc);
        }
        let (w, h) = (self.px(38), self.px(20));
        let (left, top) = (self.w - out - w, (self.h - h) / 2);
        let track = [left, top, left + w, top + h];
        // 圓鈕的位置也不同，不只靠顏色分辨
        let size = self.px(12);
        let (knob, color) = if self.on { (left + w - self.px(16), p.on_acc) } else { (left + self.px(4), p.edge) };
        if self.on {
            s.round(track, h as f32, self.touch(p.acc), 1.0);
        } else {
            s.frame(track, h as f32, self.one(), p.edge, self.touch(p.field));
        }
        s.round([knob, top + (h - size) / 2, knob + size, top + (h - size) / 2 + size], size as f32, color, 1.0);
        s.text(self.ui.fonts.body, p.fg, [out, 0, left - self.px(12), self.h], text, DT_LEFT);
    }

    fn button(&self, s: &mut Surface, text: &str, main: bool, enabled: bool) {
        let p = self.p;
        let (edge, fill, color) = match (enabled, main) {
            (false, _) => (p.line, p.bg, p.dim),
            (true, true) => (self.touch(p.acc), self.touch(p.acc), p.on_acc),
            (true, false) => (p.edge, self.touch(p.field), p.fg),
        };
        let (whole, radius) = ([0, 0, self.w, self.h], self.px(5) as f32);
        s.frame(whole, radius, self.one(), edge, fill);
        if self.focused {
            let inset = if main { self.px(3) } else { 0 };
            s.outline([inset, inset, self.w - inset, self.h - inset], radius, self.px(2), if main { p.on_acc } else { p.acc });
        }
        s.text(if main { self.ui.fonts.strong } else { self.ui.fonts.body }, color, whole, text, DT_CENTER);
    }
}

// ---------------------------------------------------------------- 快捷鍵欄位
/// Windows 的中文輸入法用 Ctrl + 空白鍵切換，欄位收不到這個組合的按鍵訊息。
/// 所以焦點在欄位時先把它註冊成快捷鍵，改收 WM_HOTKEY
const CTRL_SPACE: i32 = 1;

/// 放開焦點時的註冊。檢查快捷鍵有沒有被其他程式使用之前也要呼叫，否則會查到自己
pub fn release_ctrl_space(field: HWND) {
    // SAFETY: 只移除這個欄位註冊的快捷鍵；沒有註冊時會失敗，不影響結果
    unsafe { _ = UnregisterHotKey(Some(field), CTRL_SPACE) };
}

/// 系統的快捷鍵欄位不接受空白鍵，所以由這裡填入。`mods` 是 `HOTKEYF_*`
fn set_space(field: HWND, mods: u32) {
    // SAFETY: field 屬於這個執行緒
    unsafe { SendMessageW(field, HKM_SETHOTKEY, Some(WPARAM((mods << 8 | VK_SPACE.0 as u32) as usize)), None) };
}

/// 快捷鍵欄位的系統外觀沒有深色，也不能改字型以外的樣子，所以攔截它的繪製，畫成一顆一顆的按鍵
pub fn draw_as_keycaps(hwnd: HWND) {
    // SAFETY: hwnd 剛建立；keycaps_proc 用到視窗消失為止
    unsafe {
        _ = SetWindowSubclass(hwnd, Some(keycaps_proc), 1, 0);
        _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);   // 重新計算，拿掉系統的外框
    }
}

unsafe extern "system" fn keycaps_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    // SAFETY: 參數原樣轉交；繪製使用標準的流程
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                if let Some(ui) = ui() {
                    keycaps(ui, hwnd, dc);
                }
                _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_NCCALCSIZE | WM_NCPAINT => return LRESULT(0), // 沒有外框
            WM_LBUTTONDOWN => _ = SetFocus(Some(hwnd)),
            WM_KEYDOWN | WM_SYSKEYDOWN if w.0 == VK_SPACE.0 as usize => {
                let held = |key: VIRTUAL_KEY, flag: u32| if GetKeyState(key.0 as i32) < 0 { flag } else { 0 };
                let mods = held(VK_CONTROL, HOTKEYF_CONTROL) | held(VK_MENU, HOTKEYF_ALT) | held(VK_SHIFT, HOTKEYF_SHIFT);
                if mods != 0 {
                    set_space(hwnd, mods);
                    return LRESULT(0);
                }
            }
            WM_SYSCHAR if w.0 == VK_SPACE.0 as usize => return LRESULT(0),   // Alt + 空白鍵不開啟視窗的選單
            WM_HOTKEY => {
                set_space(hwnd, HOTKEYF_CONTROL);
                return LRESULT(0);
            }
            WM_SETFOCUS => _ = RegisterHotKey(Some(hwnd), CTRL_SPACE, MOD_CONTROL, VK_SPACE.0 as u32),
            WM_KILLFOCUS => release_ctrl_space(hwnd),
            _ => {}
        }
        let result = DefSubclassProc(hwnd, msg, w, l);
        match msg {
            WM_SETFOCUS => _ = DestroyCaret(),               // 按鍵裡沒有游標的位置
            WM_KILLFOCUS | WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP | HKM_SETHOTKEY => {}
            _ => return result,
        }
        _ = InvalidateRect(Some(hwnd), None, false);
        result
    }
}

fn keycaps(ui: &Ui, hwnd: HWND, dc: HDC) {
    let r = client(hwnd);
    let Ok(mut s) = Surface::new(r.right, r.bottom) else { return };
    let (p, px) = (ui.palette(), |v| ui.px(v));
    // SAFETY: 只查詢這個控制項
    let (value, typing) = unsafe { (SendMessageW(hwnd, HKM_GETHOTKEY, None, None).0 as i32 & 0xFFFF, GetFocus() == hwnd) };
    s.clear(p.bg);
    if typing {
        s.frame([0, 0, r.right, r.bottom], px(5) as f32, px(2), p.acc, p.field);
    }
    let mut right = r.right - if typing { px(7) } else { 0 };
    let (top, bottom, font) = (px(5), r.bottom - px(5), ui.fonts.body);
    if value & 0xFF == 0 {
        s.text(font, p.dim, [0, 0, right, r.bottom], "按下新的組合", DT_RIGHT);
    } else {
        let text = Hotkey::describe(value as u16);
        for key in text.rsplit(" + ") {
            let w = (s.text_width(font, key) + px(16)).max(px(28));
            let cap = [right - w, top, right, bottom];
            s.round(cap, px(5) as f32, p.edge, 1.0);
            // 下緣較厚，看起來是鍵帽
            s.round([cap[0] + px(1), top + px(1), right - px(1), bottom - px(3)], px(4) as f32, p.field, 1.0);
            s.text(font, p.fg, [cap[0], top, right, bottom - px(2)], key, DT_CENTER);
            right -= w + px(5);
        }
    }
    s.present(dc, 0, 0);
}

// ---------------------------------------------------------------- 查詢
fn client(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: r 是有效的輸出位置
    unsafe { _ = GetClientRect(hwnd, &mut r) };
    r
}

fn window_text(hwnd: HWND) -> String {
    let mut text = [0; 128];
    // SAFETY: 長度由 text 決定
    let len = unsafe { GetWindowTextW(hwnd, &mut text) };
    String::from_utf16_lossy(&text[..len as usize])
}

/// 要不要畫焦點框。用滑鼠操作時系統會要求隱藏
fn focused(hwnd: HWND) -> bool {
    // SAFETY: 只查詢狀態
    unsafe { GetFocus() == hwnd && SendMessageW(hwnd, WM_QUERYUISTATE, None, None).0 as u32 & UISF_HIDEFOCUS == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;

    /// 依序送出按下與放開的訊息，回傳欄位的內容。不送出真實按鍵
    fn type_into(field: HWND, held: &[VIRTUAL_KEY], key: VIRTUAL_KEY) -> u16 {
        let alt_only = held.contains(&VK_MENU) && !held.contains(&VK_CONTROL);
        let (down, up, context) = if alt_only { (WM_SYSKEYDOWN, WM_SYSKEYUP, 1 << 29) } else { (WM_KEYDOWN, WM_KEYUP, 0) };
        let mut state = [0u8; 256];
        held.iter().for_each(|k| state[k.0 as usize] = 0x80);
        // SAFETY: 只改變這個執行緒的按鍵狀態，視窗也屬於這個執行緒
        unsafe {
            SetKeyboardState(&state).unwrap();
            SendMessageW(field, down, Some(WPARAM(key.0 as usize)), Some(LPARAM(1 | context)));
            SendMessageW(field, up, Some(WPARAM(key.0 as usize)), Some(LPARAM(1 | context | 0xC000_0000)));
            SetKeyboardState(&[0; 256]).unwrap();
            held.iter().for_each(|k| _ = SendMessageW(field, WM_KEYUP, Some(WPARAM(k.0 as usize)), Some(LPARAM(1 | 0xC000_0000))));
            SendMessageW(field, HKM_GETHOTKEY, None, None).0 as u16
        }
    }

    fn field() -> HWND {
        let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_HOTKEY_CLASS };
        // SAFETY: 隱藏的視窗，測試的執行緒結束時由系統收回
        let hwnd = unsafe {
            _ = InitCommonControlsEx(&controls);
            CreateWindowExW(Default::default(), HOTKEY_CLASSW, w!(""), WS_POPUP, 0, 0, 100, 30, None, None, None, None).unwrap()
        };
        draw_as_keycaps(hwnd);
        hwnd
    }

    #[test]
    fn hotkey_field_accepts_space_with_modifiers() {
        let f = field();
        for (held, value) in [(&[VK_CONTROL][..], 0x0220), (&[VK_MENU], 0x0420), (&[VK_CONTROL, VK_MENU], 0x0620), (&[VK_CONTROL, VK_SHIFT], 0x0320)] {
            assert_eq!(type_into(f, held, VK_SPACE), value, "{}", Hotkey::describe(value));
        }
        assert_eq!(type_into(f, &[VK_CONTROL], VK_K), 0x024B, "其他按鍵照常使用");
        assert_eq!(type_into(f, &[], VK_SPACE) & 0xFF00, 0, "單獨的空白鍵不會變成快捷鍵");
    }

    /// Windows 的中文輸入法用 Ctrl + 空白鍵切換，欄位收不到按鍵訊息，所以改收 WM_HOTKEY
    #[test]
    fn hotkey_field_accepts_ctrl_space_taken_by_the_input_method() {
        let f = field();
        // SAFETY: 視窗屬於這個執行緒
        let value = unsafe {
            SendMessageW(f, WM_HOTKEY, Some(WPARAM(1)), Some(LPARAM(0x20 << 16 | MOD_CONTROL.0 as isize)));
            SendMessageW(f, HKM_GETHOTKEY, None, None).0 as u16
        };
        assert_eq!(value, 0x0220);
    }
}
