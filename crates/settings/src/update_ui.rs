//! 更新的介面：通知、詢問、下載進度、啟動安裝檔。
//! 原則：只通知；使用者按下「安裝」之後才會下載與執行任何東西。
use crate::{
    VERSION, base,
    dialogs::{self, APP_ICON},
};
use common::{ids::NAME, load_config, user_dir};
use std::{
    fs,
    path::Path,
    process::ExitCode,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use update::{Error, Installer, Release, Status};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            SystemInformation::GetLocalTime,
            Threading::{CreateMutexW, GetExitCodeProcess, INFINITE, WaitForSingleObject},
            WindowsProgramming::{GetPrivateProfileStringW, WritePrivateProfileStringW},
        },
        UI::{Controls::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, h, w},
};

// ---------------------------------------------------------------- 狀態檔（與 config.ini 分開，避免每次檢查都讓輸入法重讀設定）
fn state_path(dir: &Path) -> HSTRING {
    HSTRING::from(dir.join("update.ini").as_path())
}

fn get_state(key: PCWSTR) -> String {
    let mut buf = [0; 128];
    // SAFETY: 字串在呼叫期間有效；回傳值是寫入 buf 的字數
    let len = user_dir().map_or(0, |d| unsafe { GetPrivateProfileStringW(h!("update"), key, h!(""), Some(&mut buf), &state_path(d)) });
    String::from_utf16_lossy(&buf[..len as usize])
}

fn put_state(key: PCWSTR, value: &str) {
    let Some(dir) = user_dir() else { return };
    let _ = fs::create_dir(dir);
    // SAFETY: 字串在呼叫期間有效
    let _ = unsafe { WritePrivateProfileStringW(h!("update"), key, &HSTRING::from(value), &state_path(dir)) };
}

fn check_and_record() -> Status {
    let status = update::check(base(), VERSION);
    // SAFETY: 沒有參數
    let t = unsafe { GetLocalTime() };
    put_state(w!("last_check"), &format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute));
    let result = match &status {
        Status::New(r) => &format!("有新版 {}", r.version),
        Status::Latest => "已是最新",
        Status::NotPublished => "找不到發布的版本",
        Status::Offline => "無法連線",
        Status::Invalid => "更新資訊有誤",
    };
    put_state(w!("result"), result);
    status
}

/// 給設定畫面顯示
// ---------------------------------------------------------------- 對話框
/// 有自訂按鈕時顯示成大型選項，並附上 changes（更新內容）的連結
fn dialog(owner: Option<HWND>, icon: PCWSTR, head: &str, body: &str, buttons: &[TASKDIALOG_BUTTON], changes: &str) -> i32 {
    dialogs::show(owner, &title(), icon, head, body, buttons, ("查看這一版的更新內容", changes))
}

fn title() -> String {
    format!("{NAME} 更新")
}

fn info(owner: Option<HWND>, head: &str, body: &str) {
    dialog(owner, TD_INFORMATION_ICON, head, body, &[], "");
}

fn error(owner: Option<HWND>, head: &str, body: &str) {
    dialog(owner, TD_ERROR_ICON, head, body, &[], "");
}

// ---------------------------------------------------------------- 下載與安裝
/// 下載期間顯示進度，可以取消
fn download_with_progress(owner: Option<HWND>, release: &Release) -> Result<Installer, Error> {
    let dir = std::env::temp_dir().join("ChuanyeUpdate");
    let _ = fs::create_dir(&dir);
    let head = format!("正在下載{NAME} {}", release.version);
    let body = format!("大小約 {} MB。下載後會先驗證檔案，再開始安裝。", (release.size + (1 << 19)) >> 20);
    let result = dialogs::progress(owner, &title(), &head, &body, release.size, |progress| update::download(base(), release, &dir, progress));
    match result {
        // 按取消時下載可能剛好完成，仍然以使用者的決定為準
        (Ok(installer), true) => {
            discard(installer);
            Err(Error::Cancelled)
        }
        (other, _) => other,
    }
}

/// 只刪除這次自己下載的安裝檔；放開鎖之後才能刪除
fn discard(installer: Installer) {
    let path = installer.path.clone();
    drop(installer);
    let _ = fs::remove_file(path);
}

fn download_and_install(owner: Option<HWND>, release: &Release) {
    let installer = match download_with_progress(owner, release) {
        Ok(i) => i,
        Err(Error::Cancelled) => return,
        Err(Error::Mismatch) => return error(owner, "下載的檔案沒有通過驗證", "內容和發布資訊不符，已經丟棄，沒有安裝任何東西。請稍後再試。"),
        Err(Error::Disk) => return error(owner, "無法寫入暫存檔", "請確認磁碟空間是否足夠。"),
        Err(Error::Network) => return error(owner, "下載沒有完成", "連線中斷，或找不到安裝檔。請稍後再試。"),
    };
    let installed = run_installer(owner, &installer.path);
    discard(installer);                                      // 鎖要握到安裝結束
    if installed {
        let head = format!("已更新到 {}", release.version);
        put_state(w!("result"), &head);
        info(owner, &head, "已經開著的程式要重新開啟，才會使用新版。");
    } else {
        error(owner, "沒有安裝新版", "安裝被取消或沒有完成，目前的版本不受影響。");
    }
}

/// 用一般權限啟動：安裝檔會自己要求管理員權限，並且能記得原本的使用者。等到安裝結束，回傳是否成功。
fn run_installer(owner: Option<HWND>, path: &Path) -> bool {
    let file = HSTRING::from(path);
    let mut exec = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        hwnd: owner.unwrap_or_default(),
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: w!("/SILENT /NORESTART /SP-"),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let mut code = 1;
    // SAFETY: exec 指向的字串在呼叫期間有效；hProcess 由這裡負責關閉
    unsafe {
        if ShellExecuteExW(&mut exec).is_ok() && !exec.hProcess.is_invalid() {
            WaitForSingleObject(exec.hProcess, INFINITE);
            let _ = GetExitCodeProcess(exec.hProcess, &mut code);
            let _ = CloseHandle(exec.hProcess);
        }
    }
    code == 0
}

fn offer(owner: Option<HWND>, release: &Release) {
    const INSTALL: i32 = 100;
    const LATER: i32 = 101;
    const SKIP: i32 = 102;
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: INSTALL, pszButtonText: w!("安裝\n下載並安裝，過程中 Windows 會要求管理員權限") },
        TASKDIALOG_BUTTON { nButtonID: LATER, pszButtonText: w!("稍後再說\n明天會再提醒") },
        TASKDIALOG_BUTTON { nButtonID: SKIP, pszButtonText: w!("略過這一版\n等下一個版本再通知") },
    ];
    match dialog(owner, APP_ICON, &format!("{NAME} {} 可以安裝了", release.version), &format!("目前的版本是 {VERSION}。"), &buttons, &format!("{}/latest", base())) {
        INSTALL => download_and_install(owner, release),
        SKIP => put_state(w!("skip"), &release.version),
        _ => {}
    }
}

/// 使用者按「檢查更新」：一定會有回應
pub fn interactive(owner: Option<HWND>) {
    // SAFETY: 游標是系統共用資源，不必釋放
    let old = unsafe { SetCursor(LoadCursorW(None, IDC_WAIT).ok()) };
    let status = check_and_record();
    // SAFETY: 還原上面取得的游標
    unsafe { SetCursor(Some(old)) };
    match status {
        Status::New(r) => offer(owner, &r),
        Status::Latest => info(owner, "已經是最新版本", &format!("目前的版本是 {VERSION}。")),
        Status::NotPublished => info(
            owner,
            "找不到發布的版本",
            &format!("可能還沒有發布，或這台電腦沒有權限讀取。\n專案是私有的時候，要先安裝 GitHub CLI，並執行 gh auth login 登入。\n目前的版本是 {VERSION}。"),
        ),
        Status::Offline => error(owner, "無法連線到 GitHub", "請確認網路後再試一次。"),
        Status::Invalid => error(owner, "更新資訊有誤", "GitHub 上的發布資訊格式不正確，沒有下載任何東西。"),
    }
}

// ---------------------------------------------------------------- 背景檢查：通知區圖示
const TRAY: u32 = WM_APP + 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;                  // windows 套件沒有這個常數
const HALF_DAY_MS: u32 = 12 * 3600 * 1000;
static FOUND: OnceLock<Release> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

fn tray_icon(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

/// 超過長度就截斷，並保留結尾的 0
fn copy_text<const N: usize>(dst: &mut [u16; N], text: &str) {
    for (d, c) in dst[..N - 1].iter_mut().zip(text.encode_utf16()) {
        *d = c;
    }
}

extern "system" fn tray_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: hwnd 是這個執行緒的視窗；其餘參數原樣轉交系統
    unsafe {
        match msg {
            TRAY if !BUSY.load(Relaxed) && matches!(l.0 as u32 & 0xFFFF, NIN_BALLOONUSERCLICK | NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU) => {
                BUSY.store(true, Relaxed);
                let _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon(hwnd));
                let _ = SetForegroundWindow(hwnd);
                if let Some(release) = FOUND.get() {
                    offer(None, release);
                }
                let _ = DestroyWindow(hwnd);
            }
            WM_TIMER if !BUSY.load(Relaxed) => {
                let _ = DestroyWindow(hwnd);
            }
            WM_DESTROY => {
                let _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon(hwnd));
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
    }
    LRESULT(0)
}

/// 每日排程：只有發現新版才出現通知，其餘情況安靜結束
pub fn background() -> ExitCode {
    // 同一時間只允許一個；控制代碼留到程式結束
    // SAFETY: GetLastError 緊接在 CreateMutexW 之後
    let first = unsafe { CreateMutexW(None, true, w!("Local\\ChuanyeUpdate")).is_ok() && GetLastError() != ERROR_ALREADY_EXISTS };
    if !first || !load_config().update_check {
        return ExitCode::SUCCESS;
    }
    let Status::New(release) = check_and_record() else { return ExitCode::SUCCESS };
    if get_state(w!("skip")) == release.version {
        return ExitCode::SUCCESS;
    }
    let release = FOUND.get_or_init(|| release);
    let class = w!("ChuanyeUpdateTray");
    // SAFETY: 視窗與訊息迴圈都在這個執行緒
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default().into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: instance, lpszClassName: class, ..Default::default() });
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None) else { return ExitCode::FAILURE };
        let icon = LoadIconW(Some(instance), APP_ICON).unwrap_or_default();
        let mut n = NOTIFYICONDATAW {
            uCallbackMessage: TRAY,
            hIcon: icon,
            hBalloonIcon: icon,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO | NIF_SHOWTIP,
            dwInfoFlags: NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME,
            ..tray_icon(hwnd)
        };
        copy_text(&mut n.szTip, &format!("{NAME} {} 可以安裝", release.version));
        copy_text(&mut n.szInfoTitle, &format!("{NAME}有新版本 {}", release.version));
        copy_text(&mut n.szInfo, "按這裡查看並安裝。沒有按安裝之前，不會下載或更動任何東西。");
        if !Shell_NotifyIconW(NIM_ADD, &n).as_bool() {
            let _ = DestroyWindow(hwnd);
            return ExitCode::FAILURE;
        }
        n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &n);
        SetTimer(Some(hwnd), 1, HALF_DAY_MS, None);          // 沒理會就在半天後收起，隔天再提醒
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    ExitCode::SUCCESS
}
