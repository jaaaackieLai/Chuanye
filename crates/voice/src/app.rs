//! 背景程式：快捷鍵、計時器與訊息迴圈，以及載入語音模型的執行緒。
use crate::{
    assets,
    audio::{Recorder, Source},
    dictation::{Dictation, Recorded, World},
    insert, keys,
    capsule::Phase,
    overlay::Overlay,
    speech::{Error, Speech, Transcript},
    startup, text, window,
};
use common::{Hotkey, load_beside, load_config, user_dir};
use engine::{Model, UserDict};
use std::{
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::{GetCurrentProcess, TerminateProcess},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

/// 閒置這麼久之後釋放語音模型，把 VRAM 還給其他程式
const IDLE: Duration = Duration::from_secs(5 * 60);
/// 結束時最多等背景執行緒多久
const QUIT: Duration = Duration::from_secs(3);
/// 約 60 fps；只在聆聽窗顯示時計時
const FRAME_MS: u32 = 15;

const TIMER: usize = 1;
/// 快捷鍵的編號
const TALK: i32 = 1;
const CANCEL: i32 = 2;
/// 背景執行緒有新的結果
const REPLY: u32 = WM_APP + 1;

enum Job {
    /// 先載入語音模型，使用者說完就能立刻辨識
    Load,
    Transcribe(u64, Vec<f32>),
}

enum Reply {
    LoadFailed(String),
    Done(u64, Result<Transcript, String>),
}

/// 執行到收到 WM_CLOSE 為止
pub fn run(source: Source) -> ExitCode {
    // SAFETY: 還沒有建立視窗
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if !startup::take_over() {
        return ExitCode::FAILURE;
    }
    match App::new(source, load_config().voice_key) {
        Ok(app) => app.run(),
        Err(_) => ExitCode::FAILURE,
    }
}

struct App {
    flow: Dictation,
    desk: Desk,
    replies: Receiver<Reply>,
    worker: thread::JoinHandle<()>,
    key: Hotkey,
    start: Instant,
    ticking: bool,
    /// 正在攔截 Esc
    catching_esc: bool,
}

/// 聽寫流程的外界：錄音、語音模型、聆聽窗、目前的視窗
struct Desk {
    hwnd: HWND,
    source: Source,
    overlay: Overlay,
    recorder: Option<Recorder>,
    /// 開始聆聽時的前景視窗
    target: HWND,
    jobs: Sender<Job>,
    /// 編號小於等於這個值的辨識都要中止
    aborted: Arc<AtomicU64>,
}

impl World for Desk {
    fn begin(&mut self) -> Result<(), String> {
        // SAFETY: 只查詢前景視窗
        self.target = unsafe { GetForegroundWindow() };
        self.overlay.place(self.target);
        let dir = assets::dir().ok_or("找不到使用者資料夾")?;
        if !assets::ready(&dir, &assets::needed()) {
            return Err("還沒有下載語音模型，請開啟川頁設定下載".into());
        }
        self.recorder = Some(Recorder::start(self.source.clone()));
        let _ = self.jobs.send(Job::Load);
        Ok(())
    }

    fn recording_ended(&self) -> bool {
        self.recorder.as_ref().is_some_and(Recorder::ended)
    }

    fn stop(&mut self) -> Recorded {
        self.recorder.take().map_or(Recorded { pcm: Vec::new(), error: None }, Recorder::finish)
    }

    fn discard(&mut self) {
        self.recorder = None;
    }

    fn transcribe(&mut self, id: u64, pcm: Vec<f32>) {
        let _ = self.jobs.send(Job::Transcribe(id, pcm));
    }

    fn abort(&mut self, id: u64) {
        self.aborted.store(id, Relaxed);
    }

    fn deliver(&mut self, text: &str) -> Result<(), String> {
        insert::insert(self.hwnd, self.target, text)
    }

    fn show(&mut self, phase: Phase, label: &str) {
        self.overlay.show(phase, label);
    }

    fn hide(&mut self) {
        self.overlay.hide();
    }
}

impl App {
    fn new(source: Source, key: Hotkey) -> windows::core::Result<App> {
        // 從不顯示，只接收訊息；訊息在 run() 處理
        let hwnd = window::create(startup::window_class(), WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)?;
        let (jobs, inbox) = mpsc::channel();
        let (outbox, replies) = mpsc::channel();
        let aborted = Arc::new(AtomicU64::new(0));
        let (window, stop) = (hwnd.0 as usize, aborted.clone());
        let worker = thread::spawn(move || {
            work(&inbox, &stop, |reply| {
                let _ = outbox.send(reply);
                // SAFETY: 視窗消失後這個呼叫只會失敗
                unsafe { _ = PostMessageW(Some(HWND(window as _)), REPLY, WPARAM(0), LPARAM(0)) };
            });
        });
        let desk = Desk { hwnd, source, overlay: Overlay::new()?, recorder: None, target: HWND::default(), jobs, aborted };
        Ok(App { flow: Dictation::default(), desk, replies, worker, key, start: Instant::now(), ticking: false, catching_esc: false })
    }

    fn run(mut self) -> ExitCode {
        let k = self.key;
        let registered = keys::register(self.desk.hwnd, TALK, k);
        if !registered {
            self.flow.say(&format!("{k} 已被其他程式使用，請到川頁設定換一組快捷鍵"), self.start.elapsed(), &mut self.desk);
            self.sync();
        }
        let mut msg = MSG::default();
        // SAFETY: 標準訊息迴圈
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            let now = self.start.elapsed();
            let ours = msg.hwnd == self.desk.hwnd;
            match (msg.message, msg.wParam.0) {
                (WM_CLOSE, _) if ours => break,
                (WM_HOTKEY, id) if id == TALK as usize => {
                    if k.alt() && !k.ctrl() {
                        insert::mask_alt();
                    }
                    self.flow.press(now, &mut self.desk);
                }
                (WM_HOTKEY, id) if id == CANCEL as usize => self.flow.cancel(&mut self.desk),
                (WM_TIMER, TIMER) if ours => self.tick(now),
                (REPLY, _) if ours => {
                    for reply in self.replies.try_iter() {
                        match reply {
                            Reply::LoadFailed(reason) => self.flow.load_failed(&reason, now, &mut self.desk),
                            Reply::Done(id, result) => self.flow.finished(id, result, now, &mut self.desk),
                        }
                    }
                }
                // SAFETY: msg 來自 GetMessageW
                _ => unsafe { _ = DispatchMessageW(&msg) },
            }
            self.sync();
            if !registered && !self.ticking {
                break;                                       // 說明完就結束，不留下沒有作用的程式
            }
        }
        self.quit()
    }

    fn tick(&mut self, now: Duration) {
        // 按住時 Ctrl + Esc 之類的組合不會觸發取消的快捷鍵，所以也直接檢查
        if self.flow.busy() && keys::is_down(VK_ESCAPE) {
            self.flow.cancel(&mut self.desk);
        }
        self.flow.tick(now, keys::is_held(self.key), &mut self.desk);
        let level = self.desk.recorder.as_ref().map_or(0.0, Recorder::level);
        if !self.desk.overlay.update(level) && !self.flow.active() {
            // SAFETY: 計時器屬於這個視窗
            unsafe { _ = KillTimer(Some(self.desk.hwnd), TIMER) };
            self.ticking = false;
        }
    }

    /// 依目前的階段開關計時器與 Esc。Esc 只在聆聽和辨識時攔截
    fn sync(&mut self) {
        let hwnd = Some(self.desk.hwnd);
        // SAFETY: 都屬於這個執行緒的視窗。Esc 被別的程式占用時註冊會失敗，這時靠 tick 檢查
        unsafe {
            if self.flow.active() && !self.ticking {
                self.ticking = SetTimer(hwnd, TIMER, FRAME_MS, None) != 0;
            }
            if self.flow.busy() != self.catching_esc {
                self.catching_esc = self.flow.busy();
                _ = if self.catching_esc { RegisterHotKey(hwnd, CANCEL, MOD_NOREPEAT, VK_ESCAPE.0 as u32) } else { UnregisterHotKey(hwnd, CANCEL) };
            }
        }
    }

    /// 釋放語音模型後結束。Vulkan 第一次編譯著色器要很久而且不能中止，所以不一直等
    fn quit(self) -> ExitCode {
        let App { desk, worker, .. } = self;
        desk.aborted.store(u64::MAX, Relaxed);
        drop(desk);                                          // 關閉工作的通道，背景執行緒就會結束
        let start = Instant::now();
        while !worker.is_finished() {
            if start.elapsed() > QUIT {
                // SAFETY: 只結束自己；沒有寫到一半的檔案
                unsafe { _ = TerminateProcess(GetCurrentProcess(), 0) };
            }
            thread::sleep(Duration::from_millis(10));
        }
        ExitCode::SUCCESS
    }
}

/// 背景執行緒：語音模型只在這裡使用
fn work(jobs: &Receiver<Job>, aborted: &AtomicU64, reply: impl Fn(Reply)) {
    let mut speech: Option<Speech> = None;
    let mut words: Option<(Model, UserDict)> = None;
    loop {
        let job = match &speech {
            Some(_) => jobs.recv_timeout(IDLE),
            None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match job {
            Ok(Job::Load) => match &mut speech {
                Some(loaded) => loaded.restore(),            // 上次改用 CPU 時，VRAM 可能已經空出來
                None => {
                    if let Err(reason) = load(&mut speech) {
                        reply(Reply::LoadFailed(reason));
                    }
                }
            },
            Ok(Job::Transcribe(id, pcm)) => {
                let stop = || aborted.load(Relaxed) >= id;
                if !stop() {
                    match transcribe(&mut speech, &mut words, pcm, &stop) {
                        Err(Error::Aborted) => {}
                        Err(Error::Failed(reason)) => {
                            speech = None;                   // 下次重新載入
                            reply(Reply::Done(id, Err(reason)));
                        }
                        Ok(transcript) => reply(Reply::Done(id, Ok(transcript))),
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => speech = None,
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn load(speech: &mut Option<Speech>) -> Result<&mut Speech, String> {
    match speech {
        Some(loaded) => Ok(loaded),
        empty => Ok(empty.insert(Speech::load(&assets::dir().ok_or("找不到使用者資料夾")?)?)),
    }
}

/// 辨識並完成後處理；`pcm` 用完就釋放
fn transcribe(speech: &mut Option<Speech>, words: &mut Option<(Model, UserDict)>, pcm: Vec<f32>, stop: &dyn Fn() -> bool) -> Result<Transcript, Error> {
    let raw = load(speech).map_err(Error::Failed)?.transcribe(&pcm, stop)?;
    drop(pcm);
    if words.is_none() {
        *words = chinese_model().map(|m| (m, UserDict::new(user_dir())));
    }
    let (model, user) = words.as_ref().ok_or_else(|| Error::Failed("找不到中文模型，請重新安裝川頁".into()))?;
    user.refresh();                                          // 輸入法剛學到的詞也要套用
    Ok(Transcript { text: text::polish(&raw.text, model, user), ..raw })
}

fn chinese_model() -> Option<Model> {
    load_beside(&std::env::current_exe().ok()?, "model.bin", env!("CY_MODEL_FILE"), Model::load)
}
