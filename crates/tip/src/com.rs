//! COM 與 TSF 的共用小工具
use std::{
    cell::RefCell,
    mem::ManuallyDrop,
    ops::Deref,
    sync::atomic::{AtomicUsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, RPC_E_WRONG_THREAD},
        System::{Threading::GetCurrentThreadId, Variant::*},
        UI::TextServices::*,
    },
    core::*,
};

static REFS: AtomicUsize = AtomicUsize::new(0);

/// 還有物件存在時，系統不能卸載 DLL
pub fn can_unload() -> bool {
    REFS.load(Ordering::SeqCst) == 0
}
pub fn lock_server(lock: bool) {
    if lock { REFS.fetch_add(1, Ordering::SeqCst) } else { REFS.fetch_sub(1, Ordering::SeqCst) };
}

/// 只在建立它的執行緒使用的值。
///
/// 註冊的執行緒模型是 Apartment，TSF 只會在同一個執行緒呼叫；萬一應用程式弄錯，回傳錯誤，不碰裡面的資料。
/// 每個 COM 物件都有一個 `Sta`，所以也由它計算 DLL 的參考計數。
pub struct Sta<T> {
    thread: u32,
    value: ManuallyDrop<T>,
}
// SAFETY: get 與 drop 都先確認執行緒，其他執行緒碰不到 value
unsafe impl<T> Send for Sta<T> {}
unsafe impl<T> Sync for Sta<T> {}

impl<T> Sta<T> {
    pub fn new(value: T) -> Sta<T> {
        lock_server(true);
        // SAFETY: 沒有前置條件
        Sta { thread: unsafe { GetCurrentThreadId() }, value: ManuallyDrop::new(value) }
    }
    fn is_owner(&self) -> bool {
        // SAFETY: 沒有前置條件
        unsafe { GetCurrentThreadId() == self.thread }
    }
    pub fn get(&self) -> Result<&T> {
        if self.is_owner() { Ok(&self.value) } else { Err(RPC_E_WRONG_THREAD.into()) }
    }
}
impl<T> Drop for Sta<T> {
    fn drop(&mut self) {
        if self.is_owner() {
            // SAFETY: 只在這裡釋放一次
            unsafe { ManuallyDrop::drop(&mut self.value) };
            lock_server(false);
        }                                                    // 在別的執行緒：寧可洩漏，DLL 也留著
    }
}

/// 可重入時安全的欄位：取出的是複本，舊值在借用結束後才釋放
pub struct Slot<T>(RefCell<Option<T>>);

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Slot(RefCell::new(None))
    }
}
impl<T> Slot<T> {
    pub fn set(&self, v: T) {
        drop(self.0.replace(Some(v)));
    }
    pub fn take(&self) -> Option<T> {
        self.0.take()
    }
}
impl<T: Clone> Slot<T> {
    pub fn get(&self) -> Option<T> {
        self.0.borrow().clone()
    }
}

/// 交給 TSF 的 UTF-16 字串。即使是空字串，指標也有效（有些程式會檢查）
pub struct Text(Vec<u16>);

impl Text {
    pub fn new(s: &str) -> Text {
        let mut v = Vec::with_capacity(s.len() + 1);
        v.extend(s.encode_utf16());
        Text(v)
    }
}
impl Deref for Text {
    type Target = [u16];
    fn deref(&self) -> &[u16] {
        &self.0
    }
}

/// 呼叫成功但沒有給物件時，windows 套件回傳代碼為 S_OK 的 Err；直接往外傳會變成「成功」
pub fn required<T>(r: Result<T>) -> Result<T> {
    r.map_err(|e| if e.code().is_ok() { E_FAIL.into() } else { e })
}

/// 註冊事件接收器；取消時用 [`unadvise`]
pub fn advise<S: Interface>(source: &impl Interface, sink: &S) -> Option<(ITfSource, u32)> {
    let source: ITfSource = source.cast().ok()?;
    // SAFETY: S::IID 就是 sink 的介面
    let cookie = unsafe { source.AdviseSink(&S::IID, &sink.cast::<IUnknown>().ok()?) }.ok()?;
    Some((source, cookie))
}
pub fn unadvise((source, cookie): (ITfSource, u32)) {
    // SAFETY: cookie 來自同一個 source
    unsafe { _ = source.UnadviseSink(cookie) };
}

/// 正在監看的文件；註冊失敗時也記住，不重複嘗試
#[derive(Default)]
pub struct Watch(Slot<(ITfContext, Option<(ITfSource, u32)>)>);

impl Watch {
    pub fn is(&self, c: Option<&ITfContext>) -> bool {
        self.0.get().as_ref().map(|w| &w.0) == c
    }
    pub fn stop(&self) {
        if let Some(a) = self.0.take().and_then(|w| w.1) {
            unadvise(a);
        }
    }
    /// 先 [`stop`](Self::stop) 再呼叫
    pub fn start<S: Interface>(&self, c: &ITfContext, sink: &S) {
        self.0.set((c.clone(), advise(c, sink)));
    }
}

/// 目前的選取範圍；沒有選取時是游標的位置
///
/// # Safety
/// `ec` 必須是目前的編輯工作階段
pub unsafe fn selection(ec: u32, c: &ITfContext) -> Option<ITfRange> {
    let (mut s, mut n) = ([TF_SELECTION::default()], 0);
    // SAFETY: 輸出參數都在堆疊上；range 只取出一次
    unsafe {
        let ok = c.GetSelection(ec, TF_DEFAULT_SELECTION, &mut s, &mut n).is_ok();
        ManuallyDrop::take(&mut s[0].range).filter(|_| ok && n > 0)
    }
}

pub fn compartment(owner: &impl Interface, id: &GUID) -> Option<ITfCompartment> {
    // SAFETY: id 在呼叫期間有效
    unsafe { owner.cast::<ITfCompartmentMgr>().ok()?.GetCompartment(id).ok() }
}
/// 沒設定過或型別不對時回傳 None
pub fn compartment_value(owner: &impl Interface, id: &GUID) -> Option<u32> {
    // SAFETY: 先確認型別是 VT_I4 才讀 lVal
    unsafe {
        let v = compartment(owner, id)?.GetValue().ok()?;
        (v.vt() == VT_I4).then(|| v.Anonymous.Anonymous.Anonymous.lVal as u32)
    }
}
