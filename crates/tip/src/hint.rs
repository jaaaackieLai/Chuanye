//! 英文補字：在英文模式讀取前文、顯示補字窗、處理上下鍵和 Tab。
//!
//! 流程：字母鍵（不攔截）→ 應用程式插入字母 → `OnEndEdit` → 讀前文 → `Predictor` → 補字窗。
//! 各應用程式的差異：
//! - 按鍵沒有被攔截時，有些只呼叫 `OnTestKeyDown`，有些只呼叫 `OnKeyDown`，所以兩者都要記錄按鍵。
//! - Edge 和 Chrome 在 `OnEndEdit` 裡回報的游標位置慢一個字母，所以稍後才定位。
//! - 一次按鍵可能通知兩次。
//! - Edge 的密碼欄讀得到密碼，所以要先判斷密碼欄，再讀取前文。
use super::*;
use engine::{CONTEXT, Completion, EnglishModel, Predictor};
use windows::Win32::UI::TextServices::InputScope;

/// 按鍵之後這段時間內的文字變動，才當成打字的結果
const TYPING_MS: u32 = 500;
/// 等應用程式更新版面，再取得游標位置
const LAYOUT_MS: u32 = 15;
/// 這些程式自己用 Tab 補完：終端機與程式編輯器
const EXCLUDED: [&str; 12] = [
    "windowsterminal.exe", "openconsole.exe", "conhost.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "mintty.exe", "code.exe", "cursor.exe",
    "devenv.exe", "idea64.exe", "pycharm64.exe",
];
/// 不讀取前文的輸入欄：密碼、私密、各種 PIN 碼
const SECRET_SCOPES: [i32; 6] = [31, 61, 63, 64, 65, 66];

/// 目前有效的補字
#[derive(Clone)]
struct Current {
    ctx: ITfContext,
    before: String,
    answer: Completion,
    sel: usize,
}

pub struct Hint {
    win: CandWindow,
    /// 監看文字變動
    pub(super) watched: Watch,
    current: Slot<Current>,
    /// 最近一次預測用的前文
    last: Slot<String>,
    /// 最近一次按下字母鍵的時間；按了別的鍵就清除
    typed: Cell<Option<u32>>,
    /// 最新問題的序號
    seq: Cell<u64>,
    rect: Cell<RECT>,
    predictor: Slot<Rc<dyn Predictor>>,
}

impl Hint {
    pub(super) fn new(on_action: impl Fn(Action) + 'static) -> Hint {
        Hint {
            win: CandWindow::new(on_action),
            watched: Watch::default(),
            current: Slot::default(),
            last: Slot::default(),
            typed: Cell::default(),
            seq: Cell::default(),
            rect: Cell::default(),
            predictor: Slot::default(),
        }
    }
    /// 隱藏補字窗。還沒回覆的預測也一起作廢
    pub(super) fn hide(&self) {
        self.seq.set(self.seq.get() + 1);
        if self.current.take().is_some() {
            self.win.hide();
        }
    }
    /// 離開這個文件或英文模式
    pub(super) fn leave(&self) {
        self.typed.set(None);
        self.hide();
        self.last.take();
        self.watched.stop();
    }
    pub(super) fn destroy(&self) {
        self.leave();
        self.win.destroy();
    }
    fn just_typed(&self) -> bool {
        // SAFETY: 沒有前置條件
        self.typed.get().is_some_and(|t| unsafe { GetTickCount() }.wrapping_sub(t) < TYPING_MS)
    }
    fn predictor(&self) -> Option<Rc<dyn Predictor>> {
        if self.predictor.get().is_none() {
            self.predictor.set(Rc::new(shared_english()?));
        }
        self.predictor.get()
    }
}
#[cfg(test)]
impl Hint {
    pub(super) fn visible(&self) -> bool {
        self.win.visible()
    }
    /// 有補字，但計時器還沒把補字窗定位
    pub(super) fn placing(&self) -> bool {
        self.current.get().is_some() && !self.visible()
    }
    pub(super) fn hwnd(&self) -> HWND {
        self.win.hwnd()
    }
    pub(super) fn use_predictor(&self, p: Rc<dyn Predictor>) {
        self.predictor.set(p);
    }
}

fn shared_english() -> Option<&'static EnglishModel> {
    static MODEL: OnceLock<Option<EnglishModel>> = OnceLock::new();
    MODEL.get_or_init(|| load_model("english.bin", env!("CY_ENGLISH_FILE"), EnglishModel::load)).as_ref()
}

fn excluded_app() -> bool {
    static EXCLUDED_APP: OnceLock<bool> = OnceLock::new();
    *EXCLUDED_APP.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        let name = exe.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().to_lowercase());
        name.is_some_and(|n| EXCLUDED.contains(&n.as_str()))
    })
}

impl Core {
    /// 英文模式的按鍵。`press` 是 false 時只詢問會不會攔截。回傳是否攔截
    pub(super) fn english_key(self: &Rc<Self>, c: Option<&ITfContext>, w: WPARAM, press: bool) -> bool {
        let key = make_key(w);
        let combined = key.ctrl || key.alt;
        match VIRTUAL_KEY(w.0 as u16) {
            // 單獨按下時不影響打字。Esc 可能是要關閉對話框，所以不改變補字窗
            VK_ESCAPE | VK_CAPITAL | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU => false,
            vk @ (VK_TAB | VK_UP | VK_DOWN) if !combined && !key.shift => self.hint_key(vk, press),
            VIRTUAL_KEY(0x41..=0x5A) | VK_OEM_7 | VK_BACK if !combined => {
                if let Some(c) = c.filter(|c| self.hint_allowed(c)) {
                    // SAFETY: 沒有前置條件
                    self.hint.typed.set(Some(unsafe { GetTickCount() }));
                    self.watch_text(c);
                } else {
                    self.hint.leave();
                }
                false
            }
            _ => {
                self.hint.typed.set(None);
                self.hint.hide();
                let Some(mark) = key.english_punctuation() else { return false };
                let Some(c) = c.filter(|c| self.writable(c)) else { return false };
                if !press {
                    return true;
                }
                let ctx = c.clone();
                self.session(c, TF_ES_READWRITE, move |core, ec| core.apply(ec, &ctx, &mark.to_string())).is_ok()
            }
        }
    }
    fn hint_allowed(&self, c: &ITfContext) -> bool {
        self.cfg.borrow().english_hint && !excluded_app() && self.writable(c)
    }
    fn watch_text(self: &Rc<Self>, c: &ITfContext) {
        if self.hint.watched.is(Some(c)) {
            return;
        }
        self.hint.hide();
        self.hint.last.take();
        self.hint.watched.stop();
        let sink: ITfTextEditSink = DocSink(Sta::new(Rc::downgrade(self))).into();
        self.hint.watched.start(c, &sink);
        self.watch_layout(Some(c));
    }

    /// 文件的文字或選取變了
    pub(super) fn text_changed(self: &Rc<Self>, c: &ITfContext, ec: u32) {
        if self.chinese() || !self.active.get() {
            return;
        }
        if !self.hint.just_typed() {
            // 不是打字造成的（例如點擊滑鼠）：只確認目前的補字還有沒有效，不做新的預測
            if let Some(now) = self.hint.current.get() && self.text_before(ec, c, false).as_ref() != Some(&now.before) {
                self.hint.hide();
            }
            return;
        }
        let Some(before) = self.text_before(ec, c, false) else {
            self.hint.last.take();
            return self.hint.hide();
        };
        if self.hint.last.get().as_ref() == Some(&before) {
            return;                                          // 同一次按鍵的第二個通知
        }
        self.hint.last.set(before.clone());
        let Some(p) = self.hint.predictor() else { return };
        let seq = self.hint.seq.get() + 1;
        self.hint.seq.set(seq);
        let (me, ctx, text) = (Rc::downgrade(self), c.clone(), before.clone());
        let reply = move |seq, answer| {
            if let Some(core) = me.upgrade().filter(|c| c.hint.seq.get() == seq) {
                core.predicted(ctx, text, answer);
            }
        };
        p.predict(seq, &before, Box::new(reply));
    }
    fn predicted(self: &Rc<Self>, ctx: ITfContext, before: String, answer: Option<Completion>) {
        let Some(answer) = answer else { return self.hint.hide() };
        let owner = window_of(&ctx);
        self.hint.current.set(Current { ctx, before, answer, sel: 0 });
        if self.hint.win.visible() {
            self.draw_hint(owner);                           // 內容要立刻換成新的，因為使用者可能馬上按 Tab
        }
        self.hint.win.wake_after(owner, LAYOUT_MS);
    }
    fn draw_hint(&self, owner: HWND) {
        let pt = self.cfg.borrow().font_pt;
        if let Some(now) = self.hint.current.get() {
            let answer = now.answer;
            let hints = if answer.alternatives.is_empty() {
                vec![answer.rest]
            } else {
                answer.suffixes().map(|rest| format!("{}{rest}", answer.prefix)).collect()
            };
            self.hint.win.show(owner, self.hint.rect.get(), CandView { hints, sel: now.sel, ..Default::default() }, pt);
        }
    }
    /// 前文和預測時相同
    fn unchanged(&self, ec: u32, x: &Current) -> bool {
        self.text_before(ec, &x.ctx, false).as_ref() == Some(&x.before)
    }
    /// 把補字窗移到游標旁
    pub(super) fn place_hint(self: &Rc<Self>) {
        let Some(now) = self.hint.current.get() else { return };
        let c = now.ctx.clone();
        let placed = self.session(&c, TF_ES_READ, move |core, ec| {
            if core.hint.current.get().is_none_or(|x| x.before != now.before) {
                return Ok(());                               // 延後執行期間已經換成別的補字
            }
            let rect = core.caret_rect(ec, &now.ctx).filter(|_| core.unchanged(ec, &now));
            let visible = core.hint.win.visible();
            match rect {
                // 內容在 predicted 已經換好，位置也相同，不必重畫
                Some(r) if visible && r == core.hint.rect.get() => {}
                // 不是打字造成的移動就是捲動
                Some(r) if !visible || core.hint.just_typed() => {
                    core.hint.rect.set(r);
                    core.draw_hint(window_of(&now.ctx));
                }
                _ => core.hint.hide(),
            }
            Ok(())
        });
        if placed.is_err() {
            self.hint.hide();
        }
    }
    pub(super) fn hint_layout_changed(self: &Rc<Self>, c: &ITfContext) {
        // 還沒顯示時，由計時器定位
        if self.hint.win.visible() && self.hint.current.get().is_some_and(|x| x.ctx == *c) {
            self.place_hint();
        }
    }

    /// 上下鍵選取，Tab 補完。前文改變時把按鍵留給應用程式。
    fn hint_key(self: &Rc<Self>, vk: VIRTUAL_KEY, press: bool) -> bool {
        self.hint.typed.set(None);
        let Some(mut now) = self.hint.current.get().filter(|n| self.hint.win.visible() && (vk == VK_TAB || !n.answer.alternatives.is_empty())) else {
            self.hint.hide();
            return false;
        };
        let same = Rc::new(Cell::new(false));
        let (s, n) = (same.clone(), now.clone());
        let read = self.session(&now.ctx, TF_ES_SYNC | TF_ES_READ, move |core, ec| {
            s.set(core.unchanged(ec, &n));
            Ok(())
        });
        if read.is_err() || !same.get() {
            self.hint.hide();
            return false;
        }
        if !press {
            return true;
        }
        if vk == VK_TAB {
            self.complete(now);
        } else {
            let count = 1 + now.answer.alternatives.len();
            now.sel = if vk == VK_UP { (now.sel + count - 1) % count } else { (now.sel + 1) % count };
            let owner = window_of(&now.ctx);
            self.hint.current.set(now);
            self.draw_hint(owner);
        }
        true
    }
    pub(super) fn click_hint(self: &Rc<Self>, index: usize) {
        if let Some(mut now) = self.hint.current.get().filter(|_| self.hint.win.visible()) {
            self.hint.typed.set(None);
            now.sel = index;
            self.complete(now);
        }
    }
    fn complete(self: &Rc<Self>, now: Current) {
        self.hint.hide();
        let c = now.ctx.clone();
        _ = self.session(&c, TF_ES_READWRITE, move |core, ec| {
            // TSF 可能延後執行，所以寫入前再確認一次
            if let Some(rest) = now.answer.suffixes().nth(now.sel) && core.unchanged(ec, &now) {
                core.apply(ec, &now.ctx, rest)?;
            }
            Ok(())
        });
    }

    /// 游標前的文字。密碼欄、有選取文字時為 None。`inside` 是 false 時，游標在單字中間也是 None
    pub(super) fn text_before(&self, ec: u32, c: &ITfContext, inside: bool) -> Option<String> {
        if !self.writable(c) || password_window() {
            return None;
        }
        // SAFETY: ec 是目前的編輯工作階段；所有輸出參數都在堆疊上
        unsafe {
            let caret = selection(ec, c)?;
            if !caret.IsEmpty(ec).ok()?.as_bool() || secret_scope(ec, c, &caret) {
                return None;
            }
            let read = |back: i32, ahead: i32| {
                let (r, mut moved) = (caret.Clone().ok()?, 0);
                r.ShiftStart(ec, back, &mut moved, std::ptr::null()).ok()?;
                r.ShiftEnd(ec, ahead, &mut moved, std::ptr::null()).ok()?;
                let (mut buf, mut n) = ([0; CONTEXT], 0);
                r.GetText(ec, 0, &mut buf, &mut n).ok()?;
                Some(String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]))
            };
            // 讀不到游標後面的字時，當成沒有字
            if !inside && read(0, 1).is_some_and(|s| s.starts_with(char::is_alphanumeric)) {
                return None;
            }
            read(-(CONTEXT as i32), 0)
        }
    }
}

/// 文件所在的視窗；取不到時用有焦點的視窗
pub(super) fn window_of(c: &ITfContext) -> HWND {
    // SAFETY: 沒有前置條件
    unsafe { c.GetActiveView().and_then(|v| v.GetWnd()).ok().filter(|h| !h.is_invalid()).unwrap_or_else(|| GetFocus()) }
}
fn password_window() -> bool {
    // SAFETY: 只查詢視窗。ES_PASSWORD 只對文字框有意義，所以先確認類別
    unsafe {
        let (h, mut name) = (GetFocus(), [0; 64]);
        let n = GetClassNameW(h, &mut name) as usize;
        String::from_utf16_lossy(&name[..n]).to_ascii_lowercase().contains("edit") && GetWindowLongW(h, GWL_STYLE) & ES_PASSWORD != 0
    }
}
/// 應用程式說這是密碼或私密的輸入欄。沒有提供資料時為 false
fn secret_scope(ec: u32, c: &ITfContext, at: &ITfRange) -> bool {
    let scopes = || -> Result<bool> {
        // SAFETY: ec 是目前的編輯工作階段；陣列由 GetInputScopes 配置，依規定用 CoTaskMemFree 釋放
        unsafe {
            let v = required(c.GetAppProperty(&GUID_PROP_INPUTSCOPE))?.GetValue(ec, at)?;
            let scope: ITfInputScope = IUnknown::try_from(&v)?.cast()?;
            let (mut list, mut n) = (std::ptr::null_mut::<InputScope>(), 0);
            scope.GetInputScopes(&mut list, &mut n)?;
            if list.is_null() {
                return Ok(false);
            }
            let secret = std::slice::from_raw_parts(list, n as usize).iter().any(|s| SECRET_SCOPES.contains(&s.0));
            CoTaskMemFree(Some(list as _));
            Ok(secret)
        }
    };
    scopes().unwrap_or(false)
}
