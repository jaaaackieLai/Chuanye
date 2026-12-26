//! 更新與語音模型共用的對話框：說明、選項、下載進度
use std::{
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
};
use update::{Error, Progress};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, S_OK, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::{HRESULT, HSTRING, PCWSTR, w},
};

/// 程式自己的圖示
pub const APP_ICON: PCWSTR = PCWSTR(1 as _);

/// 有自訂按鈕時顯示成大型選項，並附上 `link`（文字, 網址）。回傳按下的按鈕
pub fn show(owner: Option<HWND>, title: &str, icon: PCWSTR, head: &str, body: &str, buttons: &[TASKDIALOG_BUTTON], link: (&str, &str)) -> i32 {
    let (title, head, body) = (HSTRING::from(title), HSTRING::from(head), HSTRING::from(body));
    let (footer, url) = (HSTRING::from(format!("<a>{}</a>", link.0)), HSTRING::from(link.1));
    let mut config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner.unwrap_or_default(),
        // SAFETY: 取得自己的模組代碼
        hInstance: unsafe { GetModuleHandleW(None) }.unwrap_or_default().into(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | position(owner),
        pszWindowTitle: PCWSTR(title.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: icon },
        pszMainInstruction: PCWSTR(head.as_ptr()),
        pszContent: PCWSTR(body.as_ptr()),
        ..Default::default()
    };
    if buttons.is_empty() {
        config.dwCommonButtons = TDCBF_CLOSE_BUTTON;
    } else {
        config.dwFlags = config.dwFlags | TDF_USE_COMMAND_LINKS | TDF_ENABLE_HYPERLINKS; // 結構沒有對齊，不能用 |=
        config.pButtons = buttons.as_ptr();
        config.cButtons = buttons.len() as u32;
        config.pszFooter = PCWSTR(footer.as_ptr());
        config.pfCallback = Some(open_link);
        config.lpCallbackData = url.as_ptr() as isize;
    }
    let mut id = 0;
    // SAFETY: config 指向的字串與按鈕在對話框關閉前都有效
    let _ = unsafe { TaskDialogIndirect(&config, Some(&mut id), None, None) };
    id
}

fn position(owner: Option<HWND>) -> TASKDIALOG_FLAGS {
    if owner.is_some() { TDF_POSITION_RELATIVE_TO_WINDOW } else { TASKDIALOG_FLAGS(0) }
}

unsafe extern "system" fn open_link(_: HWND, msg: u32, _: WPARAM, _: LPARAM, url: isize) -> HRESULT {
    if msg == TDN_HYPERLINK_CLICKED.0 as u32 {
        // SAFETY: url 是 show() 傳入的字串，對話框關閉前都有效
        unsafe { ShellExecuteW(None, w!("open"), PCWSTR(url as _), None, None, SW_SHOWNORMAL) };
    }
    S_OK
}

struct Job {
    progress: Progress,
    size: u64,
    finished: AtomicBool,
}

unsafe extern "system" fn progress_proc(hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM, job: isize) -> HRESULT {
    // SAFETY: job 是 progress() 的區域變數，對話框關閉前都有效；各欄位可跨執行緒讀寫
    let job = unsafe { &*(job as *const Job) };
    let send = |msg: TASKDIALOG_MESSAGES, w: usize, l: isize| {
        // SAFETY: hwnd 是正在呼叫這個函式的對話框
        unsafe { SendMessageW(hwnd, msg.0 as u32, Some(WPARAM(w)), Some(LPARAM(l))) };
    };
    match TASKDIALOG_NOTIFICATIONS(msg as i32) {
        TDN_CREATED => send(TDM_SET_PROGRESS_BAR_RANGE, 0, 1000 << 16),
        TDN_TIMER => {
            send(TDM_SET_PROGRESS_BAR_POS, (job.progress.done.load(Relaxed) * 1000 / job.size) as usize, 0);
            if job.finished.load(Relaxed) {
                send(TDM_CLICK_BUTTON, IDOK.0 as usize, 0);
            }
        }
        TDN_BUTTON_CLICKED if w.0 == IDCANCEL.0 as usize && !job.finished.load(Relaxed) => job.progress.cancel.store(true, Relaxed),
        _ => {}
    }
    S_OK
}

/// 在背景執行 `work`，期間顯示進度，可以取消。回傳（結果, 使用者是否按了取消）
pub fn progress<T: Send>(owner: Option<HWND>, title: &str, head: &str, body: &str, size: u64, work: impl FnOnce(&Progress) -> Result<T, Error> + Send) -> (Result<T, Error>, bool) {
    let job = Job { progress: Progress::default(), size: size.max(1), finished: AtomicBool::new(false) };
    let (title, head, body) = (HSTRING::from(title), HSTRING::from(head), HSTRING::from(body));
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner.unwrap_or_default(),
        dwFlags: TDF_SHOW_PROGRESS_BAR | TDF_CALLBACK_TIMER | TDF_ALLOW_DIALOG_CANCELLATION | position(owner),
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(head.as_ptr()),
        pszContent: PCWSTR(body.as_ptr()),
        pfCallback: Some(progress_proc),
        lpCallbackData: &raw const job as isize,
        ..Default::default()
    };
    thread::scope(|s| {
        let worker = s.spawn(|| {
            let result = work(&job.progress);
            job.finished.store(true, Relaxed);
            result
        });
        let mut id = 0;
        // SAFETY: config 指向的字串與 job 在對話框關閉前都有效
        let shown = unsafe { TaskDialogIndirect(&config, Some(&mut id), None, None) };
        let cancelled = shown.is_err() || id == IDCANCEL.0;
        if cancelled {
            job.progress.cancel.store(true, Relaxed);
        }
        (worker.join().unwrap_or(Err(Error::Network)), cancelled)
    })
}
