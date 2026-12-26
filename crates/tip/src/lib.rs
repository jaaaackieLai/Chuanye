//! 輸入法 DLL：會載入每個使用輸入法的程式。
//!
//! panic 不能離開這個模組：對外的進入點都用 `catch_unwind` 包住（見 `Core::guard`）。
mod candwin;
mod com;
mod register;
mod service;
mod ui;

use common::ids::CLSID_CHUANYE;
use std::{
    ffi::c_void,
    panic::{catch_unwind, set_hook},
    sync::Once,
};
use windows::{
    Win32::{Foundation::*, System::Com::*},
    core::*,
};

fn guard(f: impl FnOnce() -> Result<()> + std::panic::UnwindSafe) -> HRESULT {
    catch_unwind(f).unwrap_or(Err(E_UNEXPECTED.into())).into()
}

#[implement(IClassFactory, Agile = false)]
struct Factory {
    _ref: com::Sta<()>,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        // SAFETY: COM 規定 out 可寫入
        unsafe { out.write(std::ptr::null_mut()) };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let (iid, out) = (iid as usize, out as usize);       // 指標本身不影響 panic 安全
        guard(move || {
            let tip: IUnknown = service::Tip::new().into();
            // SAFETY: 呼叫端提供有效的 IID 與輸出指標
            unsafe { tip.query(iid as *const GUID, out as *mut *mut c_void) }.ok()
        })
        .ok()
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        com::lock_server(lock.as_bool());
        Ok(())
    }
}

/// # Safety
/// 由 COM 呼叫，指標依 COM 規定有效
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    static QUIET: Once = Once::new();
    // SAFETY: 見上
    unsafe {
        out.write(std::ptr::null_mut());
        if *clsid != CLSID_CHUANYE {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        // 預設的 hook 會把訊息寫到應用程式的主控台；這個設定只影響 DLL 自己的標準程式庫
        QUIET.call_once(|| set_hook(Box::new(|_| {})));
        let factory: IUnknown = Factory { _ref: com::Sta::new(()) }.into();
        factory.query(iid, out)
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if com::can_unload() { S_OK } else { S_FALSE }
}
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    guard(register::register)
}
#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    guard(register::unregister)
}
