//! COM 與 TSF 註冊（需要系統管理員權限，由安裝程式呼叫）
use crate::service::module_path;
use common::{class_key, ids::*};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, Registry::*},
        UI::{Input::KeyboardAndMouse::HKL, TextServices::*},
    },
    core::*,
};

const CATEGORIES: [GUID; 7] = [
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    GUID_TFCAT_TIPCAP_COMLESS,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
];

struct Apartment(HRESULT);

impl Apartment {
    fn enter() -> Apartment {
        // SAFETY: Drop 會在同一個執行緒對應地結束
        Apartment(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) })
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0.is_ok() {
            // SAFETY: 對應成功的 CoInitializeEx
            unsafe { CoUninitialize() };
        }
    }
}

/// `name` 是常數；null 是機碼的預設值
fn set(key: &str, name: PCWSTR, value: &HSTRING) -> Result<()> {
    let size = (value.len() + 1) * size_of::<u16>();
    // SAFETY: HSTRING 以 0 結尾，size 包含結尾的 0
    unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(key), name, REG_SZ.0, Some(value.as_ptr() as _), size as u32) }.ok()
}
fn create<T: Interface>(clsid: &GUID) -> Result<T> {
    // SAFETY: 呼叫端已進入 COM
    unsafe { CoCreateInstance(clsid, None, CLSCTX_INPROC_SERVER) }
}

pub fn register() -> Result<()> {
    let _com = Apartment::enter();
    try_register().inspect_err(|_| _ = remove())
}
pub fn unregister() -> Result<()> {
    let _com = Apartment::enter();
    remove()
}

fn try_register() -> Result<()> {
    let path = HSTRING::from(module_path().as_path());
    let key = class_key();
    let server = format!(r"{key}\InprocServer32");
    set(&key, PCWSTR::null(), &NAME.into())?;
    set(&server, PCWSTR::null(), &path)?;
    set(&server, w!("ThreadingModel"), &"Apartment".into())?;
    // SAFETY: 所有參數在呼叫期間有效
    unsafe {
        let name = HSTRING::from(NAME);
        create::<ITfInputProcessorProfileMgr>(&CLSID_TF_InputProcessorProfiles)?.RegisterProfile(&CLSID_CHUANYE, LANGID, &GUID_PROFILE, &name, &path, 0, HKL::default(), 0, true, 0)?;
        let cm: ITfCategoryMgr = create(&CLSID_TF_CategoryMgr)?;
        CATEGORIES.iter().try_for_each(|c| cm.RegisterCategory(&CLSID_CHUANYE, c, &CLSID_CHUANYE))
    }
}
/// 每一步都盡力執行；只有登錄檔刪不掉才算失敗
fn remove() -> Result<()> {
    // SAFETY: 所有參數在呼叫期間有效
    unsafe {
        if let Ok(cm) = create::<ITfCategoryMgr>(&CLSID_TF_CategoryMgr) {
            for c in &CATEGORIES {
                _ = cm.UnregisterCategory(&CLSID_CHUANYE, c, &CLSID_CHUANYE);
            }
        }
        if let Ok(pm) = create::<ITfInputProcessorProfileMgr>(&CLSID_TF_InputProcessorProfiles) {
            _ = pm.UnregisterProfile(&CLSID_CHUANYE, LANGID, &GUID_PROFILE, 0);
        }
        if let Ok(p) = create::<ITfInputProcessorProfiles>(&CLSID_TF_InputProcessorProfiles) {
            _ = p.Unregister(&CLSID_CHUANYE);
        }
        match RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(class_key())) {
            ERROR_FILE_NOT_FOUND => Ok(()),
            e => e.ok(),
        }
    }
}
