//! 更新核心：查詢版本、下載、驗證。沒有介面，也不讀任何環境變數；由 examples/test_update.rs 以本機伺服器測試。
//!
//! 發布端（.github/workflows/release.yml）在每個 GitHub Release 放兩個檔案：
//! - `update.txt`：三行 `version=1.2.3`、`size=<位元組>`、`sha256=<64 個十六進位字>`
//! - `Chuanye-Setup-1.2.3.exe`：安裝檔
//!
//! 網址由版本號組成，不採用清單內提供的網址。
//! 專案是私有的時候，GitHub 對沒有登入的下載回答 404，這時改由 gh 下載同一個檔案。
mod gh;
mod http;

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write as _},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use windows::Win32::{
    Security::Cryptography::{BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData},
    Storage::FileSystem::{FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ},
};

const MAX_INSTALLER: u64 = 300 << 20;
const MAX_MANIFEST: usize = 4096;

/// 可直接比較大小
pub type Version = [u32; 3];

/// 只接受「數字.數字.數字」
pub fn parse_version(s: &str) -> Option<Version> {
    let mut parts = s.split('.').map(|p| ((1..=5).contains(&p.len()) && is_digits(p)).then(|| p.parse().ok()).flatten());
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

fn is_digits(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

impl Release {
    pub fn installer_name(&self) -> String {
        format!("Chuanye-Setup-{}.exe", self.version)
    }
}

/// 欄位缺漏、重複或格式不符都視為無效
pub fn parse_manifest(text: &str) -> Option<Release> {
    let (mut version, mut size, mut sha256) = (None, None, None);
    for line in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()) {
        let (key, value) = line.split_once('=')?;
        let (slot, valid) = match key {
            "version" => (&mut version, parse_version(value).is_some()),
            "size" => (&mut size, (1..=12).contains(&value.len()) && is_digits(value)),
            "sha256" => (&mut sha256, value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))),
            _ => continue,                                   // 保留給未來的欄位
        };
        if !valid || slot.replace(value).is_some() {
            return None;
        }
    }
    let size = size?.parse().ok().filter(|n| (1..=MAX_INSTALLER).contains(n))?;
    Some(Release { version: version?.into(), sha256: sha256?.into(), size })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    New(Release),
    Latest,
    /// 尚未發布；或專案是私有的，而這台電腦的 gh 沒有權限讀取
    NotPublished,
    Offline,
    Invalid,
}

/// 下載發布檔案；tag 為 None 時是最新版。回傳值的意思和 http::get 相同
fn get(base: &str, tag: Option<&str>, name: &str, mut sink: impl FnMut(&[u8]) -> bool) -> Option<u32> {
    let place = tag.map_or("latest/download".into(), |t| format!("download/{t}"));
    match http::get(&format!("{base}/{place}/{name}"), &mut sink) {
        Some(404) => gh::get(base, tag, name, sink),
        code => code,
    }
}

/// base 例：`https://github.com/<帳號>/<專案>/releases`
pub fn check(base: &str, current: &str) -> Status {
    let (mut body, mut too_big) = (Vec::new(), false);
    let code = get(base, None, "update.txt", |chunk| {
        too_big = body.len() + chunk.len() > MAX_MANIFEST;
        if !too_big {
            body.extend_from_slice(chunk);
        }
        !too_big
    });
    match code {
        Some(200) if too_big => return Status::Invalid,
        Some(200) => {}
        Some(404) => return Status::NotPublished,
        _ => return Status::Offline,
    }
    let Some(release) = parse_manifest(&String::from_utf8_lossy(&body)) else { return Status::Invalid };
    match (parse_version(&release.version), parse_version(current)) {
        (Some(next), Some(now)) if next > now => Status::New(release),
        (Some(_), Some(_)) => Status::Latest,                // 只往上更新，不降版
        _ => Status::Invalid,
    }
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub cancel: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Cancelled,
    Network,
    Mismatch,
    Disk,
}

/// 驗證過的安裝檔。這個值存在期間檔案禁止寫入與刪除：驗證過的內容在執行前不可能被換掉。
#[derive(Debug)]
pub struct Installer {
    pub path: PathBuf,
    _lock: File,
}

pub fn download(base: &str, release: &Release, dir: &Path, progress: &Progress) -> Result<Installer, Error> {
    let path = dir.join(release.installer_name());
    let file = OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(&path).map_err(|_| Error::Disk)?;
    let result = fetch_release_file(base, &format!("v{}", release.version), &release.installer_name(), release.size, file, progress, 0)
        .and_then(|()| lock_and_verify(&path, release, &progress.cancel));
    match result {
        Ok(lock) => Ok(Installer { path, _lock: lock }),
        Err(e) => {
            let _ = fs::remove_file(&path);                  // 只清掉自己剛建立的不完整下載
            Err(e)
        }
    }
}

/// 下載指定版本的附件。呼叫端負責核對 SHA-256，before 是已完成的其他檔案大小。
pub fn fetch_release_file(base: &str, tag: &str, name: &str, size: u64, mut file: File, progress: &Progress, before: u64) -> Result<(), Error> {
    let (mut received, mut stopped) = (0, None);
    let code = get(base, Some(tag), name, |chunk| {
        received += chunk.len() as u64;
        stopped = if progress.cancel.load(Relaxed) {
            Some(Error::Cancelled)
        } else if received > size {
            Some(Error::Mismatch)
        } else {
            file.write_all(chunk).err().map(|_| Error::Disk)
        };
        if stopped.is_none() {
            progress.done.store(before + received, Relaxed);
        }
        stopped.is_none()
    });
    if progress.cancel.load(Relaxed) {
        return Err(Error::Cancelled);
    }
    match stopped {
        Some(e) => Err(e),
        None if code != Some(200) || received < size => Err(Error::Network),
        None => Ok(()),
    }
}

/// 先鎖住再驗證：FILE_SHARE_READ 讓系統能執行它，但沒有人能再改寫或置換
fn lock_and_verify(path: &Path, release: &Release, cancel: &AtomicBool) -> Result<File, Error> {
    let mut file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0).open(path).map_err(|_| Error::Disk)?;
    let hash = sha256(&mut file, cancel);
    if cancel.load(Relaxed) {
        return Err(Error::Cancelled);
    }
    match hash {
        Ok(h) if h == release.sha256 => Ok(file),
        _ => Err(Error::Mismatch),
    }
}

/// 十六進位的 SHA-256。取消時提前結束，回傳值沒有意義
pub fn sha256(file: &mut File, cancel: &AtomicBool) -> io::Result<String> {
    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            // SAFETY: 控制代碼由 BCryptCreateHash 建立，只在這裡釋放一次
            let _ = unsafe { BCryptDestroyHash(self.0) };
        }
    }
    let mut hash = Hash(BCRYPT_HASH_HANDLE::default());
    // SAFETY: 使用系統內建的 SHA-256 虛擬代碼；hash.0 是有效的輸出位置
    unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut hash.0, None, None, 0) }.ok()?;
    let mut buf = vec![0; 1 << 20];
    while !cancel.load(Relaxed) {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        // SAFETY: hash.0 在此有效
        unsafe { BCryptHashData(hash.0, &buf[..n], 0) }.ok()?;
    }
    let mut digest = [0; 32];
    // SAFETY: hash.0 在此有效，之後不再加入資料
    unsafe { BCryptFinishHash(hash.0, &mut digest, 0) }.ok()?;
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}
