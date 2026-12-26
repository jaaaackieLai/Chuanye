//! 下載、核對與解壓縮的測試。檔案來自這個測試自己的假伺服器，不連網
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    thread,
    time::Duration,
};
use update::{Error, Progress};
use voice::assets::{self, Asset};

/// 每個測試自己的資料夾；測試結束就刪除
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("chuanye-voice-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    /// 安裝位置；名稱含有命令列程式不一定能處理的字
    fn voice(&self) -> PathBuf {
        self.0.join("聽寫 ♪")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 只支援 GET 與 Range 的伺服器。網址的第一段決定行為，requests 記錄每次要求的起點
struct Server {
    base: String,
    requests: Arc<Mutex<Vec<usize>>>,
}

impl Server {
    fn new(body: Vec<u8>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (body, log) = (body.clone(), log.clone());
                thread::spawn(move || answer(stream, body, &log));
            }
        });
        Server { base, requests }
    }

    fn requests(&self) -> Vec<usize> {
        self.requests.lock().unwrap().clone()
    }
}

fn answer(mut stream: TcpStream, mut body: Vec<u8>, log: &Mutex<Vec<usize>>) -> Option<()> {
    let mut lines = BufReader::new(stream.try_clone().ok()?).lines().map_while(Result::ok).take_while(|l| !l.is_empty());
    let case = lines.next()?.split('/').nth(1)?.to_owned();
    let from = lines.filter_map(|l| l.to_lowercase().strip_prefix("range: bytes=").and_then(|r| r.trim_end_matches('-').parse().ok())).last().unwrap_or(0);
    let count = {
        let mut log = log.lock().unwrap();
        log.push(from);
        log.len()
    };
    if case == "missing" {
        return stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok();
    }
    if case == "tampered" {
        *body.last_mut()? ^= 1;
    }
    if case == "long" {
        body.extend(b"more");
    }
    let rest = body.get(from..)?;
    let range = if from > 0 { format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}", body.len() - 1, body.len()) } else { "HTTP/1.1 200 OK".into() };
    write!(stream, "{range}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rest.len()).ok()?;
    if case == "drop" && count == 1 {
        return stream.write_all(&rest[..rest.len() / 3]).ok();   // 斷線
    }
    if case == "slow" {
        for chunk in rest.chunks(1000) {
            stream.write_all(chunk).ok()?;
            thread::sleep(Duration::from_millis(20));
        }
        return Some(());
    }
    stream.write_all(rest).ok()
}

fn sha256(path: &Path) -> String {
    update::sha256(&mut fs::File::open(path).unwrap(), &Default::default()).unwrap()
}

fn content() -> Vec<u8> {
    (0..200_000u32).map(|i| (i * 7 + i / 251) as u8).collect()
}

fn content_hash(folder: &Folder) -> String {
    let file = folder.0.join("content");
    fs::write(&file, content()).unwrap();
    sha256(&file)
}

fn left_in_download(voice: &Path) -> Vec<String> {
    fs::read_dir(voice.join("download")).map_or(Vec::new(), |d| d.flatten().map(|e| e.file_name().to_string_lossy().into()).collect())
}

#[test]
fn file_is_verified_and_put_in_place() {
    let folder = Folder::new("good");
    let (server, hash) = (Server::new(content()), content_hash(&folder));
    let (url, dir, progress) = (format!("{}/good/model.gguf", server.base), folder.voice(), Progress::default());
    let wanted = [Asset { url: &url, size: 200_000, sha256: &hash, path: "model-q4.gguf", members: &[] }];
    assert!(!assets::ready(&dir, &wanted));
    assert_eq!(assets::download(&dir, &wanted, &progress), Ok(()));
    assert!(assets::ready(&dir, &wanted));
    assert_eq!(fs::read(dir.join("model-q4.gguf")).unwrap(), content());
    assert_eq!(progress.done.load(Relaxed), 200_000);
    assert!(left_in_download(&dir).is_empty());
    assert_eq!(assets::download(&dir, &wanted, &progress), Ok(()));
    assert_eq!(server.requests().len(), 1);                  // 已經有的檔案不再下載
}

#[test]
fn wrong_content_is_never_used() {
    let folder = Folder::new("bad");
    let (server, hash) = (Server::new(content()), content_hash(&folder));
    for (case, want) in [("tampered", Error::Mismatch), ("long", Error::Mismatch), ("missing", Error::Network)] {
        let (url, dir) = (format!("{}/{case}/model.gguf", server.base), folder.voice());
        let wanted = [Asset { url: &url, size: 200_000, sha256: &hash, path: "model.gguf", members: &[] }];
        assert_eq!(assets::download(&dir, &wanted, &Progress::default()), Err(want), "{case}");
        assert!(!assets::ready(&dir, &wanted));
        assert!(left_in_download(&dir).is_empty(), "{case}：錯的內容不能留給下次續傳");
    }
}

#[test]
fn broken_connection_resumes_where_it_stopped() {
    let folder = Folder::new("drop");
    let (server, hash) = (Server::new(content()), content_hash(&folder));
    let (url, dir) = (format!("{}/drop/model.gguf", server.base), folder.voice());
    let wanted = [Asset { url: &url, size: 200_000, sha256: &hash, path: "model.gguf", members: &[] }];
    assert_eq!(assets::download(&dir, &wanted, &Progress::default()), Ok(()));
    let requests = server.requests();
    assert!(requests.len() > 1 && requests[1..].iter().all(|&from| from > 0), "{requests:?}");
}

#[test]
fn cancelled_download_continues_next_time() {
    let folder = Folder::new("cancel");
    let (server, hash) = (Server::new(content()), content_hash(&folder));
    let (slow, good, dir) = (format!("{}/slow/model.gguf", server.base), format!("{}/good/model.gguf", server.base), folder.voice());
    let asset = |url| [Asset { url, size: 200_000, sha256: &hash, path: "model.gguf", members: &[] }];
    let progress = Progress::default();
    thread::scope(|s| {
        s.spawn(|| {
            while progress.done.load(Relaxed) == 0 {
                thread::sleep(Duration::from_millis(5));
            }
            progress.cancel.store(true, Relaxed);
        });
        assert_eq!(assets::download(&dir, &asset(&slow), &progress), Err(Error::Cancelled));
    });
    assert!(!assets::ready(&dir, &asset(&good)));
    assert_eq!(assets::download(&dir, &asset(&good), &Progress::default()), Ok(()));
    assert!(*server.requests().last().unwrap() > 0, "沒有續傳");
}

/// 用系統的 tar.exe 做一個壓縮檔：最外層資料夾裡有 LICENSE、bin/a.dll、bin/b.lib
fn archive(folder: &Folder, name: &str) -> Vec<u8> {
    let top = folder.0.join("package-1.0/bin");
    fs::create_dir_all(&top).unwrap();
    fs::write(top.join("a.dll"), "a").unwrap();
    fs::write(top.join("b.lib"), "b").unwrap();
    fs::write(folder.0.join("package-1.0/LICENSE"), "license").unwrap();
    let tar = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
    assert!(Command::new(tar).current_dir(&folder.0).args(["-a", "-cf", name, "package-1.0"]).status().unwrap().success());
    fs::read(folder.0.join(name)).unwrap()
}

#[test]
fn archives_are_unpacked_without_the_outer_folder() {
    for name in ["pack.zip", "pack.tar.gz"] {
        let folder = Folder::new(&name.replace('.', "-"));
        let body = archive(&folder, name);
        let (size, hash) = (body.len() as u64, sha256(&folder.0.join(name)));
        let (server, dir) = (Server::new(body), folder.voice());
        let url = format!("{}/good/{name}", server.base);
        // 上次解壓縮到一半的內容不能混進來
        fs::create_dir_all(dir.join("download/pack-1.tmp")).unwrap();
        fs::write(dir.join("download/pack-1.tmp/old.dll"), "old").unwrap();
        let wanted = [Asset { url: &url, size, sha256: &hash, path: "pack-1", members: &["*/LICENSE", "*/bin/*.dll"] }];
        assert!(!assets::ready(&dir, &wanted));
        assert_eq!(assets::download(&dir, &wanted, &Progress::default()), Ok(()));
        assert_eq!(fs::read_to_string(dir.join("pack-1/bin/a.dll")).unwrap(), "a");
        assert_eq!(fs::read_to_string(dir.join("pack-1/LICENSE")).unwrap(), "license");
        assert!(!dir.join("pack-1/bin/b.lib").exists() && !dir.join("pack-1/old.dll").exists());
        assert!(left_in_download(&dir).is_empty());          // 壓縮檔用完就刪除
    }
}

/// 雜湊正確但解不開：不能留下看起來完整的資料夾
#[test]
fn broken_archive_leaves_nothing_behind() {
    let folder = Folder::new("broken");
    let (server, hash, dir) = (Server::new(content()), content_hash(&folder), folder.voice());
    let url = format!("{}/good/pack.zip", server.base);
    let wanted = [Asset { url: &url, size: 200_000, sha256: &hash, path: "pack", members: &["*.dll"] }];
    assert!(assets::download(&dir, &wanted, &Progress::default()).is_err());
    assert!(!assets::ready(&dir, &wanted));
}

/// 每台電腦都下載同一份 CPU＋Vulkan 執行檔和川頁語音模型，不依顯示卡而定
#[test]
fn every_computer_needs_the_same_files() {
    let files = assets::needed();
    assert_eq!(files.iter().map(|a| a.path).collect::<Vec<_>>(), ["transcribe-0.6.0-vulkan", "Chuanye-voice.gguf"]);
    assert_eq!(files.iter().map(|a| a.size).sum::<u64>(), 527_810_444 + 18_044_508);
    for a in &files {
        assert!(a.url.starts_with("https://") && a.sha256.len() == 64, "{}", a.url);
    }
}

#[test]
fn only_chuanye_voice_satisfies_the_model_requirement() {
    let folder = Folder::new("nano");
    let dir = folder.voice();
    fs::create_dir_all(&dir).unwrap();
    for name in ["Chuanye-voice.gguf.chatgptdownload", "Nano-Q8_0.gguf", "cohere-transcribe-2.0-Q4_K_M.gguf"] {
        fs::write(dir.join(name), "old").unwrap();
    }
    let files = assets::needed();
    for file in files.iter().filter(|a| !a.is_model()) {
        fs::create_dir_all(dir.join(file.path)).unwrap();
    }
    assert!(!assets::ready(&dir, &files));
    fs::write(dir.join("Chuanye-voice.gguf"), "new").unwrap();
    assert!(assets::ready(&dir, &files));
}

/// 1.1 和更早的版本會替有 NVIDIA 顯示卡的電腦下載 CUDA 套件，約 813 MB。下載完新的檔案後刪掉，其他檔案不動
#[test]
fn download_removes_the_old_cuda_package() {
    let folder = Folder::new("cuda");
    let (server, hash, dir) = (Server::new(content()), content_hash(&folder), folder.voice());
    let old = ["transcribe-0.6.0-cuda", "cudart-12.9.79/bin", "cublas-12.9.1.4/bin"];
    for d in old {
        fs::create_dir_all(dir.join(d)).unwrap();
        fs::write(dir.join(d).join("a.dll"), "old").unwrap();
    }
    fs::write(dir.join("Chuanye-voice.gguf"), "model").unwrap();
    let url = format!("{}/good/pack.bin", server.base);
    let wanted = [Asset { url: &url, size: 200_000, sha256: &hash, path: "pack.bin", members: &[] }];
    assert_eq!(assets::download(&dir, &wanted, &Progress::default()), Ok(()));
    for d in ["transcribe-0.6.0-cuda", "cudart-12.9.79", "cublas-12.9.1.4"] {
        assert!(!dir.join(d).exists(), "{d}");
    }
    assert!(dir.join("pack.bin").is_file() && dir.join("Chuanye-voice.gguf").is_file());
}

#[test]
fn release_zip_installs_only_the_renamed_weight() {
    let folder = Folder::new("release");
    fs::write(folder.0.join("Nano-Q8_0.gguf"), content()).unwrap();
    fs::write(folder.0.join("README.md"), "notes").unwrap();
    let tar = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
    assert!(Command::new(tar).current_dir(&folder.0).args(["-a", "-cf", "model.zip", "Nano-Q8_0.gguf", "README.md"]).status().unwrap().success());
    let zip = folder.0.join("model.zip");
    let (size, hash) = (zip.metadata().unwrap().len(), sha256(&zip));
    let (server, dir) = (Server::new(fs::read(zip).unwrap()), folder.voice());
    let url = format!("{}/good/model.zip", server.base);
    let wanted = [Asset { url: &url, size, sha256: &hash, ..assets::MODEL }];
    assert_eq!(assets::download(&dir, &wanted, &Progress::default()), Ok(()));
    assert_eq!(fs::read(dir.join("Chuanye-voice.gguf")).unwrap(), content());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}
