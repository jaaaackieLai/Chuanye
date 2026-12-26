//! 開發與測試用的工具，不進安裝檔。資料夾由 CHUANYE_VOICE_DIR 指定。
//!   voice_tool install                            下載、核對並解壓縮語音模型
//!   voice_tool transcribe <vulkan|cpu|auto> <wav>...   第一行是後端，之後每個檔案一行
//!   voice_tool microphone                         錄一秒，只印出長度和音量，不存檔
//!   voice_tool show                               在螢幕上顯示聆聽窗的各階段，約 9 秒。不錄音
//!   voice_tool overlay <資料夾>                   把聆聽窗的各階段畫成 PNG，底色是淺色與深色桌面
use engine::{Model, UserDict};
use std::{
    env, fs, io,
    path::Path,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};
use voice::{
    assets, audio,
    orb::Phase,
    overlay::{self, Overlay},
    speech::{self, Backend, Speech},
    text,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

fn install() -> Result<(), String> {
    let dir = assets::dir().ok_or("找不到使用者資料夾")?;
    let (wanted, progress) = (assets::needed(), Default::default());
    thread::scope(|s| {
        let work = s.spawn(|| assets::download(&dir, &wanted, &progress));
        while !work.is_finished() {
            thread::sleep(Duration::from_secs(2));
            println!("{} MB", progress.done.load(std::sync::atomic::Ordering::Relaxed) >> 20);
        }
        work.join().unwrap().map_err(|e| format!("{e:?}"))
    })
}

fn transcribe(kind: &str, files: &[String]) -> Result<(), String> {
    let dir = assets::dir().ok_or("找不到使用者資料夾")?;
    let model = Model::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/model.bin"))).ok_or("需要 build/model.bin")?;
    let t = Instant::now();
    let mut speech = match kind {
        "vulkan" => Speech::load_with(&dir, &[Backend::Vulkan])?,
        "cpu" => Speech::load_with(&dir, &[Backend::Cpu])?,
        "auto" => Speech::load(&dir)?,
        _ => return Err(format!("沒有 {kind} 後端，請用 vulkan、cpu 或 auto")),
    };
    let backend = speech.backend();
    eprintln!("語音模型：{}", speech.model_path().file_name().unwrap().to_string_lossy());
    println!("{backend:?}");
    eprintln!("載入 {:.2?}", t.elapsed());
    for f in files {
        let pcm = audio::read_wav(Path::new(f)).ok_or_else(|| format!("無法讀取 {f}"))?;
        let t = Instant::now();
        let raw = speech.transcribe(&pcm, &|| false).map_err(|e| format!("{e:?}"))?;
        eprintln!("{f} 用時 {:.2?}", t.elapsed());
        println!("{}{}", text::polish(&raw.text, &model, &UserDict::new(None)), if raw.complete { "" } else { "（沒有辨識完成）" });
    }
    // 第一行印出的後端必須是辨識全部檔案的後端，否則測試會看不到途中改用 CPU
    if speech.backend() != backend {
        return Err(format!("辨識途中從 {backend:?} 改用 {:?}", speech.backend()));
    }
    if let Some(f) = files.first() {
        let pcm = audio::read_wav(Path::new(f)).unwrap_or_default();
        assert_eq!(speech.transcribe(&pcm, &|| true), Err(speech::Error::Aborted), "中止");
        // 模擬辨識時 VRAM 不足而改用 CPU，下次聽寫要換回原來的後端
        if speech.next_backend().is_some() {
            let spare = speech.backend();
            speech.restore();
            if speech.backend() != backend {
                return Err(format!("改用 {spare:?} 之後沒有換回 {backend:?}"));
            }
            speech.transcribe(&pcm, &|| false).map_err(|e| format!("換回 {backend:?} 之後無法辨識：{e:?}"))?;
            eprintln!("{backend:?} → {spare:?} → {backend:?}");
        }
    }
    Ok(())
}

fn microphone() -> Result<(), String> {
    let recorder = audio::Recorder::start(audio::Source::Microphone);
    thread::sleep(std::time::Duration::from_secs(1));
    let level = recorder.level();
    let got = recorder.finish();
    println!("{} 個取樣，音量 {level:.2}", got.pcm.len());
    got.error.map_or(Ok(()), Err)
}

/// 沒有壓縮的 PNG：不用為了開發工具增加相依套件
fn png(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let body = [kind, data].concat();
        let crc = body.iter().fold(!0u32, |c, &b| (0..8).fold(c ^ b as u32, |c, _| c >> 1 ^ (0xEDB8_8320 * (c & 1))));
        out.extend(body);
        out.extend((!crc).to_be_bytes());
    }
    let raw: Vec<u8> = rgb.chunks(w * 3).flat_map(|row| [&[0], row].concat()).collect();
    let mut z = vec![0x78, 1];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(b) = blocks.next() {
        z.push(blocks.peek().is_none() as u8);
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend(b);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &x| ((a + x as u32) % 65521, (a + x as u32 + b) % 65521));
    z.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &[&(w as u32).to_be_bytes()[..], &(h as u32).to_be_bytes(), &[8, 2, 0, 0, 0]].concat());
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn overlay(dir: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let scenes = [
        ("listening_quiet", 1.0, 0.03, Phase::Listening, "聆聽中"),
        ("listening", 1.3, 0.55, Phase::Listening, "聆聽中"),
        ("listening_loud", 2.1, 1.0, Phase::Listening, "聆聽中"),
        ("morph", 2.2, 0.6, Phase::Transcribing(0.2), "辨識中"),
        ("transcribing", 3.0, 0.0, Phase::Transcribing(1.0), "辨識中"),
        ("message", 0.0, 0.0, Phase::Message, "視窗已切換，文字已複製"),
        ("message_long", 0.0, 0.0, Phase::Message, "Ctrl + 空白鍵 已被其他程式使用，請到川頁設定換一組快捷鍵"),
    ];
    for (name, time, level, phase, label) in scenes {
        for dpi in [96, 192] {
            let t = Instant::now();
            let (w, h, pixels) = overlay::paint(dpi, time, level, phase, label);
            let used = t.elapsed();
            // 左半是白色桌面，右半是深色桌面
            let rgb = pixels.iter().enumerate().flat_map(|(i, p)| {
                let desk = if i % w < w / 2 { 245 } else { 30 };
                [16, 8, 0].map(|s| ((p >> s & 0xFF) + desk * (255 - (p >> 24)) / 255).min(255) as u8)
            });
            fs::write(Path::new(dir).join(format!("{name}_{dpi}.png")), png(w, h, &rgb.collect::<Vec<_>>()))?;
            println!("{name} {w}x{h} {used:.2?}");
        }
    }
    Ok(())
}

/// 顯示真正的聆聽窗：安靜、說話、辨識、訊息。音量是假的，不錄音
fn show() -> Result<(), String> {
    // SAFETY: 還沒有建立視窗
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut overlay = Overlay::new().map_err(|e| e.to_string())?;
    let scenes = [(3.0, Phase::Listening, "聆聽中"), (3.0, Phase::Transcribing(0.0), "辨識中"), (2.5, Phase::Message, "視窗已切換，文字已複製")];
    let (mut worst, mut total, mut frames) = (Duration::ZERO, Duration::ZERO, 0);
    let mut play = |overlay: &mut Overlay, seconds: f32, speaking: bool| {
        let start = Instant::now();
        while start.elapsed().as_secs_f32() < seconds {
            let t = start.elapsed().as_secs_f32();
            let level = if speaking && t > 1.0 { ((t * 5.1).sin() * (t * 3.3 + 1.0).sin()).abs() } else { 0.0 };
            let drawing = Instant::now();
            let shown = overlay.update(level);
            let used = drawing.elapsed();
            (worst, total, frames) = (worst.max(used), total + used, frames + 1);
            if !shown {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
    };
    for (seconds, phase, label) in scenes {
        overlay.show(phase, label);
        play(&mut overlay, seconds, phase == Phase::Listening);
    }
    overlay.hide();
    play(&mut overlay, 1.0, false);
    println!("{frames} 格，平均 {:.2?}，最久 {worst:.2?}", total / frames);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["install"] => install(),
        ["transcribe", kind, ..] => transcribe(kind, &args[2..]),
        ["microphone"] => microphone(),
        ["show"] => show(),
        ["overlay", dir] => overlay(dir).map_err(|e| e.to_string()),
        _ => Err("用法見 crates/voice/examples/voice_tool.rs".into()),
    };
    if let Err(e) = &result {
        eprintln!("{e}");
    }
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
