//! 語音模型的下載：安裝時由安裝檔呼叫，或在設定啟用語音聽寫時補下載。設定畫面先說明，使用者按下「下載」之後才會連網
use crate::dialogs::{self, APP_ICON};
use common::ids::NAME;
use std::path::{Path, PathBuf};
use update::Error;
use voice::assets::{self, Asset};
use windows::{
    Win32::{
        Foundation::HWND,
        Storage::FileSystem::GetDiskFreeSpaceExW,
        UI::Controls::{TASKDIALOG_BUTTON, TD_ERROR_ICON},
    },
    core::{HSTRING, w},
};

const DOWNLOAD: i32 = 100;
const LATER: i32 = 101;

/// 還沒下載的檔案
fn missing_in(dir: &Path) -> Vec<Asset<'static>> {
    assets::needed().into_iter().filter(|a| !a.installed(dir)).collect()
}

fn size(files: &[Asset]) -> u64 {
    files.iter().map(|a| a.size).sum()
}

fn readable(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb < 1000.0 { format!("{mb:.0} MB") } else { format!("{:.2} GB", mb / 1000.0) }
}

/// 還有檔案要下載。找不到使用者資料夾時無法下載，也算沒有
pub fn missing() -> bool {
    assets::dir().is_some_and(|dir| !missing_in(&dir).is_empty())
}

/// 安裝檔呼叫：使用者已經在安裝畫面同意下載，所以不再詢問
pub fn install() {
    if missing() {
        download(None, false);
    }
}

/// 下載還沒有的檔案，回傳是否全部下載完成。`ask` 時先說明大小與來源，按「下載」才開始
pub fn download(owner: Option<HWND>, ask: bool) -> bool {
    let Some(dir) = assets::dir() else { return false };
    let files = missing_in(&dir);
    if files.is_empty() {
        return true;
    }
    let title = format!("{NAME} 語音聽寫");
    let tell = |icon, head: &str, body: &str| dialogs::show(owner, &title, icon, head, body, &[], ("", ""));
    // 解壓縮後會變大，壓縮檔也要先放著
    let space = files.iter().map(|a| if a.is_model() { a.size * 2 } else { a.size * 3 / 2 }).sum();
    if free_space(&dir).is_some_and(|free| free < space) {
        tell(TD_ERROR_ICON, "磁碟空間不足", &format!("需要大約 {}。", readable(space)));
        return false;
    }
    let sources: Vec<_> = files.iter().map(|a| format!("• {}　{}", readable(a.size), describe(a))).collect();
    let body = format!("會下載以下的檔案，存放在 {}：\n\n{}\n\n下載後，錄音和辨識都在這台電腦上進行，不會上傳。", dir.display(), sources.join("\n"));
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: DOWNLOAD, pszButtonText: w!("下載\n可以隨時取消") },
        TASKDIALOG_BUTTON { nButtonID: LATER, pszButtonText: w!("現在不要") },
    ];
    let page = assets::MODEL.release().map(|(base, tag, _)| format!("{base}/tag/{tag}")).unwrap_or_default();
    let (what, link) = if files.iter().any(Asset::is_model) {
        ("語音模型", ("查看語音模型的說明與授權", page.as_str()))
    } else {
        ("語音聽寫執行檔", ("", ""))
    };
    let head = format!("下載{what}（{}）", readable(size(&files)));
    if ask && dialogs::show(owner, &title, APP_ICON, &head, &body, &buttons, link) != DOWNLOAD {
        return false;
    }
    let (result, _) = dialogs::progress(owner, &title, &format!("正在下載{what}"), "下載後會核對並解壓縮，請等到這個視窗自動關閉。", size(&files), |p| assets::download(&dir, &files, p));
    match result {
        Ok(()) => return true,
        Err(Error::Cancelled) => 0,
        Err(Error::Mismatch) => tell(TD_ERROR_ICON, "下載的檔案沒有通過驗證", "內容和預期的不同，已經丟棄。請稍後再試。"),
        Err(Error::Disk) => tell(TD_ERROR_ICON, "無法寫入檔案", "請確認磁碟空間足夠，而且沒有另一個視窗正在下載。"),
        Err(Error::Network) => tell(TD_ERROR_ICON, "下載沒有完成", "請檢查網路連線。若川頁儲存庫未公開，請先用 GitHub CLI 登入有讀取權限的帳號。"),
    };
    false
}

/// 檔案的用途與來源網站
fn describe(asset: &Asset) -> String {
    let site = asset.url.split('/').nth(2).unwrap_or_default();
    let what = if asset.is_model() { "語音模型 Chuanye-voice" } else { "推論引擎 transcribe.cpp" };
    format!("{what}（{site}）")
}

/// `dir` 所在磁碟的可用空間；資料夾可能還不存在，所以從上層找
fn free_space(dir: &Path) -> Option<u64> {
    let existing: PathBuf = dir.ancestors().find(|d| d.exists())?.into();
    let mut free = 0;
    // SAFETY: free 是有效的輸出位置
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(existing.as_path()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}
