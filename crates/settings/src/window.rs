//! 設定視窗：左邊是分頁，右邊是目前這一頁的設定。
//! 控制項都是標準的 Win32 控制項，只有外觀由 controls.rs 畫，所以鍵盤操作和螢幕閱讀器照常使用
use crate::{
    controls::{self, Fonts},
    paint::{self, Surface},
    theme::{Palette, RAIL_BOTTOM, RAIL_TOP, swap},
    update_ui, voice_ui,
};
use common::{AppConfig, Hotkey, MAX_PAGE_SIZE, MIN_PAGE_SIZE, config_path, ids::NAME, load_config, save_config, user_dir};
use std::{
    cell::{Cell, OnceCell, RefCell},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
};
use voice::{keys, startup};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::*,
        },
        System::{LibraryLoader::GetModuleHandleW, WindowsProgramming::MulDiv},
        UI::{
            Controls::*,
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            Shell::ShellExecuteW,
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, w},
};

pub const NAV: i32 = 104;
pub const NAV_LAST: i32 = NAV + PAGES.len() as i32 - 1;
const PUNCT: i32 = 116;
const LEARN: i32 = 117;
const LEFT_SHIFT: i32 = 118;
const BEEP: i32 = 119;
const PHRASES: i32 = 130;
const CLEAR_LEARNED: i32 = 131;
pub const SAVE: i32 = 132;
const CANCEL: i32 = 133;
const AUTO_UPDATE: i32 = 134;
const CHECK_NOW: i32 = 135;
const ENGLISH: i32 = 137;
const VOICE: i32 = 138;
const VOICE_KEY: i32 = 139;
const RERANK: i32 = 144;
/// 每頁的候選字、字的大小：每個選項各一個編號
pub const PAGE: i32 = 160;
pub const FONT: i32 = 170;

/// 以下的座標與大小都以 96 DPI 為準。視窗要放得進 1080p、125% 縮放的螢幕
const WIDTH: i32 = 760;
const HEIGHT: i32 = 488;
const RAIL: i32 = 176;
/// 右側內容的左右邊緣
const LEFT: i32 = 206;
const RIGHT: i32 = 730;
/// 底部的儲存與取消
const FOOT: i32 = 429;
/// 一個項目的高度
const ROW: i32 = 48;
/// 控制項比文字往外多出的部分，用來畫鍵盤焦點
pub const OUTSET: i32 = 8;

const PAGES: [&str; 5] = ["選字", "按鍵", "學習", "語音聽寫", "更新"];
const VOICE_PAGE: usize = 3;
/// 每一頁都顯示
const EVERY_PAGE: usize = usize::MAX;

pub const FONT_SIZES: [i32; 7] = [12, 14, 16, 18, 20, 24, 28];
const MIN_PAGE: usize = MIN_PAGE_SIZE;
pub const PAGE_SIZES: usize = MAX_PAGE_SIZE - MIN_PAGE_SIZE + 1;
/// 開關的控制項和對應的設定
pub const SWITCHES: [(i32, fn(&mut AppConfig) -> &mut bool); 8] = [
    (RERANK, |c| &mut c.ed.rerank),
    (LEFT_SHIFT, |c| &mut c.disable_left_shift),
    (ENGLISH, |c| &mut c.english_hint),
    (PUNCT, |c| &mut c.ed.commit_on_punct),
    (BEEP, |c| &mut c.beep),
    (LEARN, |c| &mut c.ed.learn),
    (AUTO_UPDATE, |c| &mut c.update_check),
    (VOICE, |c| &mut c.voice),
];

const PHRASES_TEMPLATE: &str = "\u{FEFF}# 自訂詞：每行一個，格式為「詞 注音 注音 …」，每個字一個注音；一聲不加符號。存檔後切換視窗即生效。\r\n# 範例（去掉開頭的 # 即啟用）：\r\n# 川頁 ㄔㄨㄢ ㄧㄝˋ\r\n";

thread_local! {
    /// 設定視窗。這個程式只開一個，用到結束為止
    static UI: OnceCell<&'static Ui> = const { OnceCell::new() };
}

/// 開關對應的設定
fn flag(c: &mut AppConfig, id: i32) -> &mut bool {
    let (_, field) = SWITCHES.iter().find(|s| s.0 == id).expect("不是開關");
    field(c)
}

pub fn run() {
    let class = w!("ChuanyeSettings");
    // SAFETY: 視窗與訊息迴圈都在這個執行緒；字串都是靜態的或在呼叫期間有效
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default().into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default(),
            ..Default::default()
        });
        let title = HSTRING::from(format!("{NAME} 設定"));
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), class, &title, WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, None, None, Some(instance), None) else { return };
        let ui: &Ui = Box::leak(Box::new(Form::new(hwnd).build(&mut load_config())));
        UI.with(|cell| cell.set(ui)).unwrap_or_else(|_| unreachable!());
        ui.apply_palette();
        ui.show_page(0);
        // 按 Tab 或方向鍵以後才顯示焦點框。使用者在 Windows 設定「一律顯示」時不隱藏
        let mut always = BOOL(0);
        _ = SystemParametersInfoW(SPI_GETKEYBOARDCUES, 0, Some(&raw mut always as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        if !always.as_bool() {
            SendMessageW(hwnd, WM_CHANGEUISTATE, Some(WPARAM((UISF_HIDEFOCUS << 16 | UIS_SET) as usize)), None);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// 設定視窗的狀態。訊息可能重入（例如切換分頁時會重畫），所以只用 Cell 和 RefCell，借用時不送訊息
pub struct Ui {
    hwnd: HWND,
    pub dpi: i32,
    pub fonts: Fonts,
    palette: Cell<Palette>,
    /// 視窗底色的筆刷
    brush: Cell<HBRUSH>,
    rail: RefCell<Option<Surface>>,
    /// 控制項與所在的分頁
    items: Vec<(HWND, usize)>,
    /// 分隔線：分頁與高度
    lines: Vec<(usize, i32)>,
    page: Cell<usize>,
    /// 視窗失去焦點以前，焦點所在的控制項
    focus: Cell<HWND>,
}

impl Ui {
    pub fn px(&self, v: i32) -> i32 {
        // SAFETY: 純計算
        unsafe { MulDiv(v, self.dpi, 96) }
    }

    pub fn area(&self, a: [i32; 4]) -> [i32; 4] {
        a.map(|v| self.px(v))
    }

    pub fn palette(&self) -> Palette {
        self.palette.get()
    }

    /// 側欄的圖，切換配色時會重新畫
    pub fn with_rail(&self, f: impl FnOnce(&Surface)) {
        if let Some(rail) = &*self.rail.borrow() {
            f(rail);
        }
    }

    fn show_page(&self, page: usize) {
        self.page.set(page);
        // SAFETY: 控制項都由 Form 建立
        unsafe {
            let _ = CheckRadioButton(self.hwnd, NAV, NAV_LAST, NAV + page as i32);
            for &(item, at) in self.items.iter().filter(|i| i.1 != EVERY_PAGE) {
                let _ = ShowWindow(item, if at == page { SW_SHOWNA } else { SW_HIDE });
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// 套用 `palette`：標題列、筆刷、側欄，再重畫整個視窗
    fn apply_palette(&self) {
        let p = self.palette();
        let rail = if p.contrast { paint::rail(self.px(RAIL), self.px(HEIGHT), p.bg, p.bg, None) } else { paint::rail(self.px(RAIL), self.px(HEIGHT), RAIL_TOP, RAIL_BOTTOM, Some((self.px(-18), self.px(212)))) };
        self.rail.replace(rail.ok());
        // SAFETY: 舊的筆刷由這裡建立，換掉之後才刪除。Windows 10 沒有標題列顏色，設定失敗時維持預設
        unsafe {
            let old = self.brush.replace(CreateSolidBrush(COLORREF(swap(p.bg))));
            _ = DeleteObject(old.into());
            let set = |what, value: u32| _ = DwmSetWindowAttribute(self.hwnd, what, &raw const value as _, size_of::<u32>() as u32);
            set(DWMWA_USE_IMMERSIVE_DARK_MODE, p.dark as u32);
            set(DWMWA_CAPTION_COLOR, swap(p.bg));
            set(DWMWA_TEXT_COLOR, swap(p.fg));
            _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
    }

    /// 使用者改變 Windows 的深淺色或高對比時跟著改
    fn refresh_palette(&self) {
        let now = Palette::current();
        if now != self.palette.replace(now) {
            self.apply_palette();
        }
    }

    /// 控制項以外的部分：底色、側欄、分隔線
    fn paint(&self, dc: HDC) {
        let Ok(mut s) = Surface::new(self.px(WIDTH), self.px(HEIGHT)) else { return };
        let p = self.palette();
        let one = self.px(1).max(1);
        s.clear(p.bg);
        for &(_, y) in self.lines.iter().filter(|(page, _)| *page == self.page.get()) {
            let y = self.px(y);
            s.round([self.px(LEFT), y, self.px(RIGHT), y + one], 0.0, p.line, 1.0);
        }
        s.round([self.px(RAIL), self.px(FOOT), self.px(WIDTH), self.px(FOOT) + one], 0.0, p.line, 1.0);
        s.present(dc, 0, 0);
        self.with_rail(|rail| rail.present(dc, 0, 0));
    }
}

/// 依序建立控制項。順序就是按 Tab 的順序
struct Form {
    ui: Ui,
    /// 目前這一頁，以及下一個項目的高度
    page: usize,
    y: i32,
}

impl Form {
    fn new(hwnd: HWND) -> Form {
        // SAFETY: 只查詢系統 DPI
        let dpi = unsafe { GetDpiForSystem() } as i32;
        let ui = Ui {
            hwnd,
            dpi,
            fonts: Fonts::new(dpi),
            palette: Cell::new(Palette::current()),
            brush: Cell::default(),
            rail: RefCell::new(None),
            items: Vec::new(),
            lines: Vec::new(),
            page: Cell::new(0),
            focus: Cell::default(),
        };
        Form { ui, page: EVERY_PAGE, y: 0 }
    }

    /// 座標與大小以 96 DPI 為準
    fn control(&mut self, class: PCWSTR, text: &str, style: u32, [x, y, w, h]: [i32; 4], id: i32, font: HFONT) -> HWND {
        let ui = &mut self.ui;
        // 縮放邊緣而不是大小，相鄰的控制項才不會因為四捨五入而重疊
        let [x, y, right, bottom] = ui.area([x, y, x + w, y + h]);
        let (w, h) = (right - x, bottom - y);
        // SAFETY: hwnd 是這個執行緒的視窗；id 依 Windows 慣例放在選單參數
        unsafe {
            let menu = Some(HMENU(id as usize as _));
            let c = CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(text), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), x, y, w, h, Some(ui.hwnd), menu, None, None).unwrap_or_default();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(0)));
            ui.items.push((c, self.page));
            c
        }
    }

    fn text(&mut self, text: &str, id: i32, place: [i32; 4], font: HFONT) {
        self.control(w!("STATIC"), text, WS_GROUP.0, place, id, font);
    }

    /// 一組單選按鈕，回傳前選取第 `selected` 個。`place` 決定每一個的位置
    fn radios<T: AsRef<str>>(&mut self, id: i32, texts: &[T], selected: usize, place: impl Fn(i32) -> [i32; 4]) {
        for (i, text) in (0..).zip(texts) {
            let group = if i == 0 { WS_GROUP.0 } else { 0 };
            self.control(w!("BUTTON"), text.as_ref(), WS_TABSTOP.0 | BS_AUTORADIOBUTTON as u32 | group, place(i), id + i, self.ui.fonts.body);
        }
        // SAFETY: 選項都已建立
        let _ = unsafe { CheckRadioButton(self.ui.hwnd, id, id + texts.len() as i32 - 1, id + selected as i32) };
    }

    fn button(&mut self, text: &str, id: i32, place: [i32; 4]) {
        let kind = if id == SAVE { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON };
        self.control(w!("BUTTON"), text, WS_TABSTOP.0 | WS_GROUP.0 | kind as u32, place, id, self.ui.fonts.body);
    }

    /// 開始新的一頁
    fn page(&mut self, page: usize) {
        self.page = page;
        self.y = 66;
        self.text(PAGES[page], 0, [LEFT, 20, 400, 32], self.ui.fonts.title);
    }

    /// 結束一個項目，並在下方畫分隔線
    fn next(&mut self) {
        self.y += ROW;
        self.ui.lines.push((self.page, self.y));
        self.y += 1;
    }

    /// 項目左邊的名稱，`w` 是可以使用的寬度
    fn describe(&mut self, name: &str, w: i32) {
        self.text(name, 0, [LEFT, self.y + 14, w, 20], self.ui.fonts.body);
    }

    /// 開關。整個項目都是控制項，所以按文字也有作用
    fn switch(&mut self, name: &str, id: i32, c: &mut AppConfig) {
        self.control(w!("BUTTON"), name, WS_TABSTOP.0 | WS_GROUP.0 | BS_AUTOCHECKBOX as u32, [LEFT - OUTSET, self.y, RIGHT - LEFT + OUTSET * 2, ROW], id, self.ui.fonts.body);
        // SAFETY: 上一行剛建立這個控制項
        let _ = unsafe { CheckDlgButton(self.ui.hwnd, id, if *flag(c, id) { BST_CHECKED } else { BST_UNCHECKED }) };
        self.next();
    }

    /// 右邊是按鈕的項目
    fn action(&mut self, name: &str, text: &str, id: i32) {
        const W: i32 = 136;
        self.describe(name, RIGHT - LEFT - W - 12);
        self.button(text, id, [RIGHT - W, self.y + 9, W, 30]);
        self.next();
    }

    /// 右邊是一排數字的項目
    fn numbers(&mut self, name: &str, id: i32, numbers: &[String], selected: usize) {
        const W: i32 = 36;
        let (y, left) = (self.y, RIGHT - W * numbers.len() as i32);
        self.text(name, 0, [LEFT, y + 16, 200, 20], self.ui.fonts.body);
        self.radios(id, numbers, selected, |i| [left + W * i, y + 10, W, 28]);
        self.next();
    }

    fn build(mut self, c: &mut AppConfig) -> Ui {
        self.radios(NAV, &PAGES, 0, |i| [0, 16 + 38 * i, RAIL, 38]);

        self.page(0);
        self.switch("依整句選字", RERANK, c);
        self.y += 10;
        self.text("候選窗", 0, [LEFT, self.y, 300, 22], self.ui.fonts.strong);
        self.y += 24;
        self.numbers("每頁字數", PAGE, &(MIN_PAGE..MIN_PAGE + PAGE_SIZES).map(|n| n.to_string()).collect::<Vec<_>>(), c.ed.page_size - MIN_PAGE);
        self.numbers("字體大小", FONT, &FONT_SIZES.map(|n| n.to_string()), FONT_SIZES.iter().position(|&n| c.font_pt <= n).unwrap_or(FONT_SIZES.len() - 1));

        self.page(1);
        for (id, name) in [(LEFT_SHIFT, "停用左 Shift"), (ENGLISH, "英文補字"), (PUNCT, "標點自動送出"), (BEEP, "錯誤提示音")] {
            self.switch(name, id, c);
        }

        self.page(2);
        self.switch("自動學習", LEARN, c);
        self.action("自訂詞", "編輯…", PHRASES);
        self.action("學習紀錄", "清除…", CLEAR_LEARNED);

        self.page(VOICE_PAGE);
        self.switch("啟用", VOICE, c);
        self.describe("快捷鍵", 300);
        let key = self.control(HOTKEY_CLASSW, "", WS_TABSTOP.0 | WS_GROUP.0, [RIGHT - 212, self.y + 7, 212, 34], VOICE_KEY, self.ui.fonts.body);
        // SAFETY: 上一行剛建立這個控制項
        unsafe { SendMessageW(key, HKM_SETHOTKEY, Some(WPARAM(c.voice_key.value() as usize)), None) };
        controls::draw_as_keycaps(key);
        self.next();

        self.page(4);
        self.switch("檢查更新", AUTO_UPDATE, c);
        self.action(&format!("目前版本 {}", crate::VERSION), "立即檢查", CHECK_NOW);

        self.page = EVERY_PAGE;
        self.button("儲存", SAVE, [RIGHT - 168, FOOT + 14, 80, 32]);
        self.button("取消", CANCEL, [RIGHT - 80, FOOT + 14, 80, 32]);

        let ui = self.ui;
        let mut r = RECT { left: 0, top: 0, right: ui.px(WIDTH), bottom: ui.px(HEIGHT) };
        // SAFETY: r 與 hwnd 都有效
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut r, WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, false, WINDOW_EX_STYLE(0), ui.dpi as u32);
            let _ = SetWindowPos(ui.hwnd, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER);
            ui.focus.set(GetDlgItem(Some(ui.hwnd), NAV).unwrap_or_default());
        }
        ui
    }
}

fn message(owner: HWND, text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    // SAFETY: 字串在對話框關閉前都有效
    unsafe { MessageBoxW(Some(owner), &HSTRING::from(text), &HSTRING::from(NAME), style) }
}

/// 語音聽寫的快捷鍵不能用時，回傳原因
fn check_key(hwnd: HWND, key: Option<Hotkey>, old: Hotkey) -> Result<Hotkey, String> {
    let key = key.ok_or("快捷鍵要含有 Ctrl 或 Alt，或是單獨的 F1～F24。\n請點一下快捷鍵的欄位，再按下你要的組合。")?;
    // 沒有改變時，占用它的就是正在執行的語音聽寫
    if (key != old || !startup::is_running()) && !keys::available(hwnd, key) {
        return Err(format!("{key} 已被其他程式使用，請換一組快捷鍵。"));
    }
    Ok(key)
}

fn save(hwnd: HWND) {
    // SAFETY: 只讀取 build() 建立的控制項
    let checked = |id| unsafe { IsDlgButtonChecked(hwnd, id) } == BST_CHECKED.0;
    let selected = |id: i32, count: usize| (0..count).find(|&i| checked(id + i as i32));
    let mut c = load_config();
    if let Some(i) = selected(PAGE, PAGE_SIZES) {
        c.ed.page_size = i + MIN_PAGE;
    }
    if let Some(i) = selected(FONT, FONT_SIZES.len()) {
        c.font_pt = FONT_SIZES[i];
    }
    for (id, field) in SWITCHES {
        *field(&mut c) = checked(id);
    }
    // SAFETY: 同上
    let key = Hotkey::from_value(unsafe { SendDlgItemMessageW(hwnd, VOICE_KEY, HKM_GETHOTKEY, WPARAM(0), LPARAM(0)) }.0 as i32 & 0xFFFF);
    // SAFETY: 同上
    if let Ok(field) = unsafe { GetDlgItem(Some(hwnd), VOICE_KEY) } {
        controls::release_ctrl_space(field);
    }
    // 停用時不檢查；欄位的內容不能用就保留原來的快捷鍵
    let key = if c.voice { check_key(hwnd, key, c.voice_key) } else { Ok(key.unwrap_or(c.voice_key)) };
    match key {
        Ok(key) => c.voice_key = key,
        Err(reason) => {
            if let Some(ui) = ui() {
                ui.show_page(VOICE_PAGE);                    // 讓使用者看到要修改的欄位
            }
            message(hwnd, &reason, MB_ICONWARNING);
            return;
        }
    }
    // 安裝時沒有下載語音模型的話，啟用時才下載。沒有下載完成就不儲存
    if c.voice && voice_ui::missing() && !voice_ui::download(Some(hwnd), true) {
        if let Some(ui) = ui() {
            ui.show_page(VOICE_PAGE);
        }
        return;
    }
    if !save_config(&c) {
        message(hwnd, &format!("無法寫入設定檔：\n{}", config_path().display()), MB_ICONERROR);
        return;
    }
    if !startup::apply(&c) {
        message(hwnd, "設定已經儲存，但是無法啟動語音聽寫。請重新安裝川頁。", MB_ICONERROR);
    }
    close(hwnd);
}

fn close(hwnd: HWND) {
    // SAFETY: hwnd 是這個執行緒的視窗
    let _ = unsafe { DestroyWindow(hwnd) };
}

fn edit_phrases(hwnd: HWND) {
    let Some(dir) = user_dir() else { return };
    let path = dir.join(engine::PHRASES_FILE);
    let _ = fs::create_dir(dir);
    if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&path) {
        let _ = f.write_all(PHRASES_TEMPLATE.as_bytes());
    }
    // SAFETY: 字串在呼叫期間有效
    unsafe { ShellExecuteW(Some(hwnd), w!("open"), w!("notepad.exe"), &HSTRING::from(format!("\"{}\"", path.display())), None, SW_SHOWNORMAL) };
}

fn clear_learned(hwnd: HWND) {
    let Some(dir) = user_dir() else { return };
    if message(hwnd, "要清除所有學習紀錄嗎？清除後無法復原。\n（自訂詞不受影響）", MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    match OpenOptions::new().write(true).truncate(true).open(dir.join(engine::LEARNED_FILE)) {
        Err(e) if e.kind() != ErrorKind::NotFound => message(hwnd, "清除失敗，檔案可能正在使用中。", MB_ICONERROR),
        _ => message(hwnd, "已清除。", MB_ICONINFORMATION),
    };
}

fn command(hwnd: HWND, id: i32) -> bool {
    match id {
        SAVE | 1 /* IDOK */ => save(hwnd),
        CANCEL | 2 /* IDCANCEL */ => close(hwnd),
        PHRASES => edit_phrases(hwnd),
        CLEAR_LEARNED => clear_learned(hwnd),
        CHECK_NOW => update_ui::interactive(Some(hwnd)),
        NAV..=NAV_LAST => {
            if let Some(ui) = ui() {
                ui.show_page((id - NAV) as usize);
            }
        }
        _ => return false,
    }
    true
}

pub fn ui() -> Option<&'static Ui> {
    UI.with(|cell| cell.get().copied())
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let (code, id) = ((w.0 >> 16) as u32 & 0xFFFF, (w.0 & 0xFFFF) as i32);
    match (msg, ui()) {
        (WM_COMMAND, _) if code == BN_CLICKED && command(hwnd, id) => LRESULT(0),
        // SAFETY: NM_CUSTOMDRAW 的 lParam 指向 NMCUSTOMDRAW；其他通知只讀取開頭的 NMHDR
        (WM_NOTIFY, Some(ui)) if unsafe { (*(l.0 as *const NMHDR)).code } == NM_CUSTOMDRAW => controls::draw(ui, unsafe { &*(l.0 as *const NMCUSTOMDRAW) }),
        // SAFETY: wParam 是系統給的繪圖環境，lParam 是控制項
        (WM_CTLCOLORSTATIC, Some(ui)) => unsafe {
            let (dc, p) = (HDC(w.0 as _), ui.palette());
            SetTextColor(dc, COLORREF(swap(p.fg)));
            SetBkColor(dc, COLORREF(swap(p.bg)));
            LRESULT(ui.brush.get().0 as isize)
        },
        (WM_ERASEBKGND, _) => LRESULT(1),                     // WM_PAINT 會畫滿整個視窗
        // SAFETY: 標準的繪製流程
        (WM_PAINT, Some(ui)) => unsafe {
            let mut ps = PAINTSTRUCT::default();
            ui.paint(BeginPaint(hwnd, &mut ps));
            _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        (WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED, Some(ui)) => {
            ui.refresh_palette();
            LRESULT(0)
        }
        // 切換到別的程式再回來時，焦點回到原來的控制項
        (WM_ACTIVATE, Some(ui)) if id == WA_INACTIVE as i32 => {
            // SAFETY: 只查詢焦點
            let focus = unsafe { GetFocus() };
            if ui.items.iter().any(|i| i.0 == focus) {
                ui.focus.set(focus);
            }
            LRESULT(0)
        }
        (WM_SETFOCUS, Some(ui)) => {
            // SAFETY: 控制項和視窗一起存在
            unsafe { _ = SetFocus(Some(ui.focus.get())) };
            LRESULT(0)
        }
        (WM_DESTROY, _) => {
            // SAFETY: 結束這個執行緒的訊息迴圈
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: 原樣轉交系統給的參數
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}
