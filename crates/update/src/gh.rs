//! 私有專案的下載：請 GitHub CLI（gh）用這台電腦已登入的帳號下載。
//! 登入權杖由 gh 保管，這裡不讀取，也不儲存。
use std::{
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::mpsc::{RecvTimeoutError, sync_channel},
    thread,
    time::Duration,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

/// 這麼久沒有收到內容就當作斷線
const STALLED: Duration = Duration::from_secs(30);

/// 下載發布檔案；tag 為 None 時是最新版。回傳值和 http::get 相同：
/// 沒有 gh、沒有登入或沒有權限時是 404，下載到一半失敗是 None
pub fn get(base: &str, tag: Option<&str>, name: &str, mut sink: impl FnMut(&[u8]) -> bool) -> Option<u32> {
    const NOT_FOUND: Option<u32> = Some(404);
    // https://github.com/<帳號>/<專案>/releases → github.com/<帳號>/<專案>
    let Some((_, repo)) = base.strip_suffix("/releases").and_then(|b| b.split_once("://")) else { return NOT_FOUND };
    let child = Command::new("gh")
        .args(["release", "download"])
        .args(tag)
        .args(["--repo", repo, "--pattern", name, "--output", "-"])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn();
    let Ok(mut child) = child else { return NOT_FOUND };
    let mut out = child.stdout.take()?;
    // 另一個執行緒負責讀取，gh 停住時這裡才不會一直等
    let (send, chunks) = sync_channel(4);
    thread::spawn(move || {
        let mut buf = vec![0; 64 << 10];
        while let Ok(n @ 1..) = out.read(&mut buf) {
            if send.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut received = false;
    let stopped = loop {
        match chunks.recv_timeout(STALLED) {
            Ok(chunk) => {
                received = true;
                if !sink(&chunk) {
                    break Some(200);
                }
            }
            Err(RecvTimeoutError::Timeout) => break None,
            Err(RecvTimeoutError::Disconnected) => {
                return match child.wait() {
                    Ok(status) if status.success() => Some(200),
                    _ if received => None,
                    _ => NOT_FOUND,
                };
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    stopped
}
