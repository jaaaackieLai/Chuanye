//! 語音模型：載入 transcribe.cpp 的 DLL 與 Chuanye-voice.gguf，把錄音轉成文字。
//!
//! 結構與函式的型別依 0.6.0 版的 `transcribe.h`。DLL 不和程式一起發布，所以執行時才載入。
use crate::assets;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    mem::{transmute_copy, zeroed},
    path::Path,
    ptr::{NonNull, null_mut},
    sync::OnceLock,
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{
            AddDllDirectory, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS, LoadLibraryExW, SetDefaultDllDirectories,
        },
    },
    core::{HSTRING, PCSTR, h},
};

/// 語音模型要的取樣率，單聲道
pub const SAMPLE_RATE: usize = 16_000;

/// `transcribe_backend_request` 的值
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Backend {
    Cpu = 1,
    Vulkan = 3,
}

impl Backend {
    /// 依序嘗試；前一個不能用時（例如沒有 Vulkan 驅動程式或 VRAM 不足）換下一個
    pub const ORDER: &[Backend] = &[Backend::Vulkan, Backend::Cpu];
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// 使用者取消
    Aborted,
    /// 給使用者看的原因
    Failed(String),
}

/// 辨識的結果
#[derive(Debug, PartialEq, Eq)]
pub struct Transcript {
    pub text: String,
    /// false：語音模型提前停止，只有前面的文字，後面的錄音沒有辨識
    pub complete: bool,
}

type Status = c_int;
const OK: Status = 0;
const ABORTED: Status = 13;
/// 輸出太長或開始重複，所以提前停止：前面的文字仍然可用，但是不完整
const PARTIAL: [Status; 2] = [18, 19];
const MASK_CPU: u32 = 1;
const MASK_VULKAN: u32 = 4;
const STYLE_CLEAN: u32 = 2;

#[repr(C)]
struct InitParams {
    size: u64,
    dir: *const c_char,
    allowed: u32,
}

#[repr(C)]
struct LoadParams {
    size: u64,
    backend: u32,
    device: *mut c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
struct SessionParams {
    size: u64,
    threads: c_int,
    kv_type: u32,
    n_ctx: i32,
}

#[repr(C)]
struct RunParams {
    size: u64,
    task: u32,
    timestamps: u32,
    pnc: u32,
    itn: u32,
    diarize: u32,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    spec_k_drafts: i32,
    vocabulary: *const *const c_char,
    n_vocabulary: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    style: u32,
}

// 大小和 transcribe_sys.rs 的檢查相同；不同時 DLL 會讀到錯的欄位
const _: () = assert!(size_of::<InitParams>() == 24 && size_of::<LoadParams>() == 32 && size_of::<SessionParams>() == 24 && size_of::<RunParams>() == 112);

type Session = *mut c_void;
type LogFn = unsafe extern "C" fn(u32, *const c_char, *mut c_void);
type AbortFn = unsafe extern "C" fn(*mut c_void) -> bool;

struct Library {
    load_params_init: unsafe extern "C" fn(*mut LoadParams),
    session_params_init: unsafe extern "C" fn(*mut SessionParams),
    run_params_init: unsafe extern "C" fn(*mut RunParams),
    open: unsafe extern "C" fn(*const c_char, *const LoadParams, *const SessionParams, *mut Session) -> Status,
    close: unsafe extern "C" fn(Session),
    run: unsafe extern "C" fn(Session, *const f32, c_int, *const RunParams) -> Status,
    set_abort: unsafe extern "C" fn(Session, Option<AbortFn>, *mut c_void),
    full_text: unsafe extern "C" fn(Session) -> *const c_char,
    status_string: unsafe extern "C" fn(Status) -> *const c_char,
}

/// # Safety
/// `F` 必須是這個函式在 `transcribe.h` 的型別
unsafe fn symbol<F: Copy>(dll: HMODULE, name: &CStr) -> Result<F, String> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: name 以 0 結尾；型別由呼叫端保證
    unsafe {
        let f = GetProcAddress(dll, PCSTR(name.as_ptr() as _)).ok_or_else(|| format!("語音模型的執行檔缺少 {}", name.to_string_lossy()))?;
        Ok(transmute_copy(&f))
    }
}

unsafe extern "C" fn quiet(_: u32, _: *const c_char, _: *mut c_void) {}

unsafe extern "C" fn should_abort(stop: *mut c_void) -> bool {
    // SAFETY: stop 是 `Speech::run` 傳入的 `&&dyn Fn() -> bool`，執行期間都有效
    unsafe { (*(stop as *const &dyn Fn() -> bool))() }
}

impl Library {
    /// 一個程序只載入一次；失敗時下次可以重試，因為使用者可能剛裝好缺少的套件
    fn get(dir: &Path) -> Result<&'static Library, String> {
        static LOADED: OnceLock<Library> = OnceLock::new();
        if LOADED.get().is_none() {
            let lib = Library::load(dir)?;
            let _ = LOADED.set(lib);
        }
        Ok(LOADED.get().expect("剛剛已經載入"))
    }

    fn load(dir: &Path) -> Result<Library, String> {
        let engine = assets::engine(&std::path::absolute(dir).map_err(|e| e.to_string())?);
        // SAFETY: 路徑都是以 0 結尾的完整路徑；各函式的型別依 transcribe.h
        unsafe {
            for name in [h!("MSVCP140.dll"), h!("VCRUNTIME140.dll"), h!("VCRUNTIME140_1.dll")] {
                LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|_| "請先安裝 Microsoft Visual C++ 可轉散發套件（x64）")?;
            }
            // 之後載入的 DLL 只會從執行檔的資料夾和 System32 尋找，包含 ggml 自己載入的後端
            SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_USER_DIRS | LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|e| e.message())?;
            AddDllDirectory(&HSTRING::from(engine.as_path()));
            let dll = LoadLibraryExW(&HSTRING::from(engine.join("transcribe.dll").as_path()), None, LOAD_LIBRARY_SEARCH_USER_DIRS | LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(|e| format!("無法載入語音模型的執行檔（{:#010x}）", e.code().0))?;
            let log_set: unsafe extern "C" fn(LogFn, *mut c_void) = symbol(dll, c"transcribe_log_set")?;
            log_set(quiet, null_mut());
            // 只啟用 CPU 和 Vulkan，不會碰到其他後端的驅動程式
            let artifacts = utf8(&engine)?;
            let init: unsafe extern "C" fn(*const InitParams) -> Status = symbol(dll, c"transcribe_init_backends_ex")?;
            let status = init(&InitParams { size: size_of::<InitParams>() as u64, dir: artifacts.as_ptr(), allowed: MASK_CPU | MASK_VULKAN });
            if status != OK {
                return Err(format!("無法啟用語音模型的執行檔（{status}）"));
            }
            Ok(Library {
                load_params_init: symbol(dll, c"transcribe_model_load_params_init")?,
                session_params_init: symbol(dll, c"transcribe_session_params_init")?,
                run_params_init: symbol(dll, c"transcribe_run_params_init")?,
                open: symbol(dll, c"transcribe_open")?,
                close: symbol(dll, c"transcribe_close")?,
                run: symbol(dll, c"transcribe_run")?,
                set_abort: symbol(dll, c"transcribe_set_abort_callback")?,
                full_text: symbol(dll, c"transcribe_full_text")?,
                status_string: symbol(dll, c"transcribe_status_string")?,
            })
        }
    }

    fn describe(&self, status: Status) -> String {
        // SAFETY: 回傳值是 DLL 內的常數字串
        let text = unsafe { CStr::from_ptr((self.status_string)(status)) };
        format!("語音模型發生錯誤：{}", text.to_string_lossy())
    }
}

/// DLL 的路徑參數是 UTF-8
fn utf8(path: &Path) -> Result<CString, String> {
    path.to_str().and_then(|s| CString::new(s).ok()).ok_or_else(|| "語音模型的路徑含有無法處理的字".into())
}

/// 載入後的語音模型。釋放時歸還記憶體與 VRAM
pub struct Speech {
    lib: &'static Library,
    session: NonNull<c_void>,
    path: CString,
    backends: &'static [Backend],
    /// 正在使用 `backends` 的第幾個
    current: usize,
}

// SAFETY: session 同時只能由一個執行緒使用，而所有操作都需要 &mut Speech 或擁有它
unsafe impl Send for Speech {}

impl Speech {
    /// 先試 Vulkan，不能用時改用 CPU
    pub fn load(dir: &Path) -> Result<Speech, String> {
        Speech::load_with(dir, Backend::ORDER)
    }

    /// 依序嘗試 `backends`，用第一個能辨識的
    pub fn load_with(dir: &Path, backends: &'static [Backend]) -> Result<Speech, String> {
        let lib = Library::get(dir)?;
        let path = utf8(&std::path::absolute(dir.join(assets::MODEL.path)).map_err(|e| e.to_string())?)?;
        let mut error = String::new();
        for i in 0..backends.len() {
            match Speech::start(lib, &path, backends, i) {
                Ok(speech) => return Ok(speech),
                Err(status) => error = lib.describe(status),
            }
        }
        Err(error)
    }

    /// 用第 `current` 個後端載入，並確認它能辨識
    fn start(lib: &'static Library, path: &CStr, backends: &'static [Backend], current: usize) -> Result<Speech, Status> {
        let session = Speech::open(lib, path, backends[current])?;
        let mut speech = Speech { lib, session, path: path.into(), backends, current };
        // 先辨識一段靜音：Vulkan 第一次要編譯著色器，在使用者還在說話時做完；也確認 VRAM 真的夠
        speech.run(&[0.0; SAMPLE_RATE / 2], &|| false)?;
        Ok(speech)
    }

    /// 之前因為 VRAM 不足等原因換到後面的後端時，重新嘗試前面的。都不能用時，繼續使用現在的
    pub fn restore(&mut self) {
        if let Some(speech) = (0..self.current).find_map(|i| Speech::start(self.lib, &self.path, self.backends, i).ok()) {
            *self = speech;
        }
    }

    fn open(lib: &Library, path: &CStr, backend: Backend) -> Result<NonNull<c_void>, Status> {
        // SAFETY: 參數結構先由 DLL 填入預設值；path 以 0 結尾；成功時 session 是有效的指標
        unsafe {
            let (mut load, mut params, mut session) = (zeroed(), zeroed(), null_mut());
            (lib.load_params_init)(&mut load);
            (lib.session_params_init)(&mut params);
            load.backend = backend as u32;
            match (lib.open)(path.as_ptr(), &load, &params, &mut session) {
                OK => NonNull::new(session).ok_or(OK),
                status => Err(status),
            }
        }
    }

    pub fn backend(&self) -> Backend {
        self.backends[self.current]
    }

    pub fn model_path(&self) -> &Path {
        Path::new(self.path.to_str().expect("載入時已確認路徑是 UTF-8"))
    }

    /// 辨識 16 kHz 單聲道的錄音。`stop` 回傳 true 時中止
    pub fn transcribe(&mut self, pcm: &[f32], stop: &dyn Fn() -> bool) -> Result<Transcript, Error> {
        loop {
            match self.run(pcm, stop) {
                Ok(transcript) => return Ok(transcript),
                Err(ABORTED) => return Err(Error::Aborted),
                Err(status) => self.next_backend().ok_or_else(|| Error::Failed(self.lib.describe(status)))?,
            }
        }
    }

    /// 執行到一半才失敗（例如別的程式用掉了 VRAM）：換下一個後端。沒有能用的時為 None
    pub fn next_backend(&mut self) -> Option<()> {
        let next = self.current + 1;
        let session = Speech::open(self.lib, &self.path, *self.backends.get(next)?).ok()?;
        // SAFETY: 舊的 session 之後不再使用
        unsafe { (self.lib.close)(self.session.as_ptr()) };
        (self.session, self.current) = (session, next);
        Some(())
    }

    fn run(&mut self, pcm: &[f32], stop: &dyn Fn() -> bool) -> Result<Transcript, Status> {
        let (lib, session) = (self.lib, self.session.as_ptr());
        // SAFETY: session 有效且由 &mut self 獨占；stop 與 pcm 在執行期間有效，結束後移除 callback
        unsafe {
            let mut params: RunParams = zeroed();
            (lib.run_params_init)(&mut params);
            params.language = c"zh".as_ptr();
            params.style = STYLE_CLEAN;
            params.timestamps = 0;
            (lib.set_abort)(session, Some(should_abort), &raw const stop as _);
            let status = (lib.run)(session, pcm.as_ptr(), pcm.len() as c_int, &params);
            (lib.set_abort)(session, None, null_mut());
            if status != OK && !PARTIAL.contains(&status) {
                return Err(status);
            }
            let text = (lib.full_text)(session);
            let text = if text.is_null() { String::new() } else { CStr::from_ptr(text).to_string_lossy().into_owned() };
            Ok(Transcript { text, complete: status == OK })
        }
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        // SAFETY: session 來自 open，只在這裡關閉一次
        unsafe { (self.lib.close)(self.session.as_ptr()) };
    }
}
