//! 文字服務：接收按鍵，把引擎的狀態反映到文件與候選窗。
//!
//! 重入：呼叫 TSF 或 USER32 時，它們常在返回前就回呼這裡（結束組字、版面改變、模式改變、失去焦點）。
//! 所以 `Core` 的欄位只用 `Cell`、`Slot` 或很短的借用，呼叫外部函式時不持有任何借用；
//! 外部函式返回後，要重新讀取欄位，不沿用之前的值。
//!
//! 參考關係：TSF → `Tip`、`DocSink`；`Tip` → `Core`。`Core` 建立的物件只用 `Weak` 指回來，所以沒有循環。
use crate::{
    candwin::{Action, CandItem, CandView, CandWindow, instance},
    com::*,
    ui::{CandUi, LangButton, attr_enum, attr_info},
};
use common::{AppConfig, config_stamp, ids::*, load_beside, load_config, user_dir};
use engine::{Editor, Key, Model, UserDict};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    mem::ManuallyDrop,
    os::windows::ffi::OsStringExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::OnceLock,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::MapWindowPoints,
        System::{
            Com::*, Diagnostics::Debug::MessageBeep, LibraryLoader::*, SystemInformation::GetTickCount, Threading::GetCurrentThreadId,
            Variant::VARIANT,
        },
        UI::{Input::KeyboardAndMouse::*, Shell::ShellExecuteW, TextServices::*, WindowsAndMessaging::*},
    },
    core::*,
};

#[path = "hint.rs"]
mod hint;                                                    // 同樣需要 Core 的私有欄位
#[path = "rerank.rs"]
mod rerank;
#[path = "upgrade.rs"]
mod upgrade;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;                                                   // 需要讀取 Core 的私有欄位

const OPEN: GUID = GUID_COMPARTMENT_KEYBOARD_OPENCLOSE;
const CONVERSION: GUID = GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION;

// ---------------------------------------------------------------- 行程內共用
/// 這個 DLL 的完整路徑
pub fn module_path() -> PathBuf {
    let mut b = [0; MAX_PATH as usize * 2];
    // SAFETY: 緩衝區長度由切片決定
    let n = unsafe { GetModuleFileNameW(Some(instance().into()), &mut b) };
    OsString::from_wide(&b[..n as usize]).into()
}
/// 讓 DLL 留在行程內直到結束。模型佔 100 MB 位址空間而且不會釋放，
/// 每次卸載再載入都會多佔一份，32 位元程式很快就會用完。
fn pin_module() {
    let mut pinned = HMODULE::default();
    // SAFETY: 旗標表示第二個參數是這個模組內的位址，不是字串
    let _ = unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, PCWSTR(pin_module as *const () as _), &mut pinned) };
}
/// 參數和 [`load_beside`] 相同
fn load_model<M>(name: &str, installed: &str, load: impl Fn(&Path) -> Option<M>) -> Option<M> {
    pin_module();
    if cfg!(test) {
        return load(&Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build")).join(name));
    }
    load_beside(&module_path(), name, installed, load)
}
fn shared_model() -> Option<&'static Model> {
    static MODEL: OnceLock<Option<Model>> = OnceLock::new();
    MODEL.get_or_init(|| load_model("model.bin", env!("CY_MODEL_FILE"), Model::load)).as_ref()
}
fn shared_user() -> &'static UserDict {
    static USER: OnceLock<UserDict> = OnceLock::new();
    USER.get_or_init(|| UserDict::new(user_dir()))
}

// ---------------------------------------------------------------- 狀態
pub struct Core {
    tm: Slot<ITfThreadMgr>,
    tid: Cell<u32>,
    sinks: RefCell<Vec<(ITfSource, u32)>>,
    key_sink: Cell<bool>,
    active: Cell<bool>,
    /// 中文模式：鍵盤開啟，而且是中文輸入
    chinese: Cell<bool>,
    shift_armed: Cell<bool>,
    shift_tick: Cell<u32>,
    comp: Slot<ITfComposition>,
    comp_ctx: Slot<ITfContext>,
    /// 監看版面
    layout: Watch,
    /// 模型載入失敗時為 None
    ed: RefCell<Option<Editor<'static>>>,
    cfg: RefCell<AppConfig>,
    cfg_stamp: Cell<Option<u64>>,
    win: CandWindow,
    ui: Slot<Ui>,
    btn: Slot<ComObject<LangButton>>,
    attr_input: Cell<u32>,
    attr_active: Cell<u32>,
    last_rect: Cell<RECT>,
    /// 英文補字
    hint: hint::Hint,
    rerank: rerank::Rerank,
    upgrade: upgrade::Upgrade,
}

#[derive(Clone)]
struct Ui {
    obj: ComObject<CandUi>,
    /// BeginUIElement 返回後才知道
    id: Option<u32>,
    /// false：由應用程式自己畫候選窗
    show: bool,
}

impl Core {
    fn new() -> Rc<Core> {
        Rc::new_cyclic(|me: &Weak<Core>| {
            let (me, weak) = (me.clone(), me.clone());
            Core {
                tm: Slot::default(),
                tid: Cell::default(),
                sinks: RefCell::default(),
                key_sink: Cell::default(),
                active: Cell::default(),
                chinese: Cell::new(true),
                shift_armed: Cell::default(),
                shift_tick: Cell::default(),
                comp: Slot::default(),
                comp_ctx: Slot::default(),
                layout: Watch::default(),
                ed: RefCell::default(),
                cfg: RefCell::default(),
                cfg_stamp: Cell::default(),
                win: CandWindow::new(move |a| {
                    let Some(core) = me.upgrade() else { return };
                    _ = core.guard(|| {
                        match a {
                            Action::Pick(i) => core.pick(i),
                            Action::Page(d) => core.page(d),
                            Action::Wake => {
                                core.rerank_late();
                                core.hand_over();
                            }
                        }
                        Ok(())
                    });
                }),
                ui: Slot::default(),
                btn: Slot::default(),
                attr_input: Cell::default(),
                attr_active: Cell::default(),
                last_rect: Cell::default(),
                rerank: rerank::Rerank::default(),
                upgrade: upgrade::Upgrade::default(),
                hint: hint::Hint::new(move |a| {
                    let Some(core) = weak.upgrade() else { return };
                    _ = core.guard(|| {
                        match a {
                            Action::Pick(index) => core.click_hint(index),
                            Action::Wake => core.place_hint(),
                            Action::Page(_) => {}
                        }
                        Ok(())
                    });
                }),
            }
        })
    }

    /// 對外的進入點都經過這裡：panic 不能穿過 COM 邊界，否則整個應用程式會中止
    pub fn guard<T>(self: &Rc<Self>, f: impl FnOnce() -> Result<T>) -> Result<T> {
        catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
            self.recover();
            Err(E_UNEXPECTED.into())
        })
    }
    /// panic 之後引擎的狀態不可信：換一個新的，並結束組字，讓文件中的字留著
    fn recover(self: &Rc<Self>) {
        let steps: [fn(&Rc<Core>); 4] = [Core::renew_editor, |c| c.end_composition(None), |c| c.hide_candidates(), |c| c.hint.hide()];
        for f in steps {
            _ = catch_unwind(AssertUnwindSafe(|| f(self)));
        }
    }
    fn renew_editor(self: &Rc<Self>) {
        let ed = shared_model().map(|m| {
            let mut e = Editor::new(m, Some(shared_user()));
            e.cfg = self.cfg.borrow().ed.clone();
            e
        });
        self.ed.replace(ed);
    }

    /// 短暫借用編輯器；`f` 裡不能呼叫 TSF 或 USER32。沒有模型時回傳預設值
    pub fn ed<T: Default>(&self, f: impl FnOnce(&mut Editor<'static>) -> T) -> T {
        self.ed.borrow_mut().as_mut().map(f).unwrap_or_default()
    }
    pub fn tm(&self) -> Result<ITfThreadMgr> {
        self.tm.get().ok_or_else(|| E_FAIL.into())
    }
    pub fn chinese(&self) -> bool {
        self.chinese.get()
    }

    // ------------------------------------------------------------ 啟用 / 停用
    fn activate(self: &Rc<Self>, tip: &Tip_Impl, tm: &ITfThreadMgr, tid: u32) -> Result<()> {
        self.tm.set(tm.clone());
        self.tid.set(tid);
        self.active.set(true);
        self.reload_config();
        self.renew_editor();
        shared_user().refresh();
        // SAFETY: 所有介面都有效，GUID 是常數
        unsafe {
            if let Ok(cm) = CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER) {
                self.attr_input.set(cm.RegisterGUID(&GUID_ATTR_INPUT).unwrap_or(0));
                self.attr_active.set(cm.RegisterGUID(&GUID_ATTR_ACTIVE).unwrap_or(0));
            }
            self.advise(tm, &tip.to_interface::<ITfThreadMgrEventSink>());
            self.advise(tm, &tip.to_interface::<ITfThreadFocusSink>());
            if let Ok(km) = tm.cast::<ITfKeystrokeMgr>() {
                self.key_sink.set(km.AdviseKeyEventSink(tid, &tip.to_interface::<ITfKeyEventSink>(), true).is_ok());
            }
            self.set_mode(&OPEN, 1);
            self.set_mode(&CONVERSION, self.mode(&CONVERSION, 0) | TF_CONVERSIONMODE_NATIVE);
            for id in [&OPEN, &CONVERSION] {
                if let Some(c) = compartment(tm, id) {
                    self.advise(&c, &tip.to_interface::<ITfCompartmentEventSink>());
                }
            }
            self.chinese.set(true);
            let btn = ComObject::new(LangButton::new(self));
            self.btn.set(btn.clone());
            if let Ok(lm) = tm.cast::<ITfLangBarItemMgr>() {
                _ = lm.AddItem(&btn.to_interface::<ITfLangBarItemButton>());
            }
        }
        Ok(())
    }
    fn advise<S: Interface>(&self, source: &impl Interface, sink: &S) {
        let a = advise(source, sink);
        self.sinks.borrow_mut().extend(a);
    }

    fn deactivate(self: &Rc<Self>) {
        if !self.active.replace(false) {
            return;
        }
        // 前面的步驟就算 panic，也要取消所有註冊，否則 TSF 會一直留著這個物件
        _ = self.guard(|| {
            self.finish_composition();
            Ok(())
        });
        self.hint.destroy();
        self.rerank.stop();
        self.watch_layout(None);
        self.sinks.take().into_iter().for_each(unadvise);
        let tm = self.tm.take();
        // SAFETY: tid 與按鈕來自 activate
        unsafe {
            if self.key_sink.replace(false) && let Some(km) = tm.as_ref().and_then(|t| t.cast::<ITfKeystrokeMgr>().ok()) {
                _ = km.UnadviseKeyEventSink(self.tid.get());
            }
            if let Some(btn) = self.btn.take() {
                if let Some(lm) = tm.as_ref().and_then(|t| t.cast::<ITfLangBarItemMgr>().ok()) {
                    _ = lm.RemoveItem(&btn.to_interface::<ITfLangBarItemButton>());
                }
                btn.detach();
            }
        }
        self.win.destroy();
        self.comp.take();
        self.comp_ctx.take();
        self.tid.set(0);
    }

    fn reload_config(&self) {
        let stamp = Some(config_stamp());
        if self.cfg_stamp.replace(stamp) == stamp {
            return;
        }
        let cfg = load_config();
        self.ed(|e| e.cfg = cfg.ed.clone());
        self.cfg.replace(cfg);
    }

    // ------------------------------------------------------------ 焦點與模式
    fn mode(&self, id: &GUID, default: u32) -> u32 {
        self.tm.get().and_then(|t| compartment_value(&t, id)).unwrap_or(default)
    }
    fn set_mode(&self, id: &GUID, value: u32) {
        if let Some(c) = self.tm.get().and_then(|t| compartment(&t, id)) {
            // SAFETY: 值在呼叫期間有效
            unsafe { _ = c.SetValue(self.tid.get(), &VARIANT::from(value as i32)) };
        }
    }
    fn focus_changed(self: &Rc<Self>, now: Option<&ITfDocumentMgr>) {
        // SAFETY: 沒有前置條件
        let same = self.comp_ctx.get().is_some_and(|c| unsafe { c.GetDocumentMgr() }.ok().as_ref() == now);
        if !same {
            self.finish_composition();
        }
        self.hint.leave();
        self.reload_config();
        self.check_upgrade();
    }
    fn mode_changed(self: &Rc<Self>) {
        let native = self.mode(&CONVERSION, TF_CONVERSIONMODE_NATIVE) & TF_CONVERSIONMODE_NATIVE != 0;
        let was = self.chinese.replace(native && self.mode(&OPEN, 1) != 0);
        if was && !self.chinese() {
            self.finish_composition();
        }
        if self.chinese() {
            self.hint.leave();
        }
        if was != self.chinese() && let Some(btn) = self.btn.get() {
            btn.changed();
        }
    }
    pub fn toggle(&self) {
        let conversion = self.mode(&CONVERSION, 0);
        if self.chinese() {
            self.set_mode(&CONVERSION, conversion & !TF_CONVERSIONMODE_NATIVE);
        } else {
            self.set_mode(&OPEN, 1);
            self.set_mode(&CONVERSION, conversion | TF_CONVERSIONMODE_NATIVE);
        }
    }

    pub fn show_menu(self: &Rc<Self>, pt: POINT) {
        const TOGGLE: usize = 1;
        const SETTINGS: usize = 20;
        const UPDATE: usize = 21;
        // SAFETY: 選單與視窗都在這裡建立並釋放。選單顯示期間會處理訊息，可能重入，所以不持有借用
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let add = |id, text| _ = AppendMenuW(menu, MF_STRING, id, text);
            let separator = || _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            add(TOGGLE, if self.chinese() { w!("切換成英文\tShift") } else { w!("切換成中文\tShift") });
            separator();
            add(UPDATE, w!("檢查更新…"));
            add(SETTINGS, w!("設定…"));
            let owner = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("STATIC"), w!(""), WS_POPUP, pt.x, pt.y, 0, 0, None, None, Some(instance()), None).unwrap_or_default();
            _ = SetForegroundWindow(owner);
            let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN, pt.x, pt.y, None, owner, None);
            _ = DestroyWindow(owner);
            _ = DestroyMenu(menu);
            id.0 as usize
        };
        match chosen {
            TOGGLE => self.toggle(),
            SETTINGS | UPDATE => {
                let exe = HSTRING::from(upgrade::newer().unwrap_or_else(module_path).with_file_name("ChuanyeSettings.exe").as_path());   // 更新後舊資料夾裡沒有設定程式
                let args = if chosen == UPDATE { w!("/update") } else { PCWSTR::null() };
                // SAFETY: 字串在呼叫期間有效
                unsafe { ShellExecuteW(None, w!("open"), &exe, args, None, SW_SHOWNORMAL) };
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ 按鍵
    /// 這個文件可以輸入文字。密碼欄通常會停用鍵盤
    fn writable(&self, c: &ITfContext) -> bool {
        // SAFETY: 沒有前置條件
        let read_only = || unsafe { c.GetStatus() }.is_ok_and(|s| s.dwDynamicFlags & TF_SD_READONLY != 0);
        let flagged = |id| compartment_value(c, id).unwrap_or(0) != 0;
        self.active.get()
            && !read_only()
            && !flagged(&GUID_COMPARTMENT_KEYBOARD_DISABLED)
            && !flagged(&GUID_COMPARTMENT_EMPTYCONTEXT)
            && self.mode(&GUID_COMPARTMENT_KEYBOARD_DISABLED, 0) == 0
    }
    fn usable(&self, c: &ITfContext) -> bool {
        self.chinese() && shared_model().is_some() && self.writable(c)
    }
    // 單獨按一下 Shift 切換中英；期間按過其他鍵、滑鼠，或按住太久都不算
    fn shift_down(&self) {
        if self.shift_armed.get() {
            return;                                          // 自動重複
        }
        // 停用左 Shift 時，只有右邊的 Shift 會切換
        let side_ok = !self.cfg.borrow().disable_left_shift || key_down(VK_RSHIFT) && !key_down(VK_LSHIFT);
        self.shift_armed.set(side_ok && !key_down(VK_CONTROL) && !key_down(VK_MENU));
        // SAFETY: 沒有前置條件。讀一次 GetAsyncKeyState，清掉「上次查詢後按過」的記錄
        unsafe {
            self.shift_tick.set(GetTickCount());
            GetAsyncKeyState(VK_LBUTTON.0 as i32);
            GetAsyncKeyState(VK_RBUTTON.0 as i32);
        }
    }
    fn shift_up(&self) -> bool {
        // SAFETY: 沒有前置條件
        let clicked = |b: VIRTUAL_KEY| unsafe { GetAsyncKeyState(b.0 as i32) } as u16 & 0x8001 != 0;
        let quick = || unsafe { GetTickCount() }.wrapping_sub(self.shift_tick.get()) < 500;
        self.shift_armed.replace(false) && quick() && !clicked(VK_LBUTTON) && !clicked(VK_RBUTTON)
    }
    /// Shift 和英文模式的按鍵：回傳是否攔截。None 表示由中文模式處理
    fn before_chinese(self: &Rc<Self>, c: Option<&ITfContext>, w: WPARAM, press: bool) -> Option<bool> {
        if is_shift(w) {
            self.shift_down();
            return Some(false);
        }
        self.shift_armed.set(false);
        (!self.chinese()).then(|| self.english_key(c, w, press))
    }
    fn test_key(self: &Rc<Self>, c: Option<&ITfContext>, w: WPARAM) -> bool {
        if let Some(eaten) = self.before_chinese(c, w, false) {
            return eaten;
        }
        c.is_some_and(|c| self.usable(c)) && self.ed(|e| e.would_handle(&make_key(w)))
    }
    fn key(self: &Rc<Self>, c: Option<&ITfContext>, w: WPARAM) -> bool {
        if let Some(eaten) = self.before_chinese(c, w, true) {
            return eaten;
        }
        let Some(c) = c.filter(|c| self.usable(c)) else { return false };
        let first = self.ed(|e| e.is_empty());
        if first {
            self.reload_config();
            shared_user().refresh();
        }
        let eaten = self.ed(|e| e.press(&make_key(w)));
        if eaten {
            if first && !self.ed(|e| e.is_empty()) {
                self.read_before(c);
            }
            self.rerank(c);
            self.sync(c);
            if self.ed(|e| e.take_beep()) && self.cfg.borrow().beep {
                // SAFETY: 沒有前置條件
                unsafe { _ = MessageBeep(MB_OK) };
            }
        }
        eaten
    }
    fn key_up(&self, w: WPARAM) {
        if is_shift(w) && self.shift_up() {
            self.toggle();
        }
    }

    // ------------------------------------------------------------ 文件內容
    /// 要求編輯工作階段。TSF 可能立刻執行 `f`，也可能延後
    fn session(self: &Rc<Self>, c: &ITfContext, flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS, f: impl FnOnce(&Rc<Core>, u32) -> Result<()> + 'static) -> Result<()> {
        let s: ITfEditSession = EditSession(Sta::new((self.clone(), Cell::new(Some(Box::new(f) as SessionFn))))).into();
        // SAFETY: 沒有前置條件
        unsafe { c.RequestEditSession(self.tid.get(), &s, flags) }?.ok()
    }
    /// 把編輯器狀態反映到文件與候選窗
    fn sync(self: &Rc<Self>, c: &ITfContext) {
        let commit = self.ed(|e| e.take_commit());
        let ctx = c.clone();
        // 沒有指定 TF_ES_SYNC 或 TF_ES_ASYNC，就是 TF_ES_ASYNCDONTCARE
        if self.session(c, TF_ES_READWRITE, move |core, ec| core.apply(ec, &ctx, &commit)).is_err() {
            self.ed(|e| e.reset());
            self.hide_candidates();
        }
    }
    fn start_composition(self: &Rc<Self>, ec: u32, c: &ITfContext) -> Result<ITfComposition> {
        if let Some(x) = self.comp.get() {
            return Ok(x);
        }
        // SAFETY: ec 是目前的編輯工作階段
        unsafe {
            let at = c.cast::<ITfInsertAtSelection>()?.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &Text::new(""));
            let sink: ITfCompositionSink = DocSink(Sta::new(Rc::downgrade(self))).into();
            // 沒有給物件：應用程式拒絕組字
            let comp = required(c.cast::<ITfContextComposition>()?.StartComposition(ec, &required(at)?, &sink))?;
            self.comp.set(comp.clone());
            self.comp_ctx.set(c.clone());
            self.watch_layout(Some(c));
            Ok(comp)
        }
    }
    /// 把組字區換成 `text` 並結束組字
    fn commit_composition(&self, ec: u32, c: &ITfContext, comp: &ITfComposition, text: &str) {
        // SAFETY: ec 是目前的編輯工作階段
        unsafe {
            let text = Text::new(text);
            let Ok(r) = finish_text(ec, c, comp, Some(&text)) else { return };
            set_caret(ec, c, &r, text.len());
            self.comp.take();
            _ = comp.EndComposition(ec);
        }
    }
    fn apply(self: &Rc<Self>, ec: u32, c: &ITfContext, commit: &str) -> Result<()> {
        if !commit.is_empty() {
            match self.start_composition(ec, c) {
                Ok(comp) => self.commit_composition(ec, c, &comp, commit),
                Err(_) => {
                    // 不支援組字的程式：直接插入，不能讓使用者的字消失
                    let text = Text::new(commit);
                    // SAFETY: ec 是目前的編輯工作階段
                    let r = unsafe { c.cast::<ITfInsertAtSelection>()?.InsertTextAtSelection(ec, INSERT_TEXT_AT_SELECTION_FLAGS(0), &text) };
                    match r {
                        Ok(r) => set_caret(ec, c, &r, text.len()),
                        Err(e) if e.code().is_ok() => {}     // 已插入，只是沒有回報範圍
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        let preedit = self.ed(|e| e.preedit());
        if !preedit.is_empty() {
            let comp = self.start_composition(ec, c)?;
            self.show_preedit(ec, c, &comp, &preedit)?;
        } else if let Some(comp) = self.comp.get() {
            self.commit_composition(ec, c, &comp, "");
        }
        self.update_candidates(ec, c);
        Ok(())
    }
    fn show_preedit(&self, ec: u32, c: &ITfContext, comp: &ITfComposition, text: &str) -> Result<()> {
        let (parts, caret) = self.ed(|e| (e.parts(), e.caret_utf16()));
        // SAFETY: ec 是目前的編輯工作階段
        unsafe {
            required(comp.GetRange())?.SetText(ec, 0, &Text::new(text))?;
            let r = required(comp.GetRange())?;
            if self.attr_input.get() != 0 && let Ok(p) = c.GetProperty(&GUID_PROP_ATTRIBUTE) {
                for q in parts {
                    if let Ok(s) = sub_range(ec, &r, q.start, q.len) {
                        let atom = if q.active { &self.attr_active } else { &self.attr_input };
                        _ = p.SetValue(ec, &s, &VARIANT::from(atom.get() as i32));
                    }
                }
            }
            set_caret(ec, c, &r, caret);
        }
        Ok(())
    }
    /// 應用程式（例如滑鼠點到別處）結束組字：文字留在文件中
    fn composition_terminated(self: &Rc<Self>) {
        self.comp.take();
        self.comp_ctx.take();
        self.ed(|e| {
            e.commit_all();
            e.take_commit();
            e.reset();
        });
        self.hide_candidates();
    }
    /// 失焦等情況：保留已顯示的文字並結束
    fn finish_composition(self: &Rc<Self>) {
        let composing = self.comp.get().is_some();
        let text = self.ed(|e| {
            let text = if composing {
                e.commit_all();
                e.take_commit()
            } else {
                String::new()
            };
            e.reset();
            text
        });
        self.end_composition(Some(text));
        self.hide_candidates();
    }
    /// `text` 是 None 時，保留文件中現有的字
    fn end_composition(self: &Rc<Self>, text: Option<String>) {
        let (Some(comp), Some(ctx)) = (self.comp.take(), self.comp_ctx.take()) else { return };
        let c = ctx.clone();
        _ = self.session(&c, TF_ES_READWRITE, move |_, ec| {
            // SAFETY: ec 是目前的編輯工作階段
            unsafe {
                let text = text.map(|t| Text::new(&t));
                if let (Ok(r), Some(t)) = (finish_text(ec, &ctx, &comp, text.as_ref()), &text) {
                    set_caret(ec, &ctx, &r, t.len());        // 重寫文字會把游標移到最前面
                }
                comp.EndComposition(ec)
            }
        });
    }

    // ------------------------------------------------------------ 候選窗
    /// 正在選的字在螢幕上的位置
    fn caret_rect(&self, ec: u32, c: &ITfContext) -> Option<RECT> {
        // SAFETY: ec 是目前的編輯工作階段；所有輸出參數都在堆疊上
        unsafe {
            let view = c.GetActiveView().ok()?;
            let range = match self.comp.get().and_then(|x| x.GetRange().ok()) {
                Some(r) => {
                    let at = self.ed(|e| e.parts().iter().rfind(|p| p.active).map_or(0, |p| p.start));
                    sub_range(ec, &r, at, 1).ok()?
                }
                None => selection(ec, c)?,
            };
            let (mut rc, mut clipped) = (RECT::default(), FALSE);
            if view.GetTextExt(ec, &range, &mut rc, &mut clipped).is_ok() && (rc.bottom > rc.top || rc.left != 0 || rc.top != 0) {
                return Some(rc);
            }
            // 有些程式不回報版面，退回系統插入點
            let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            GetGUIThreadInfo(GetCurrentThreadId(), &mut g).ok()?;
            if g.hwndCaret.is_invalid() {
                return None;
            }
            let mut p = [POINT { x: g.rcCaret.left, y: g.rcCaret.top }, POINT { x: g.rcCaret.right, y: g.rcCaret.bottom }];
            MapWindowPoints(Some(g.hwndCaret), None, &mut p);
            Some(RECT { left: p[0].x, top: p[0].y, right: p[1].x, bottom: p[1].y })
        }
    }
    /// 候選沒有開啟時為 None
    fn cand_view(&self) -> Option<CandView> {
        self.ed(|e| {
            if !e.cand_open() {
                return None;
            }
            let (cands, size) = (e.cands(), e.cfg.page_size);
            let shown = if e.cand_expanded() { cands.len() } else { size };
            Some(CandView {
                reading: e.cand_reading(),
                items: cands.iter().take(shown).map(|c| CandItem { text: c.text.iter().collect(), learned: c.learned }).collect(),
                rows: size,
                sel: e.cand_index(),
                pages: cands.len().div_ceil(size),
                ..Default::default()
            })
        })
    }
    fn ui_mgr(&self) -> Option<ITfUIElementMgr> {
        self.tm.get()?.cast().ok()
    }
    fn update_candidates(self: &Rc<Self>, ec: u32, c: &ITfContext) {
        if !self.ed(|e| e.cand_open()) {
            return self.hide_candidates();
        }
        let show = match self.ui.get() {
            Some(ui) => {
                if let (Some(um), Some(id)) = (self.ui_mgr(), ui.id) {
                    // SAFETY: id 來自 BeginUIElement
                    unsafe { _ = um.UpdateUIElement(id) };
                }
                ui.show
            }
            None => self.begin_ui(),
        };
        if !show {
            return;
        }
        if let Some(rc) = self.caret_rect(ec, c) {
            self.last_rect.set(rc);
        }
        let owner = hint::window_of(c);
        let pt = self.cfg.borrow().font_pt;
        // 上面的呼叫可能重入並關閉候選，所以最後才讀取內容
        if let Some(view) = self.cand_view() {
            self.win.show(owner, self.last_rect.get(), view, pt);
        }
    }
    /// 通知應用程式候選清單開啟；回傳是否由我們顯示候選窗
    fn begin_ui(self: &Rc<Self>) -> bool {
        let obj = ComObject::new(CandUi::new(self));
        self.ui.set(Ui { obj: obj.clone(), id: None, show: true });
        let Some(um) = self.ui_mgr() else { return true };
        let (mut show, mut id) = (TRUE, 0);
        // SAFETY: 輸出參數在堆疊上
        if unsafe { um.BeginUIElement(&obj.to_interface::<ITfCandidateListUIElementBehavior>(), &mut show, &mut id) }.is_err() {
            return true;
        }
        match self.ui.get() {
            Some(ui) if std::ptr::eq(ui.obj.get(), obj.get()) => {
                self.ui.set(Ui { obj, id: Some(id), show: show.as_bool() });
                show.as_bool()
            }
            _ => {
                // 應用程式在 BeginUIElement 裡重入並關閉了候選：現在才知道 id，補上結束通知
                // SAFETY: id 來自 BeginUIElement
                unsafe { _ = um.EndUIElement(id) };
                false
            }
        }
    }
    fn hide_candidates(&self) {
        self.win.hide();
        let Some(ui) = self.ui.take() else { return };
        if let (Some(um), Some(id)) = (self.ui_mgr(), ui.id) {
            // SAFETY: id 來自 BeginUIElement
            unsafe { _ = um.EndUIElement(id) };
        }
        ui.obj.detach();
    }
    /// 滑鼠操作時沒有 TSF 給的文件，自己找
    fn current_context(&self) -> Option<ITfContext> {
        // SAFETY: 沒有前置條件
        self.comp_ctx.get().or_else(|| unsafe { self.tm.get()?.GetFocus().ok()?.GetTop().ok() })
    }
    pub fn pick(self: &Rc<Self>, i: usize) {
        let Some(c) = self.current_context() else { return };
        if self.ed(|e| e.cand_open()) {
            self.ed(|e| e.pick_cand(i));
            self.sync(&c);
        }
    }
    fn page(self: &Rc<Self>, dir: i32) {
        if self.ed(|e| e.cand_open() && e.page_by(dir)) && let Some(c) = self.current_context() {
            self.sync(&c);
        }
    }

    fn watch_layout(self: &Rc<Self>, c: Option<&ITfContext>) {
        if self.layout.is(c) {
            return;
        }
        self.layout.stop();
        if let Some(c) = c {
            let sink: ITfTextLayoutSink = DocSink(Sta::new(Rc::downgrade(self))).into();
            self.layout.start(c, &sink);
        }
    }
    fn layout_changed(self: &Rc<Self>, c: Option<&ITfContext>, code: TfLayoutCode) {
        if code == TF_LC_DESTROY {
            self.hint.hide();
            return self.hide_candidates();
        }
        let Some(ctx) = c.cloned() else { return };
        self.hint_layout_changed(&ctx);
        if self.ed(|e| e.cand_open()) && self.win.visible() {
            // 捲動或版面延遲完成：文字沒有改變，所以位置不同時才要更新
            _ = self.session(&ctx.clone(), TF_ES_READ, move |core, ec| {
                if core.ed(|e| e.cand_open()) && core.caret_rect(ec, &ctx).is_some_and(|r| r != core.last_rect.get()) {
                    core.update_candidates(ec, &ctx);
                }
                Ok(())
            });
        }
    }
}

// ---------------------------------------------------------------- 按鍵與範圍
fn key_down(k: VIRTUAL_KEY) -> bool {
    // SAFETY: 沒有前置條件
    unsafe { GetKeyState(k.0 as i32) < 0 }
}
fn is_shift(w: WPARAM) -> bool {
    [VK_SHIFT, VK_LSHIFT, VK_RSHIFT].iter().any(|k| k.0 as usize == w.0)
}
fn make_key(w: WPARAM) -> Key {
    let vk = VIRTUAL_KEY(w.0 as u16);
    let numpad = (VK_NUMPAD0.0..=VK_DIVIDE.0).contains(&vk.0) && vk != VK_SEPARATOR;
    let ch = match vk {
        _ if numpad => Some(b"0123456789*+ -./"[(vk.0 - VK_NUMPAD0.0) as usize] as char),
        VIRTUAL_KEY(c @ (0x30..=0x39 | 0x41..=0x5A)) => Some((c as u8 as char).to_ascii_lowercase()),
        VK_SPACE => Some(' '),
        VK_OEM_1 => Some(';'),
        VK_OEM_PLUS => Some('='),
        VK_OEM_COMMA => Some(','),
        VK_OEM_MINUS => Some('-'),
        VK_OEM_PERIOD => Some('.'),
        VK_OEM_2 => Some('/'),
        VK_OEM_3 => Some('`'),
        VK_OEM_4 => Some('['),
        VK_OEM_5 => Some('\\'),
        VK_OEM_6 => Some(']'),
        VK_OEM_7 => Some('\''),
        _ => None,
    };
    Key {
        vk: w.0 as u32,
        ch,
        shift: key_down(VK_SHIFT),
        ctrl: key_down(VK_CONTROL),
        alt: key_down(VK_MENU) || key_down(VK_LWIN) || key_down(VK_RWIN),
        // SAFETY: 沒有前置條件
        caps: unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0,
        numpad,
    }
}
/// `base` 裡從 `start` 開始、長度 `len` 的範圍（UTF-16）
fn sub_range(ec: u32, base: &ITfRange, start: usize, len: usize) -> Result<ITfRange> {
    let mut moved = 0;
    // SAFETY: ec 是目前的編輯工作階段
    unsafe {
        let r = required(base.Clone())?;
        r.Collapse(ec, TF_ANCHOR_START)?;
        r.ShiftEnd(ec, (start + len) as i32, &mut moved, std::ptr::null())?;
        r.ShiftStart(ec, start as i32, &mut moved, std::ptr::null())?;
        Ok(r)
    }
}
/// 清除組字區的底線；`text` 不是 None 時換掉內容
fn finish_text(ec: u32, c: &ITfContext, comp: &ITfComposition, text: Option<&Text>) -> Result<ITfRange> {
    // SAFETY: ec 是目前的編輯工作階段
    unsafe {
        let r = required(comp.GetRange())?;
        if let Ok(p) = c.GetProperty(&GUID_PROP_ATTRIBUTE) {
            _ = p.Clear(ec, &r);
        }
        if let Some(t) = text {
            _ = r.SetText(ec, 0, t);
        }
        Ok(r)
    }
}
fn set_caret(ec: u32, c: &ITfContext, base: &ITfRange, at: usize) {
    let Ok(r) = sub_range(ec, base, at, 0) else { return };
    let mut s = [TF_SELECTION { range: ManuallyDrop::new(Some(r)), style: TF_SELECTIONSTYLE { ase: TF_AE_NONE, fInterimChar: FALSE } }];
    // SAFETY: SetSelection 只借用 range，之後由我們釋放
    unsafe {
        _ = c.SetSelection(ec, &s);
        ManuallyDrop::drop(&mut s[0].range);
    }
}

// ---------------------------------------------------------------- COM 介面
type SessionFn = Box<dyn FnOnce(&Rc<Core>, u32) -> Result<()>>;

#[implement(ITfEditSession, Agile = false)]
struct EditSession(Sta<(Rc<Core>, Cell<Option<SessionFn>>)>);

impl ITfEditSession_Impl for EditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let (core, f) = self.0.get()?;
        let f = f.take().ok_or(E_UNEXPECTED)?;
        core.guard(|| f(core, ec))
    }
}

/// 掛在文件上的接收器。TSF 可能比 `Core` 更晚釋放它，所以只用 Weak
#[implement(ITfCompositionSink, ITfTextLayoutSink, ITfTextEditSink, Agile = false)]
struct DocSink(Sta<Weak<Core>>);

impl DocSink {
    fn run(&self, f: impl FnOnce(&Rc<Core>)) -> Result<()> {
        let Some(core) = self.0.get()?.upgrade() else { return Ok(()) };
        core.guard(|| {
            f(&core);
            Ok(())
        })
    }
}
impl ITfCompositionSink_Impl for DocSink_Impl {
    fn OnCompositionTerminated(&self, _: u32, _: Ref<ITfComposition>) -> Result<()> {
        self.run(|c| c.composition_terminated())
    }
}
impl ITfTextLayoutSink_Impl for DocSink_Impl {
    fn OnLayoutChange(&self, ctx: Ref<ITfContext>, code: TfLayoutCode, _: Ref<ITfContextView>) -> Result<()> {
        self.run(|c| c.layout_changed(ctx.as_ref(), code))
    }
}

impl ITfTextEditSink_Impl for DocSink_Impl {
    fn OnEndEdit(&self, ctx: Ref<ITfContext>, ec: u32, _: Ref<ITfEditRecord>) -> Result<()> {
        self.run(|core| {
            if let Some(c) = ctx.as_ref() {
                core.text_changed(c, ec);
            }
        })
    }
}

/// TSF 建立的文字服務物件
#[implement(ITfTextInputProcessorEx, ITfThreadMgrEventSink, ITfThreadFocusSink, ITfKeyEventSink, ITfCompartmentEventSink, ITfDisplayAttributeProvider, Agile = false)]
pub struct Tip(Sta<Rc<Core>>);

impl Tip {
    pub fn new() -> Tip {
        Tip(Sta::new(Core::new()))
    }
    fn run<T>(&self, f: impl FnOnce(&Rc<Core>) -> T) -> Result<T> {
        let core = self.0.get()?.clone();                    // 執行期間 TSF 可能釋放 Tip
        core.guard(|| Ok(f(&core)))
    }
}
impl ITfTextInputProcessor_Impl for Tip_Impl {
    fn Activate(&self, tm: Ref<ITfThreadMgr>, tid: u32) -> Result<()> {
        self.ActivateEx(tm, tid, 0)
    }
    fn Deactivate(&self) -> Result<()> {
        self.run(|c| {
            c.deactivate_next();
            c.deactivate();
        })
    }
}
impl ITfTextInputProcessorEx_Impl for Tip_Impl {
    fn ActivateEx(&self, tm: Ref<ITfThreadMgr>, tid: u32, flags: u32) -> Result<()> {
        let tm = tm.ok()?;
        if self.run(|c| c.activate_next(&self.to_interface(), tm, tid, flags))? {
            return Ok(());
        }
        self.run(|c| c.activate(self, tm, tid))?.inspect_err(|_| _ = self.Deactivate())
    }
}
impl ITfThreadMgrEventSink_Impl for Tip_Impl {
    fn OnInitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnSetFocus(&self, now: Ref<ITfDocumentMgr>, _: Ref<ITfDocumentMgr>) -> Result<()> {
        self.run(|c| c.focus_changed(now.as_ref()))
    }
    fn OnPushContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }
    fn OnPopContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }
}
impl ITfThreadFocusSink_Impl for Tip_Impl {
    fn OnSetThreadFocus(&self) -> Result<()> {
        self.run(|c| {
            c.reload_config();
            shared_user().refresh();
            c.check_upgrade();
        })
    }
    fn OnKillThreadFocus(&self) -> Result<()> {
        self.run(|c| {
            c.shift_armed.set(false);
            c.hide_candidates();
            c.hint.hide();
        })
    }
}
impl ITfKeyEventSink_Impl for Tip_Impl {
    fn OnSetFocus(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn OnTestKeyDown(&self, ctx: Ref<ITfContext>, w: WPARAM, _: LPARAM) -> Result<BOOL> {
        self.run(|c| c.test_key(ctx.as_ref(), w).into())
    }
    fn OnKeyDown(&self, ctx: Ref<ITfContext>, w: WPARAM, _: LPARAM) -> Result<BOOL> {
        self.run(|c| c.key(ctx.as_ref(), w).into())
    }
    // 不吃掉 KeyUp，避免應用程式以為 Shift 還按著
    fn OnTestKeyUp(&self, _: Ref<ITfContext>, w: WPARAM, _: LPARAM) -> Result<BOOL> {
        self.run(|c| c.key_up(w))?;
        Ok(FALSE)
    }
    fn OnKeyUp(&self, ctx: Ref<ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        self.OnTestKeyUp(ctx, w, l)
    }
    fn OnPreservedKey(&self, _: Ref<ITfContext>, _: *const GUID) -> Result<BOOL> {
        Ok(FALSE)
    }
}
impl ITfCompartmentEventSink_Impl for Tip_Impl {
    fn OnChange(&self, _: *const GUID) -> Result<()> {
        self.run(|c| c.mode_changed())
    }
}
impl ITfDisplayAttributeProvider_Impl for Tip_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(attr_enum(0))
    }
    fn GetDisplayAttributeInfo(&self, id: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        // SAFETY: 呼叫端提供有效的 GUID
        match unsafe { *id } {
            GUID_ATTR_INPUT => Ok(attr_info(false)),
            GUID_ATTR_ACTIVE => Ok(attr_info(true)),
            _ => Err(E_INVALIDARG.into()),
        }
    }
}
