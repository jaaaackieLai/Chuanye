//! 更新核心測試：test_update.exe <暫存資料夾> <http://127.0.0.1:埠>。伺服器由 tests/test_update.py 提供。
//! 它也把這個程式複製成 gh.exe，放在 PATH 最前面，代替真正的 GitHub CLI。
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    process::exit,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    thread,
    time::Duration,
};
use update::*;

static CHECKS: AtomicU32 = AtomicU32::new(0);
static FAILS: AtomicU32 = AtomicU32::new(0);

macro_rules! check {
    ($c:expr) => {
        CHECKS.fetch_add(1, Relaxed);
        if !$c {
            FAILS.fetch_add(1, Relaxed);
            println!("FAIL line {}: {}", line!(), stringify!($c));
        }
    };
}

fn versions() {
    for s in ["1.2.3", "0.0.0", "10.20.30"] {
        check!(parse_version(s).is_some());
    }
    for s in ["", "1", "1.2", "1.2.", ".1.2", "1.2.3.4", "1.2.3-beta", "v1.2.3", "1..3", "1.2.3 ", "999999.0.0", "../../x", "1.2.３"] {
        check!(parse_version(s).is_none());
    }
    check!(parse_version("1.10.0") > parse_version("1.9.9"));
    check!(parse_version("1.1.0") == parse_version("1.1.0"));
    check!(parse_version("1.0.2") < parse_version("1.1.0"));
    check!(parse_version("2.0.0") > parse_version("1.99.99"));
}

fn manifests() {
    let h = "a".repeat(64);
    let ok = format!("version=1.2.3\nsize=10\nsha256={h}\n");
    check!(parse_manifest(&ok) == Some(Release { version: "1.2.3".into(), size: 10, sha256: h.clone() }));
    check!(parse_manifest(&format!("version=1.2.3\r\nsize=10\r\nsha256={h}\r\nfuture=x\r\n")).is_some());
    for s in [
        String::new(),
        "<html>404</html>".into(),
        format!("size=10\nsha256={h}"),
        format!("version=1.2.3\nsha256={h}"),
        "version=1.2.3\nsize=10".into(),
        format!("{ok}version=9.9.9\n"),
        format!("version=1.2.3\nsize=0\nsha256={h}"),
        format!("version=1.2.3\nsize=-5\nsha256={h}"),
        format!("version=1.2.3\nsize=99999999999\nsha256={h}"),
        format!("version=1.2.3\nsize=10\nsha256={}", "a".repeat(63)),
        format!("version=1.2.3\nsize=10\nsha256={}", "g".repeat(64)),
        format!("version=..\\evil\nsize=10\nsha256={h}"),
    ] {
        check!(parse_manifest(&s).is_none());
    }
}

fn queries(host: &str) {
    let at = |case: &str, current: &str| check(&format!("{host}/{case}"), current);
    check!(matches!(at("good", "1.0.2"), Status::New(r) if r.version == "9.8.7"));
    check!(at("good", "9.8.7") == Status::Latest);
    check!(at("good", "10.0.0") == Status::Latest);
    check!(at("none", "1.0.2") == Status::NotPublished);
    check!(at("busy", "1.0.2") == Status::Offline);
    check!(at("html", "1.0.2") == Status::Invalid);
    check!(at("huge", "1.0.2") == Status::Invalid);
    check!(check("http://127.0.0.1:1/x", "1.0.2") == Status::Offline);
    check!(check("not a url", "1.0.2") == Status::Offline);
}

/// 收到第一段內容就取消
fn cancelled(base: &str, release: &Release, dir: &Path) -> bool {
    let p = Progress::default();
    let got = thread::scope(|s| {
        s.spawn(|| {
            while p.done.load(Relaxed) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
            p.cancel.store(true, Relaxed);
        });
        download(base, release, dir, &p)
    });
    got.err() == Some(Error::Cancelled)
}

/// 正常（含轉址）、內容被改、變短、變長、檔案不存在、取消、資料夾不存在
fn downloads(host: &str, dir: &Path) {
    let release = |case: &str| match check(&format!("{host}/{case}"), "1.0.2") {
        Status::New(r) => Some(r),
        _ => None,
    };
    let path = dir.join("Chuanye-Setup-9.8.7.exe");
    let good = release("good");
    check!(good.is_some());
    let good = good.unwrap_or_default();
    {
        let p = Progress::default();
        let got = download(&format!("{host}/good"), &good, dir, &p);
        check!(got.is_ok());
        check!(got.as_ref().is_ok_and(|i| i.path == path) && p.done.load(Relaxed) == good.size);
        check!(OpenOptions::new().write(true).share_mode(7).open(&path).is_err());                    // 驗證後不能被改寫
        check!(fs::rename(&path, path.with_extension("x")).is_err());
        check!(OpenOptions::new().read(true).share_mode(1).open(&path).is_ok());
    }
    for (case, want) in [("tampered", Error::Mismatch), ("short", Error::Network), ("long", Error::Mismatch), ("noexe", Error::Network)] {
        let r = release(case);
        check!(r.is_some());
        let got = download(&format!("{host}/{case}"), &r.unwrap_or_default(), dir, &Progress::default()).err();
        check!(got == Some(want));
        check!(!path.exists());
    }
    check!(cancelled(&format!("{host}/slow"), &release("slow").unwrap_or_default(), dir));
    check!(!path.exists());
    check!(download(&format!("{host}/good"), &good, &dir.join("no\\such"), &Progress::default()).err() == Some(Error::Disk));
}

/// 私有專案：伺服器對沒有登入的人回答 404，改由 gh 下載
fn private_repo(host: &str, dir: &Path) {
    let at = |case: &str| format!("{host}/{case}/releases");
    check!(check(&at("denied"), "1.0.2") == Status::NotPublished);
    check!(check(&at("private"), "9.8.7") == Status::Latest);
    let Status::New(release) = check(&at("private"), "1.0.2") else {
        check!(false);
        return;
    };
    let path = dir.join("Chuanye-Setup-9.8.7.exe");
    {
        let p = Progress::default();
        let got = download(&at("private"), &release, dir, &p);
        check!(got.as_ref().is_ok_and(|i| i.path == path) && p.done.load(Relaxed) == release.size);
    }
    check!(download(&at("denied"), &release, dir, &Progress::default()).err() == Some(Error::Network));
    check!(download(&at("cut"), &release, dir, &Progress::default()).err() == Some(Error::Network));
    check!(cancelled(&at("slow"), &release, dir));
    check!(!path.exists());
}

/// 假的 gh：檔案放在自己旁邊，只接受更新程式應該送出的參數
fn fake_gh(exe: &Path, args: &[String]) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (repo, name) = match args[..] {
        ["release", "download", "--repo", repo, "--pattern", "update.txt", "--output", "-"] => (repo, "update.txt"),
        ["release", "download", "v9.8.7", "--repo", repo, "--pattern", name @ "Chuanye-Setup-9.8.7.exe", "--output", "-"] => (repo, name),
        _ => return 2,
    };
    // gh 的 --repo 格式是 <主機>/<帳號>/<專案>，不含通訊協定
    let Some((host, case)) = repo.split_once('/') else { return 2 };
    if !host.starts_with("127.0.0.1:") || case == "denied" {
        return 1;
    }
    let Ok(data) = fs::read(exe.with_file_name(name)) else { return 1 };
    let mut out = std::io::stdout();
    if case != "slow" {
        let n = if case == "cut" { data.len() / 2 } else { data.len() };
        return (out.write_all(&data[..n]).is_err() || case == "cut") as i32;
    }
    for part in data.chunks(2000) {
        if out.write_all(part).and_then(|()| out.flush()).is_err() {
            return 1;
        }
        thread::sleep(Duration::from_millis(20));
    }
    0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(exe) = std::env::current_exe().ok().filter(|p| p.file_stem().is_some_and(|s| s == "gh")) {
        exit(fake_gh(&exe, &args[1..]));
    }
    let [_, dir, host] = &args[..] else { exit(2) };
    versions();
    manifests();
    queries(host);
    downloads(host, Path::new(dir));
    private_repo(host, Path::new(dir));
    let fails = FAILS.load(Relaxed);
    println!("{} checks, {fails} failures", CHECKS.load(Relaxed));
    exit((fails != 0) as i32);
}
