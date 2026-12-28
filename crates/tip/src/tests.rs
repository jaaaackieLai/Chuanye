//! 重入與 panic。直接在執行緒內建立 TSF 文件，不需要視窗焦點，也不需要安裝輸入法。
//! 一般行為由 tests/test_tip.cpp 檢查。
use super::*;
use common::save_config;
use std::{panic, sync::Once};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_LBUTTONUP};

thread_local! {
    static PANICS: Cell<u32> = const { Cell::new(0) };
}

/// TSF 通知候選清單開啟時呼叫的函式：可以重入，並決定是否由輸入法顯示候選窗
#[implement(ITfUIElementSink, Agile = false)]
struct UiSink(Sta<Box<dyn Fn() -> bool>>);

impl ITfUIElementSink_Impl for UiSink_Impl {
    fn BeginUIElement(&self, _: u32, show: *mut BOOL) -> Result<()> {
        let v = self.0.get()?();
        // SAFETY: TSF 提供可寫入的指標
        unsafe { show.write(v.into()) };
        Ok(())
    }
    fn UpdateUIElement(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn EndUIElement(&self, _: u32) -> Result<()> {
        Ok(())
    }
}

struct Fixture {
    tm: ITfThreadMgr,
    doc: ITfDocumentMgr,
    ctx: ITfContext,
    tip: ComObject<Tip>,
    core: Rc<Core>,
}

impl Fixture {
    fn new() -> Rc<Fixture> {
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            // 不碰使用者自己的設定與學習紀錄
            // SAFETY: 其他測試也先經過這裡，這時還沒有人讀取環境變數
            unsafe { std::env::set_var("CHUANYE_HOME", std::env::temp_dir().join(format!("chuanye-tip-{}", std::process::id()))) };
            let mut cfg = AppConfig::default();
            cfg.ed.learn = false;                            // 測試同時執行，學習會互相影響
            assert!(save_config(&cfg));
            let default = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                PANICS.set(PANICS.get() + 1);
                default(info);
            }));
        });
        // SAFETY: 每個測試在自己的執行緒建立自己的 TSF
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
            SetKeyboardState(&[0; 256]).unwrap();
            let tm: ITfThreadMgr = CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
            let tid = tm.Activate().unwrap();
            let doc = tm.CreateDocumentMgr().unwrap();
            let (mut ctx, mut ec) = (None, 0);
            doc.CreateContext(tid, 0, None, &mut ctx, &mut ec).unwrap();
            let ctx = ctx.unwrap();
            doc.Push(&ctx).unwrap();
            tm.SetFocus(&doc).unwrap();
            let tip = ComObject::new(Tip::new());
            let core = tip.get().0.get().unwrap().clone();
            tip.to_interface::<ITfTextInputProcessorEx>().ActivateEx(&tm, tid, 0).unwrap();
            assert!(shared_model().is_some(), "缺少 build/model.bin");
            Rc::new(Fixture { tm, doc, ctx, tip, core })
        }
    }
    fn key(&self, k: VIRTUAL_KEY) -> Result<BOOL> {
        // SAFETY: 沒有前置條件
        unsafe { self.tip.to_interface::<ITfKeyEventSink>().OnKeyDown(&self.ctx, WPARAM(k.0 as usize), LPARAM(0)) }
    }
    /// 輸入「ㄓㄨㄥ」，文件中出現一個字
    fn type_zhong(&self) {
        for k in [VK_5, VK_J, VK_OEM_2, VK_SPACE] {
            assert!(self.key(k).unwrap().as_bool());
        }
    }
    fn text(&self) -> String {
        let out = Rc::new(RefCell::new(String::new()));
        let (o, ctx) = (out.clone(), self.ctx.clone());
        let read = move |_: &Rc<Core>, ec| {
            let (mut buf, mut n) = ([0; 64], 0);
            // SAFETY: ec 是目前的編輯工作階段
            unsafe {
                let r = ctx.GetStart(ec)?;
                r.ShiftEnd(ec, 64, &mut 0, std::ptr::null())?;
                r.GetText(ec, 0, &mut buf, &mut n)?;
            }
            *o.borrow_mut() = String::from_utf16_lossy(&buf[..n as usize]);
            Ok(())
        };
        self.core.session(&self.ctx, TF_ES_READ, read).unwrap();
        out.take()
    }
    /// 候選清單開啟的通知裡執行 `f`，然後開啟候選
    fn open_candidates_and(self: &Rc<Self>, f: impl Fn(&Fixture) + 'static) {
        let me = Rc::downgrade(self);
        self.open_candidates(move || {
            f(&me.upgrade().unwrap());
            true
        });
    }
    fn open_candidates(&self, on_begin: impl Fn() -> bool + 'static) {
        let sink: ITfUIElementSink = UiSink(Sta::new(Box::new(on_begin))).into();
        let a = advise(&self.tm, &sink).unwrap();
        self.type_zhong();
        assert!(self.key(VK_DOWN).unwrap().as_bool());
        unadvise(a);
    }
    /// 停用並釋放一切，確認沒有循環參考
    fn close(self: Rc<Self>) {
        let f = Rc::into_inner(self).unwrap();
        // SAFETY: 對應 new
        unsafe {
            f.tip.to_interface::<ITfTextInputProcessorEx>().Deactivate().unwrap();
            f.doc.Pop(TF_POPF_ALL).unwrap();
            f.tm.Deactivate().unwrap();
        }
        let core = Rc::downgrade(&f.core);
        drop(f);
        assert!(core.upgrade().is_none(), "停用後還有人持有 Core");
    }
}

#[test]
fn types_commits_and_releases() {
    let f = Fixture::new();
    f.type_zhong();
    assert_eq!(f.text(), "中");
    assert!(f.core.comp.get().is_some());
    assert!(f.key(VK_RETURN).unwrap().as_bool());
    assert_eq!(f.text(), "中");
    assert!(f.core.comp.get().is_none());
    f.close();
    assert_eq!(PANICS.get(), 0);
}

/// 應用程式在 BeginUIElement 裡做這些事時，不能 panic，之後也要能正常打字
/// 語音聽寫用 VK_PACKET 送出文字。輸入法攔截它的話，文字就不會出現
#[test]
fn dictated_text_passes_through() {
    let f = Fixture::new();
    assert!(f.core.chinese());
    assert!(!f.test_key(VK_PACKET) && !f.key(VK_PACKET).unwrap().as_bool());
    f.type_zhong();                                          // 還在組字時也一樣
    assert!(!f.test_key(VK_PACKET) && !f.key(VK_PACKET).unwrap().as_bool());
    assert_eq!(f.text(), "中");
    f.close();
}

#[test]
fn reentry_while_opening_candidates() {
    // SAFETY（以下所有區塊）: 沒有前置條件
    let actions: [(&str, fn(&Fixture)); 6] = [
        ("nothing", |_| {}),
        ("focus", |f| unsafe { f.tip.to_interface::<ITfThreadMgrEventSink>().OnSetFocus(None, &f.doc) }.unwrap()),
        ("kill focus", |f| unsafe { f.tip.to_interface::<ITfThreadFocusSink>().OnKillThreadFocus() }.unwrap()),
        ("terminated", |f| f.core.composition_terminated()),
        ("toggle", |f| f.core.toggle()),
        ("key", |f| _ = f.key(VK_ESCAPE).unwrap()),
    ];
    for (name, action) in actions {
        let f = Fixture::new();
        f.open_candidates_and(action);
        let open = name == "nothing";
        assert_eq!((f.core.ui.get().is_some(), f.core.win.visible()), (open, open), "{name}");
        if !f.core.chinese() {
            f.core.toggle();
        }
        f.core.finish_composition();
        f.type_zhong();
        assert!(f.text().contains('中'), "{name}");
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

/// UI-less：應用程式自己畫候選窗，我們只提供資料
#[test]
fn application_draws_candidates() {
    let f = Fixture::new();
    f.open_candidates(|| false);
    let ui = f.core.ui.get().unwrap();
    assert!(!ui.show && !f.core.win.visible());
    let list = ui.obj.to_interface::<ITfCandidateListUIElementBehavior>();
    // SAFETY: 沒有前置條件
    unsafe {
        let n = list.GetCount().unwrap();
        assert!(n > 1 && list.GetString(n).is_err());
        let second = String::from_utf16_lossy(&list.GetString(1).unwrap());
        list.SetSelection(1).unwrap();
        list.Finalize().unwrap();
        assert_eq!(f.text(), second);
        assert_eq!(list.GetCount().unwrap(), 0);             // 候選關閉後，留著的物件不再提供資料
    }
    drop((ui, list));
    f.close();
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn deactivate_while_opening_candidates() {
    let f = Fixture::new();
    f.open_candidates_and(|f| unsafe { f.tip.to_interface::<ITfTextInputProcessorEx>().Deactivate() }.unwrap());
    assert!(!f.core.win.visible() && f.core.ui.get().is_none() && f.core.tm().is_err());
    assert!(!f.key(VK_5).unwrap().as_bool());
    f.close();
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn panic_in_session_keeps_text_and_recovers() {
    let f = Fixture::new();
    f.type_zhong();
    // 復原時排入的工作階段接著執行，TSF 回報的是它的結果，所以不檢查回傳值
    _ = f.core.session(&f.ctx, TF_ES_READWRITE, |_, _| panic!("測試"));
    assert_eq!(f.text(), "中");
    assert!(f.core.comp.get().is_none() && f.core.ed(|e| e.is_empty()));
    f.type_zhong();
    assert_eq!(f.text(), "中中");
    f.close();
    assert_eq!(PANICS.get(), 1);
}

/// 連復原步驟都 panic 時，仍然只回傳錯誤
#[test]
fn panic_in_key_event_returns_failure() {
    let f = Fixture::new();
    let held = f.core.ed.borrow_mut();
    assert_eq!(f.key(VK_5).unwrap_err().code(), E_UNEXPECTED);
    drop(held);
    assert!(PANICS.get() >= 2);
    f.type_zhong();
    assert_eq!(f.text(), "中");
    f.close();
}

/// 掃過整個候選窗，每一格都點一次，回傳點得到的候選
fn clickable(n: usize, sel: usize) -> (Vec<usize>, i32) {
    let picked = Rc::new(RefCell::new(std::collections::BTreeSet::new()));
    let log = picked.clone();
    let win = CandWindow::new(move |a| {
        if let crate::candwin::Action::Pick(i) = a {
            log.borrow_mut().insert(i);
        }
    });
    let items = vec![CandItem { text: "中".into(), learned: false }; n];
    win.show(HWND::default(), RECT { left: 200, top: 200, right: 202, bottom: 224 }, CandView { items, rows: 9, sel, pages: n.div_ceil(9), ..Default::default() }, 16);
    let mut r = RECT::default();
    // SAFETY: 視窗屬於這個執行緒
    unsafe {
        GetClientRect(win.hwnd(), &mut r).unwrap();
        for y in (0..r.bottom).step_by(8) {
            for x in (0..r.right).step_by(8) {
                SendMessageW(win.hwnd(), WM_LBUTTONUP, None, Some(LPARAM((y << 16 | x) as isize)));
            }
        }
    }
    let picked = picked.borrow().iter().copied().collect();
    (picked, r.right)
}

#[test]
fn every_expanded_candidate_is_clickable() {
    let (one, narrow) = clickable(9, 0);
    assert_eq!(one, (0..9).collect::<Vec<_>>());
    let (all, wide) = clickable(40, 12);
    assert_eq!(all, (0..40).collect::<Vec<_>>());
    assert!(wide > narrow * 3);
    // 螢幕放不下時捲動：看得到正在選的那一欄，寬度不變
    let (n, last) = (900, 899);
    let (start, w0) = clickable(n, 0);
    let (end, w1) = clickable(n, last);
    assert!(start[0] == 0 && start.len() < n && start.len() % 9 == 0);
    assert!(end[0] > 0 && end.last() == Some(&last) && end.windows(2).all(|p| p[1] == p[0] + 1));
    assert_eq!(w0, w1);
}

#[test]
fn window_callbacks_may_panic_or_drop_the_window() {
    let click = |h| {
        let row = LPARAM(40 << 16 | 20);
        // SAFETY: h 是這個執行緒的視窗
        unsafe { SendMessageW(h, WM_LBUTTONUP, None, Some(row)) }
    };
    let view = || CandView { rows: 9, items: vec![CandItem { text: "中".into(), learned: false }; 9], pages: 1, ..Default::default() };
    Fixture::new().close();                                  // 安裝 panic 計數器

    let w = CandWindow::new(|_| panic!("測試"));
    w.show(HWND::default(), RECT::default(), view(), 16);
    assert_eq!(click(w.hwnd()).0, 0);
    assert_eq!(PANICS.get(), 1);
    drop(w);

    let slot: Rc<Slot<CandWindow>> = Rc::default();
    let s = Rc::downgrade(&slot);
    let w = CandWindow::new(move |_| _ = s.upgrade().unwrap().take());
    w.show(HWND::default(), RECT::default(), view(), 16);
    let h = w.hwnd();
    slot.set(w);
    click(h);
    assert!(slot.take().is_none());
    // SAFETY: 只查詢
    assert!(!unsafe { IsWindow(Some(h)) }.as_bool());
    assert_eq!(PANICS.get(), 1);
}

// ---------------------------------------------------------------- 英文補字
/// 測試自己決定何時回覆的預測方法，用來檢查延後回覆
#[derive(Default)]
struct SlowPredictor(RefCell<Vec<(u64, String, engine::Reply)>>);

impl engine::Predictor for SlowPredictor {
    fn predict(&self, seq: u64, before: &str, reply: engine::Reply) {
        self.0.borrow_mut().push((seq, before.into(), reply));
    }
}
impl SlowPredictor {
    fn asked(&self) -> Vec<String> {
        self.0.borrow().iter().map(|x| x.1.clone()).collect()
    }
    /// 回覆第 i 個問題
    fn answer(&self, i: usize, rest: &str) {
        let (seq, _, reply) = self.0.borrow_mut().remove(i);
        reply(seq, Some(engine::Completion { rest: rest.into(), ..Default::default() }));
    }
}

fn pump(ms: u32) {
    pump_until(ms, || true);
}
/// 處理訊息至少 `ms` 毫秒，再等到 `done`。很慢的機器上，計時器和背景執行緒會晚很多，所以不能只等固定的時間
fn pump_until(ms: u32, done: impl Fn() -> bool) {
    const LIMIT: u32 = 10_000;                               // 正常不會等到這裡；超過時由呼叫者的檢查回報失敗
    // SAFETY: 標準訊息迴圈
    unsafe {
        let (start, mut m) = (GetTickCount(), MSG::default());
        loop {
            let passed = GetTickCount().wrapping_sub(start);
            if passed >= LIMIT || passed >= ms && done() {
                return;
            }
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            windows::Win32::System::Threading::Sleep(1);
        }
    }
}

impl Fixture {
    /// 英文模式，並提供系統插入點（這個文件沒有版面，位置由插入點決定）
    fn english() -> Rc<Fixture> {
        let f = Fixture::new();
        f.core.toggle();
        assert!(!f.core.chinese());
        // SAFETY: 視窗與插入點屬於這個執行緒
        unsafe {
            let h = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!(""), WS_POPUP, 300, 300, 200, 50, None, None, Some(instance()), None).unwrap();
            windows::Win32::UI::WindowsAndMessaging::CreateCaret(h, None, 1, 20).unwrap();
        }
        f
    }
    /// 應用程式自己插入文字，輸入法沒有參與
    fn insert(&self, s: &str) {
        let (ctx, s) = (self.ctx.clone(), Text::new(s));
        let write = move |_: &Rc<Core>, ec| {
            // SAFETY: ec 是目前的編輯工作階段
            let r = unsafe { ctx.cast::<ITfInsertAtSelection>()?.InsertTextAtSelection(ec, INSERT_TEXT_AT_SELECTION_FLAGS(0), &s) }?;
            set_caret(ec, &ctx, &r, s.len());
            Ok(())
        };
        self.core.session(&self.ctx, TF_ES_READWRITE, write).unwrap();
    }
    /// 打字：按鍵不被攔截，再由應用程式插入字母
    fn type_english(&self, s: &str) {
        for c in s.chars() {
            let k = match c {
                ' ' => VK_SPACE,
                '\'' => VK_OEM_7,
                _ => VIRTUAL_KEY(c.to_ascii_uppercase() as u16),
            };
            assert!(!self.key(k).unwrap().as_bool(), "{c}");
            self.insert(&c.to_string());
        }
    }
    /// 單獨按一下左邊或右邊的 Shift
    fn tap_shift(&self, left: bool) {
        let mut state = [0u8; 256];
        state[VK_SHIFT.0 as usize] = 0x80;
        state[if left { VK_LSHIFT } else { VK_RSHIFT }.0 as usize] = 0x80;
        let sink = self.tip.to_interface::<ITfKeyEventSink>();
        // SAFETY: 只改變這個執行緒的按鍵狀態
        unsafe {
            SetKeyboardState(&state).unwrap();
            _ = sink.OnKeyDown(&self.ctx, WPARAM(VK_SHIFT.0 as usize), LPARAM(0)).unwrap();
            SetKeyboardState(&[0; 256]).unwrap();
            _ = sink.OnKeyUp(&self.ctx, WPARAM(VK_SHIFT.0 as usize), LPARAM(0)).unwrap();
        }
    }
    fn test_key(&self, k: VIRTUAL_KEY) -> bool {
        // SAFETY: 沒有前置條件
        unsafe { self.tip.to_interface::<ITfKeyEventSink>().OnTestKeyDown(&self.ctx, WPARAM(k.0 as usize), LPARAM(0)) }.unwrap().as_bool()
    }
    /// 游標移到第 at 個字；`select` 是選取的字數
    fn move_caret(&self, at: i32, select: i32) {
        let ctx = self.ctx.clone();
        let f = move |_: &Rc<Core>, ec| {
            // SAFETY: ec 是目前的編輯工作階段
            unsafe {
                let r = ctx.GetStart(ec)?;
                r.ShiftEnd(ec, at + select, &mut 0, std::ptr::null())?;
                r.ShiftStart(ec, at, &mut 0, std::ptr::null())?;
                let mut s = [TF_SELECTION { range: ManuallyDrop::new(Some(r)), style: TF_SELECTIONSTYLE { ase: TF_AE_NONE, fInterimChar: FALSE } }];
                let done = ctx.SetSelection(ec, &s);
                ManuallyDrop::drop(&mut s[0].range);
                done
            }
        };
        self.core.session(&self.ctx, TF_ES_READWRITE, f).unwrap();
    }
    /// 等補字窗定位後，是否看得到
    fn hinted(&self) -> bool {
        pump_until(60, || !self.core.hint.placing());
        self.core.hint.visible()
    }
}

#[test]
fn tab_completes_the_word() {
    for test_first in [true, false] {                        // 有些程式只呼叫 OnKeyDown
        let f = Fixture::english();
        f.type_english("see you tomor");
        assert!(f.hinted());
        assert!(!test_first || f.test_key(VK_TAB));
        assert_eq!(f.text(), "see you tomor", "OnTestKeyDown 不能改文件");
        assert!(f.key(VK_TAB).unwrap().as_bool());
        assert_eq!(f.text(), "see you tomorrow");
        assert!(!f.hinted());
        assert!(!f.test_key(VK_TAB) && !f.key(VK_TAB).unwrap().as_bool(), "補完後，Tab 屬於應用程式");
        f.type_english(" mor");                              // 補完後接著打字，仍然正常
        assert!(f.text().starts_with("see you tomorrow mor"));
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn tab_belongs_to_the_application_without_a_hint() {
    let f = Fixture::english();
    assert!(!f.test_key(VK_TAB) && !f.key(VK_TAB).unwrap().as_bool());
    f.type_english("zzzqx");
    assert!(!f.hinted());
    assert!(!f.test_key(VK_TAB) && !f.key(VK_TAB).unwrap().as_bool());
    assert_eq!(f.text(), "zzzqx");
    f.close();
    assert_eq!(PANICS.get(), 0);
}

/// 游標不在預測時的位置：不插入文字，Tab 傳給應用程式
#[test]
fn moving_the_caret_cancels_the_hint() {
    let f = Fixture::english();
    f.type_english("see you tomor");
    assert!(f.hinted());
    f.core.hint.watched.stop();                                 // 應用程式沒有通知游標移動
    f.move_caret(3, 0);
    assert!(!f.test_key(VK_TAB) && !f.key(VK_TAB).unwrap().as_bool());
    assert_eq!(f.text(), "see you tomor");

    let g = Fixture::english();
    g.type_english("see you tomor");
    assert!(g.hinted());
    pump(600);                                               // 打完字之後過一陣子才點滑鼠
    assert!(g.hinted());
    let slow = Rc::new(SlowPredictor::default());
    g.core.hint.use_predictor(slow.clone());
    g.move_caret(3, 0);
    assert!(!g.hinted());
    assert!(slow.asked().is_empty(), "點擊滑鼠不是打字，不做新的預測");
    g.close();
    f.close();
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn no_hint_inside_a_word_or_with_a_selection() {
    let f = Fixture::english();
    f.insert("xrow");
    f.move_caret(0, 0);
    f.type_english("tomor");                                 // tomor|xrow
    assert!(!f.hinted());
    f.close();
    let f = Fixture::english();
    let slow = Rc::new(SlowPredictor::default());
    f.core.hint.use_predictor(slow.clone());
    f.insert("see tomor");
    assert!(!f.key(VK_R).unwrap().as_bool());
    f.move_caret(3, 6);                                      // 選取「 tomor」，第一個字不是字母
    assert!(slow.asked().is_empty());
    f.close();
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn other_keys_hide_the_hint_but_escape_does_not() {
    for (k, stays) in [(VK_ESCAPE, true), (VK_SHIFT, true), (VK_SPACE, false), (VK_LEFT, false), (VK_RETURN, false), (VK_1, false)] {
        let f = Fixture::english();
        f.type_english("see you tomor");
        assert!(f.hinted());
        assert!(!f.test_key(k) && !f.key(k).unwrap().as_bool());
        assert_eq!(f.core.hint.visible(), stays, "{k:?}");
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn chinese_mode_setting_and_focus_control_the_hint() {
    let f = Fixture::english();
    f.type_english("see you tomor");
    assert!(f.hinted());
    f.core.toggle();
    assert!(!f.core.hint.visible(), "切換到中文");
    f.core.toggle();
    f.type_english("r");
    assert!(f.hinted());
    // SAFETY: 沒有前置條件
    unsafe { f.tip.to_interface::<ITfThreadFocusSink>().OnKillThreadFocus() }.unwrap();
    assert!(!f.core.hint.visible(), "失去焦點");
    f.close();

    let f = Fixture::english();
    f.core.cfg.borrow_mut().english_hint = false;
    f.type_english("see you tomor");
    assert!(!f.hinted(), "設定關閉");
    f.close();
    assert_eq!(PANICS.get(), 0);
}

/// 停用鍵盤的文件（例如密碼欄）：連前文都不讀取
#[test]
fn never_reads_disabled_documents() {
    let f = Fixture::english();
    let slow = Rc::new(SlowPredictor::default());
    f.core.hint.use_predictor(slow.clone());
    let c = compartment(&f.ctx, &GUID_COMPARTMENT_KEYBOARD_DISABLED).unwrap();
    // SAFETY: 值在呼叫期間有效
    unsafe { c.SetValue(f.core.tid.get(), &VARIANT::from(1)) }.unwrap();
    f.type_english("tomor");
    assert!(slow.asked().is_empty());
    f.close();
    assert_eq!(PANICS.get(), 0);
}

/// 日後的神經模型會延後回覆
#[test]
fn late_replies_are_ignored() {
    let f = Fixture::english();
    let slow = Rc::new(SlowPredictor::default());
    f.core.hint.use_predictor(slow.clone());
    f.type_english("to");
    assert_eq!(slow.asked(), ["t", "to"]);
    slow.answer(0, "he");                                    // 較舊的問題
    assert!(!f.hinted());
    slow.answer(0, "morrow");
    assert!(f.hinted());
    assert!(f.key(VK_TAB).unwrap().as_bool());
    assert_eq!(f.text(), "tomorrow");

    f.type_english(" t");
    assert!(!f.key(VK_SPACE).unwrap().as_bool());            // 按了別的鍵之後才回覆
    slow.answer(0, "he");
    assert!(!f.hinted());

    f.insert(" ");
    f.type_english("t");
    // SAFETY: 沒有前置條件
    unsafe { f.tip.to_interface::<ITfTextInputProcessorEx>().Deactivate() }.unwrap();
    slow.answer(0, "he");                                    // 停用後才回覆
    pump(60);
    assert!(!f.core.hint.visible());
    f.close();
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn arrows_belong_to_the_application_without_multiple_hints() {
    for key in [VK_UP, VK_DOWN] {
        let f = Fixture::english();
        assert!(!f.test_key(key) && !f.key(key).unwrap().as_bool());
        f.type_english("see you tomor");
        assert!(f.hinted());
        assert!(!f.test_key(key) && !f.key(key).unwrap().as_bool());
        assert!(!f.hinted());
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn arrows_select_a_hint_and_tab_completes_it() {
    for (keys, word) in [
        (&[VK_DOWN][..], "tonight"),
        (&[VK_UP][..], "there"),
        (&[VK_DOWN, VK_UP][..], "tomorrow"),
        (&[VK_UP, VK_DOWN][..], "tomorrow"),
    ] {
        let f = Fixture::english();
        f.type_english("see you t");
        assert!(f.hinted());
        for &key in keys {
            assert!(f.test_key(key) && f.key(key).unwrap().as_bool());
            assert_eq!(f.text(), "see you t");
        }
        assert!(f.test_key(VK_TAB) && f.key(VK_TAB).unwrap().as_bool());
        assert_eq!(f.text(), format!("see you {word}"));
        assert!(!f.hinted());
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

/// 相同的第一個字母，Tab 採用第一列，滑鼠則能直接選其他列。
#[test]
fn prefix_choices_use_the_clicked_row_or_tab() {
    for (index, word) in [(None, "tomorrow"), (Some(1), "tonight"), (Some(2), "there")] {
        let f = Fixture::english();
        f.type_english("see you t");
        assert!(f.hinted());
        if let Some(i) = index {
            let hwnd = f.core.hint.hwnd();
            let mut r = RECT::default();
            // SAFETY: 視窗屬於這個執行緒。依實際高度點擊該列中心。
            unsafe {
                GetClientRect(hwnd, &mut r).unwrap();
                let y = r.bottom * (2 * i + 1) / 6;
                SendMessageW(hwnd, WM_LBUTTONUP, None, Some(LPARAM(((y << 16) | (r.right / 2)) as isize)));
            }
        } else {
            assert!(f.test_key(VK_TAB) && f.key(VK_TAB).unwrap().as_bool());
        }
        assert_eq!(f.text(), format!("see you {word}"));
        assert!(!f.hinted());
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn a_click_cannot_apply_a_stale_prefix() {
    let f = Fixture::english();
    f.type_english("see you t");
    assert!(f.hinted());
    f.core.hint.watched.stop();
    f.move_caret(3, 0);
    // SAFETY: 視窗屬於這個執行緒。模擬前文已變，應用程式卻未通知。
    unsafe {
        let hwnd = f.core.hint.hwnd();
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r).unwrap();
        SendMessageW(hwnd, WM_LBUTTONUP, None, Some(LPARAM(((r.bottom / 2) << 16 | 5) as isize)));
    }
    assert_eq!(f.text(), "see you t");
    assert!(!f.hinted());
    f.close();
    assert_eq!(PANICS.get(), 0);
}

/// 補字窗用滑鼠點擊，等同按 Tab
#[test]
fn clicking_the_hint_completes_the_word() {
    let f = Fixture::english();
    f.type_english("see you tomor");
    assert!(f.hinted());
    // SAFETY: 視窗屬於這個執行緒
    unsafe { SendMessageW(f.core.hint.hwnd(), WM_LBUTTONUP, None, Some(LPARAM(5 << 16 | 5))) };
    assert_eq!(f.text(), "see you tomorrow");
    f.close();
    assert_eq!(PANICS.get(), 0);
}

/// 繼續打出相同的字母時，補字窗不會先消失再出現
#[test]
fn typing_along_keeps_the_hint_open() {
    let f = Fixture::english();
    f.type_english("see you tomo");
    assert!(f.hinted());
    f.type_english("r");
    assert!(f.core.hint.visible());
    assert!(f.key(VK_TAB).unwrap().as_bool());
    assert_eq!(f.text(), "see you tomorrow");
    f.close();
    assert_eq!(PANICS.get(), 0);
}

// ---------------------------------------------------------------- 重排
impl Fixture {
    /// 輸入「ㄍㄨㄥ ㄕˋ」：「公式」或「公事」要看前文
    fn type_gongshi(&self) {
        for k in [VK_E, VK_J, VK_OEM_2, VK_SPACE, VK_G, VK_4] {
            assert!(self.key(k).unwrap().as_bool());
        }
    }
    fn reranked(before: &str, prepare: impl Fn(&Fixture)) -> (Rc<Fixture>, String) {
        assert!(rerank::available(), "缺少 build/rerank.bin，或 CPU 不支援 AVX2");
        let f = Fixture::new();
        prepare(&f);
        f.insert(before);
        f.type_gongshi();
        let text = f.text().strip_prefix(before).unwrap().to_string();
        (f, text)
    }
}

#[test]
fn the_text_before_the_caret_decides_the_characters() {
    for (before, want) in [("這題數學要先代入", "公式"), ("他從來不在家裡談", "公事")] {
        let (f, _) = Fixture::reranked(before, |_| {});
        pump_until(0, || f.core.rerank.waiting() == 0);      // 其他測試同時執行，結果可能晚到
        assert_eq!(f.text(), format!("{before}{want}"));
        assert!(f.key(VK_RETURN).unwrap().as_bool());
        assert_eq!(f.text(), format!("{before}{want}"));
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}

/// 很慢的電腦：先顯示中文模型的結果，之後再更新
#[test]
fn late_reranks_update_the_composition() {
    let slow = |f: &Fixture| f.core.rerank.never_wait();
    let (plain, first) = Fixture::reranked("", |f| f.core.cfg.borrow_mut().ed.rerank = false);
    plain.close();
    // 選一個會改變中文模型結果的前文
    let (before, want) = if first == "公式" { ("他從來不在家裡談", "公事") } else { ("這題數學要先代入", "公式") };
    let (f, _) = Fixture::reranked(before, slow);
    pump_until(0, || f.core.rerank.waiting() == 0);
    assert_eq!(f.text(), format!("{before}{want}"));
    assert_eq!(f.core.rerank.waiting(), 0);

    // 結果回來之前就送出：文件不再改變
    assert!(f.key(VK_RETURN).unwrap().as_bool());
    slow(&f);
    f.type_gongshi();
    assert!(f.key(VK_RETURN).unwrap().as_bool());
    let sent = f.text();
    pump(300);
    assert_eq!(f.text(), sent);
    f.close();
    assert_eq!(PANICS.get(), 0);
}

#[test]
fn rerank_can_be_turned_off() {
    let off = |f: &Fixture| {
        f.core.cfg.borrow_mut().ed.rerank = false;
        f.core.ed(|e| e.cfg.rerank = false);
    };
    let results: Vec<String> = ["這題數學要先代入", "他從來不在家裡談"]
        .map(|before| {
            let (f, text) = Fixture::reranked(before, off);
            assert!(!f.core.rerank.running(), "關閉時不建立執行緒");
            f.close();
            text
        })
        .into();
    assert_eq!(results[0], results[1], "關閉時不看前文");
}

/// 設定可以停用左邊的 Shift，右邊的 Shift 仍然切換中英
#[test]
fn left_shift_can_be_turned_off() {
    for (off, left, toggles) in [(false, true, true), (false, false, true), (true, true, false), (true, false, true)] {
        let f = Fixture::new();
        f.core.cfg.borrow_mut().disable_left_shift = off;
        let was = f.core.chinese();
        f.tap_shift(left);
        assert_eq!(f.core.chinese() != was, toggles, "停用左 Shift={off}，按左邊={left}");
        f.close();
    }
    assert_eq!(PANICS.get(), 0);
}
