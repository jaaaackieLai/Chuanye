//! 更新後不必重新開機：DLL 發現登錄的版本不是自己時，載入新版 DLL，把工作交給它。
//!
//! TSF 仍然持有舊的 `Tip`，由它持有新版的 `Tip`（`next`），並轉達啟用與停用。
//! 兩個版本之間只有 COM 介面，所以彼此的內部可以不同。舊 DLL 留在行程內，但不再收到任何事件。
use super::*;
use common::installed_dll;
use windows::Win32::{
    System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    UI::Input::KeyboardAndMouse::GetFocus,
};

/// 每個版本的模型各佔約 140 MB 位址空間，而且不會釋放。32 位元程式快用完時就不再換版本
const ROOM: u64 = 600 << 20;

#[derive(Default)]
pub(super) struct Upgrade {
    /// 接手的新版
    next: Slot<ITfTextInputProcessorEx>,
    /// TSF 啟用時的旗標，以及這個物件；交接失敗時用來重新啟用自己
    flags: Cell<u32>,
    me: Slot<windows::core::Weak<ITfTextInputProcessorEx>>,
    /// 等計時器交接
    due: Cell<bool>,
    /// 無法使用的 DLL，不再嘗試
    bad: RefCell<Option<PathBuf>>,
}

/// 新版 DLL 的位置。登錄的就是這個 DLL 時為 None。
///
/// 各版本裝在 `<安裝資料夾>\<版本>\`。不在同一個安裝資料夾時也是 None：開發中的 DLL 不能把工作交給已安裝的版本
pub(super) fn newer() -> Option<PathBuf> {
    let (dll, own) = (installed_dll()?, module_path());
    let root = |p: &Path| Some(p.parent()?.parent()?.as_os_str().to_ascii_lowercase());
    (root(&dll) == root(&own) && !dll.as_os_str().eq_ignore_ascii_case(own.as_os_str())).then_some(dll)
}
fn has_room() -> bool {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: dwLength 正確
    unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() && m.ullAvailVirtual > ROOM
}
/// 載入 `dll` 並建立它的 `Tip`。不經過 COM，因為 COM 會沿用已經載入的舊 DLL
fn create(dll: &Path) -> Option<ITfTextInputProcessorEx> {
    type GetClassObject = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut std::ffi::c_void) -> HRESULT;
    // SAFETY: DllGetClassObject 的型別由 COM 規定。DLL 不卸載，所以取得的物件一直有效
    unsafe {
        let module = LoadLibraryExW(&HSTRING::from(dll), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        if HINSTANCE::from(module) == instance() {
            return None;                                     // 同一個 DLL 的另一種路徑寫法
        }
        let get = std::mem::transmute::<unsafe extern "system" fn() -> isize, GetClassObject>(GetProcAddress(module, s!("DllGetClassObject"))?);
        let mut factory = None::<IClassFactory>;
        get(&CLSID_CHUANYE, &IClassFactory::IID, &raw mut factory as _).ok().ok()?;
        factory?.CreateInstance(None).ok()
    }
}

impl Core {
    /// 可以接手的新版 DLL
    fn candidate(&self) -> Option<PathBuf> {
        newer().filter(|d| self.upgrade.bad.borrow().as_ref() != Some(d))
    }
    fn next_version(&self) -> Option<ITfTextInputProcessorEx> {
        let dll = self.candidate()?;
        if !has_room() {
            return None;                                     // 之後可能有空間，所以不記成無法使用
        }
        let next = create(&dll);
        if next.is_none() {
            self.upgrade.bad.replace(Some(dll));
        }
        next
    }

    /// 啟用時已經有新版：直接交給它。回傳 false 時由這個版本工作
    pub(super) fn activate_next(&self, me: &ITfTextInputProcessorEx, tm: &ITfThreadMgr, tid: u32, flags: u32) -> bool {
        self.upgrade.flags.set(flags);
        if let Ok(me) = me.downgrade() {
            self.upgrade.me.set(me);
        }
        self.next_version().is_some_and(|next| self.start(next, tm, tid))
    }
    fn start(&self, next: ITfTextInputProcessorEx, tm: &ITfThreadMgr, tid: u32) -> bool {
        // SAFETY: tm 與 tid 來自 TSF 對這個物件的啟用
        if unsafe { next.ActivateEx(tm, tid, self.upgrade.flags.get()) }.is_ok() {
            self.upgrade.next.set(next);
            return true;
        }
        self.upgrade.bad.replace(newer());
        false
    }
    /// 有新版在工作時，停用它
    pub(super) fn deactivate_next(&self) {
        self.upgrade.due.set(false);
        if let Some(next) = self.upgrade.next.take() {
            // SAFETY: 對應 start
            unsafe { _ = next.Deactivate() };
        }
    }

    /// 焦點改變時檢查有沒有新版。TSF 正在通知各個接收者，這時不能取消註冊，所以交給計時器
    pub(super) fn check_upgrade(&self) {
        if self.active.get() && self.candidate().is_some() {
            self.upgrade.due.set(true);
            // SAFETY: 沒有前置條件
            self.win.wake_after(unsafe { GetFocus() }, 1);
        }
    }
    /// 計時器：不在組字時，把工作交給新版，並保留中英模式
    pub(super) fn hand_over(self: &Rc<Self>) {
        if !self.upgrade.due.get() || !self.active.get() || self.comp.get().is_some() || !self.ed(|e| e.is_empty()) {
            return;                                          // 組字中：下次焦點改變時再檢查
        }
        self.upgrade.due.set(false);
        let (Ok(tm), tid, flags) = (self.tm(), self.tid.get(), self.upgrade.flags.get()) else { return };
        let Some(next) = self.next_version() else { return };
        let modes = [&OPEN, &CONVERSION].map(|id| (id, self.mode(id, 1)));
        self.deactivate();
        if !self.start(next, &tm, tid) && let Some(me) = self.upgrade.me.get().and_then(|m| m.upgrade()) {
            // SAFETY: 同上。新版已經記成無法使用，所以會由這個版本工作
            unsafe { _ = me.ActivateEx(&tm, tid, flags) };
        }
        for (id, value) in modes {
            if let Some(c) = compartment(&tm, id) {
                // SAFETY: 值在呼叫期間有效
                unsafe { _ = c.SetValue(tid, &VARIANT::from(value as i32)) };
            }
        }
    }
}
