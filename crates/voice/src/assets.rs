//! 語音模型與執行檔：檔案清單、下載、核對、解壓縮。
//!
//! 下載與解壓縮使用 Windows 內建的 curl.exe 和 tar.exe。做到一半的內容都在 `voice/download`，
//! 核對並解壓縮完才改名到 `voice` 底下，所以 [`ready`] 只要看名稱就知道檔案是完整的。
use common::retry;
use common::{system_dir, user_dir};
use std::{
    env, fs,
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread::sleep,
    time::Duration,
};
use update::{Error, Progress, sha256};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

/// 一個要下載的檔案
#[derive(Clone, Copy)]
pub struct Asset<'a> {
    pub url: &'a str,
    pub size: u64,
    pub sha256: &'a str,
    /// 完成後在 `voice` 裡的檔名或資料夾名稱
    pub path: &'a str,
    /// 壓縮檔裡需要的檔案（tar 的萬用字元）；空的表示這不是壓縮檔
    pub members: &'a [&'a str],
}

/// 發布附件裡的檔名只供解壓縮使用。聽寫只載入 path 指定的檔案。
pub const MODEL: Asset = Asset {
    url: "https://github.com/jaaaackieLai/MShitIME/releases/download/v1.0.0/Chuanye-Nano-Q8_0.zip",
    size: 527_810_444,
    sha256: "ee2fdef53c0221b038d6156cacc25fd7ce434863a4d0e5c9f71df2d0d3affe7d",
    path: "Chuanye-voice.gguf",
    members: &["Nano-Q8_0.gguf"],
};
/// transcribe.cpp 的 CPU＋Vulkan 套件。每台電腦都用這份：Vulkan 不能用時，同一個套件改用 CPU
const ENGINE: Asset = Asset {
    url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz",
    size: 18_044_508,
    sha256: "d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f",
    path: "transcribe-0.6.0-vulkan",
    members: &["*"],
};

/// 語音模型的資料夾。測試時用環境變數 CHUANYE_VOICE_DIR 指定；沒有使用者資料夾時為 None
pub fn dir() -> Option<PathBuf> {
    env::var_os("CHUANYE_VOICE_DIR").map(PathBuf::from).or_else(|| user_dir().map(|d| d.join("voice")))
}

/// transcribe.dll 所在的資料夾
pub fn engine(dir: &Path) -> PathBuf {
    dir.join(ENGINE.path)
}

pub fn needed() -> Vec<Asset<'static>> {
    vec![ENGINE, MODEL]
}

/// 1.1 和更早的版本會替有 NVIDIA 顯示卡的電腦下載 CUDA 套件，現在不用了
const UNUSED: [&str; 3] = ["transcribe-0.6.0-cuda", "cudart-12.9.79", "cublas-12.9.1.4"];

/// 刪除不再使用的套件。DLL 還被舊版程式載入時刪不完，下次下載再試
fn remove_unused(dir: &Path) {
    for name in UNUSED {
        let _ = fs::remove_dir_all(dir.join(name));
    }
}

impl<'a> Asset<'a> {
    pub fn installed(&self, dir: &Path) -> bool {
        let path = dir.join(self.path);
        if self.members.is_empty() || self.is_model() { path.is_file() } else { path.is_dir() }
    }

    /// 這是語音模型，不是推論引擎
    pub fn is_model(&self) -> bool {
        self.path == MODEL.path
    }

    /// GitHub 發布附件的 (儲存庫的 releases 網址, 標籤, 檔名)
    pub fn release(&self) -> Option<(&'a str, &'a str, &'a str)> {
        let (base, tail) = self.url.split_once("/download/")?;
        let (tag, file) = tail.split_once('/')?;
        Some((base, tag, file))
    }
}

/// 所有檔案都已核對並放好
pub fn ready(dir: &Path, wanted: &[Asset]) -> bool {
    wanted.iter().all(|a| a.installed(dir))
}

/// 下載還沒有的檔案。公開來源支援續傳，私人附件透過 GitHub CLI 重新下載。
pub fn download(dir: &Path, wanted: &[Asset], progress: &Progress) -> Result<(), Error> {
    let disk = |_: io::Error| Error::Disk;
    let work = dir.join("download");
    fs::create_dir_all(&work).map_err(disk)?;
    // 兩個程式同時下載會寫壞同一個檔案；第二個開不了這個檔案
    let lock = OpenOptions::new().write(true).create(true).share_mode(0).open(work.join("lock")).map_err(disk)?;
    let result = wanted.iter().try_fold(0, |before, asset| {
        if !asset.installed(dir) {
            let file = fetch(&work, asset, before, progress)?;
            install(dir, &work, asset, &file, &progress.cancel)?;
        }
        progress.done.store(before + asset.size, Relaxed);
        Ok(before + asset.size)
    });
    drop(lock);
    let _ = fs::remove_file(work.join("lock"));
    let _ = fs::remove_dir(work);                            // 還有做到一半的檔案時會失敗，留給下次
    if result.is_ok() {
        remove_unused(dir);
    }
    result.map(|_| ())
}

fn len(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

/// 下載到 `work` 並核對雜湊，回傳檔名
fn fetch(work: &Path, asset: &Asset, before: u64, progress: &Progress) -> Result<String, Error> {
    let name = asset.url.rsplit('/').next().unwrap_or_default().to_owned();
    let path = work.join(&name);
    let mut failures = 0;
    while len(&path) < asset.size {
        let start = len(&path);
        let status = curl(work, asset.url, &name, &progress.cancel, || {
            progress.done.store(before + len(&path).min(asset.size), Relaxed);
        })?;
        match status.code() {
            Some(22) if asset.is_model() => {
                // GitHub 對未登入的私人附件回傳 404。沿用更新程式的 GitHub CLI 登入流程。
                let (base, tag, file_name) = asset.release().ok_or(Error::Network)?;
                let file = fs::File::create(&path).map_err(|_| Error::Disk)?;
                update::fetch_release_file(base, tag, file_name, asset.size, file, progress, before)?;
                break;
            }
            Some(23) => return Err(Error::Disk),             // 寫入失敗，通常是空間不足
            Some(33) => _ = fs::remove_file(&path),          // 伺服器不支援續傳：從頭開始
            _ => {}
        }
        if len(&path) <= start {
            failures += 1;
            if failures == 3 {
                if start == 0 {
                    let _ = fs::remove_file(&path);
                }
                return Err(Error::Network);
            }
            pause(&progress.cancel, 1000 * failures)?;
        } else {
            failures = 0;
        }
    }
    let hash = fs::File::open(&path).and_then(|mut f| sha256(&mut f, &progress.cancel));
    if progress.cancel.load(Relaxed) {
        return Err(Error::Cancelled);
    }
    if len(&path) != asset.size || hash.map_err(|_| Error::Disk)? != asset.sha256 {
        let _ = fs::remove_file(&path);                      // 內容不對，續傳也不會變對
        return Err(Error::Mismatch);
    }
    Ok(name)
}

fn pause(cancel: &AtomicBool, ms: u64) -> Result<(), Error> {
    for _ in 0..ms / 50 {
        if cancel.load(Relaxed) {
            return Err(Error::Cancelled);
        }
        sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn curl(work: &Path, url: &str, name: &str, cancel: &AtomicBool, tick: impl FnMut()) -> Result<ExitStatus, Error> {
    // -q 要放第一個：不讀使用者的 .curlrc。HTTPS 的網址不能轉址到 HTTP
    let secure: &[&str] = if url.starts_with("https:") { &["--proto", "=https", "--proto-redir", "=https"] } else { &[] };
    let args = ["-q", "--fail", "--location", "--silent", "--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "30", "--continue-at", "-", "--output", name];
    run(work, "curl.exe", args.iter().chain(secure).chain(&[url]), cancel, tick)
}

/// 執行 System32 的程式直到結束；取消時關閉它。
/// 工作資料夾是 `work`，參數只用相對的檔名，因為這些程式不一定能處理使用者名稱裡的字
fn run<'a>(work: &Path, exe: &str, args: impl Iterator<Item = &'a &'a str>, cancel: &AtomicBool, mut tick: impl FnMut()) -> Result<ExitStatus, Error> {
    let mut command = Command::new(system_dir().join(exe));
    command.args(args).current_dir(work).creation_flags(CREATE_NO_WINDOW.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| Error::Disk)?;
    loop {
        let status = child.try_wait().map_err(|_| Error::Disk)?;
        tick();
        if let Some(status) = status {
            return Ok(status);
        }
        if cancel.load(Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Cancelled);
        }
        sleep(Duration::from_millis(50));
    }
}

/// 把核對過的檔案放到定位；壓縮檔先解到暫存資料夾
fn install(dir: &Path, work: &Path, asset: &Asset, file: &str, cancel: &AtomicBool) -> Result<(), Error> {
    if asset.members.is_empty() {
        return rename(&work.join(file), &dir.join(asset.path));
    }
    let temp = format!("{}.tmp", asset.path);
    let _ = fs::remove_dir_all(work.join(&temp));            // 上次中斷留下的內容
    fs::create_dir_all(work.join(&temp)).map_err(|_| Error::Disk)?;
    let mut args = vec!["-xf", file, "-C", &temp];
    let mut source = work.join(&temp);
    if asset.is_model() {
        source.push(asset.members[0]);
    } else {
        args.extend(["--strip-components", "1"]);
    }
    let status = run(work, "tar.exe", args.iter().chain(asset.members), cancel, || {});
    let result = status.and_then(|s| if s.success() { rename(&source, &dir.join(asset.path)) } else { Err(Error::Disk) });
    let _ = fs::remove_dir_all(work.join(&temp));
    if result.is_ok() {
        let _ = fs::remove_file(work.join(file));
    }
    result
}

/// 防毒程式可能正在掃描剛寫好的檔案，所以失敗時稍後再試
fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    if retry(20, 250, || fs::rename(from, to).is_ok()) { Ok(()) } else { Err(Error::Disk) }
}
