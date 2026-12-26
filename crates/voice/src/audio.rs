//! 錄音：WASAPI 共用模式，直接取得語音模型要的 16 kHz 單聲道。錄音只存在記憶體。
use crate::{
    dictation::{MAX_LISTENING, Recorded},
    speech::SAMPLE_RATE,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread::{self, JoinHandle, sleep},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, ERROR_NOT_FOUND},
        Media::Audio::*,
        System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
    },
    core::Error,
};

/// 短於這個長度時不辨識
const SHORTEST: usize = SAMPLE_RATE * 3 / 10;
/// 任何 30 毫秒都沒有超過這個音量（約 -50 dBFS）時，當成沒有說話
const SILENCE: f32 = 0.003;
const WINDOW: usize = SAMPLE_RATE * 30 / 1000;
/// 多久取一次資料
const PERIOD: Duration = Duration::from_millis(10);

fn rms(pcm: &[f32]) -> f32 {
    (pcm.iter().map(|v| v * v).sum::<f32>() / pcm.len().max(1) as f32).sqrt()
}

/// 夠長，而且不是整段都安靜
pub fn audible(pcm: &[f32]) -> bool {
    pcm.len() >= SHORTEST && pcm.chunks(WINDOW).any(|w| rms(w) > SILENCE)
}

/// 把音量換成 0～1，膠囊用它決定音柱的高度：-50 dBFS 以下是 0，-14 dBFS 以上是 1
pub fn loudness(pcm: &[f32]) -> f32 {
    ((20.0 * rms(pcm).max(1e-6).log10() + 50.0) / 36.0).clamp(0.0, 1.0)
}

/// 聲音的來源；WAV 檔只有測試使用
#[derive(Clone, Debug)]
pub enum Source {
    Microphone,
    Wav(PathBuf),
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    ended: AtomicBool,
    /// f32 的位元
    level: AtomicU32,
}

/// 正在進行的錄音。丟棄時停止，內容也一起釋放
pub struct Recorder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<Recorded>>,
}

impl Recorder {
    /// 立刻返回；麥克風的問題之後由 `ended` 和 `finish` 得知
    pub fn start(source: Source) -> Recorder {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let thread = thread::spawn(move || {
            let mut pcm = Vec::with_capacity(SAMPLE_RATE * 30);
            let result = match source {
                Source::Microphone => record(&s, &mut pcm).map_err(|e| explain(&e)),
                Source::Wav(path) => play(&path, &s, &mut pcm),
            };
            s.ended.store(true, Relaxed);
            Recorded { pcm, error: result.err() }
        });
        Recorder { shared, thread: Some(thread) }
    }

    /// 目前的音量，0～1
    pub fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Relaxed))
    }

    /// 已經自己結束，例如麥克風被拔掉
    pub fn ended(&self) -> bool {
        self.shared.ended.load(Relaxed)
    }

    /// 停止並取得內容
    pub fn finish(mut self) -> Recorded {
        self.shared.stop.store(true, Relaxed);
        let done = self.thread.take().and_then(|t| t.join().ok());
        done.unwrap_or(Recorded { pcm: Vec::new(), error: Some("錄音失敗".into()) })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
    }
}

impl Shared {
    fn push(&self, pcm: &mut Vec<f32>, new: &[f32]) {
        pcm.extend_from_slice(new);
        self.level.store(loudness(new).to_bits(), Relaxed);
    }
}

fn explain(e: &Error) -> String {
    let code = e.code();
    if code == E_ACCESSDENIED {
        "Windows 不允許使用麥克風，請到「設定 → 隱私權與安全性 → 麥克風」開啟".into()
    } else if code == ERROR_NOT_FOUND.to_hresult() {
        "找不到麥克風".into()
    } else if code == AUDCLNT_E_DEVICE_INVALIDATED {
        "麥克風已經中斷連線".into()
    } else if code == AUDCLNT_E_DEVICE_IN_USE {
        "其他程式正在獨占麥克風".into()
    } else {
        format!("無法使用麥克風（{:#010x}）", code.0)
    }
}

fn record(shared: &Shared, pcm: &mut Vec<f32>) -> Result<(), Error> {
    let format = WAVEFORMATEX {
        wFormatTag: 3,                                       // WAVE_FORMAT_IEEE_FLOAT
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE as u32,
        nAvgBytesPerSec: SAMPLE_RATE as u32 * 4,
        nBlockAlign: 4,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    // SAFETY: 這個執行緒自己初始化 COM；GetBuffer 的指標在 ReleaseBuffer 之前有效，長度是 n 個 f32
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let client: IAudioClient = devices.GetDefaultAudioEndpoint(eCapture, eConsole)?.Activate(CLSCTX_ALL, None)?;
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000 /* 1 秒 */, 0, &format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let limit = MAX_LISTENING.as_secs() as usize * SAMPLE_RATE;
        loop {
            let last = shared.stop.load(Relaxed);            // 停止後再讀一次，才不會漏掉最後的聲音
            while capture.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                capture.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    shared.push(pcm, &vec![0.0; n as usize]);
                } else {
                    shared.push(pcm, std::slice::from_raw_parts(data as *const f32, n as usize));
                }
                capture.ReleaseBuffer(n)?;
            }
            if last || pcm.len() >= limit {
                let _ = client.Stop();
                return Ok(());
            }
            sleep(PERIOD);
        }
    }
}

/// 依真實速度播放 WAV 檔，播完後是靜音
fn play(path: &Path, shared: &Shared, pcm: &mut Vec<f32>) -> Result<(), String> {
    let wav = read_wav(path).ok_or_else(|| format!("無法讀取 {}", path.display()))?;
    let start = Instant::now();
    while !shared.stop.load(Relaxed) {
        let (from, to) = (pcm.len(), (start.elapsed().as_secs_f32() * SAMPLE_RATE as f32) as usize);
        let new: Vec<f32> = (from..to).map(|i| wav.get(i).copied().unwrap_or(0.0)).collect();
        if !new.is_empty() {
            shared.push(pcm, &new);
        }
        sleep(PERIOD);
    }
    Ok(())
}

/// 讀取 16 kHz、單聲道、16 位元的 WAV 檔；只有測試使用
pub fn read_wav(path: &Path) -> Option<Vec<f32>> {
    let file = std::fs::read(path).ok()?;
    let u32_at = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
    if file.get(..4)? != b"RIFF" || file.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut format) = (12, false);
    loop {
        let (id, len) = (file.get(at..at + 4)?, u32_at(at + 4)? as usize);
        let body = file.get(at + 8..at + 8 + len)?;
        match id {
            // 編碼 1（PCM）、單聲道、取樣率、每個取樣 16 位元
            b"fmt " => format = u32_at(at + 8)? == 0x0001_0001 && u32_at(at + 12)? as usize == SAMPLE_RATE && body.get(14..16)? == [16, 0],
            b"data" => return format.then(|| body.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()),
            _ => {}
        }
        at += 8 + len + len % 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(level: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * SAMPLE_RATE as f32) as usize).map(|i| (i as f32 * 0.3).sin() * level).collect()
    }

    #[test]
    fn only_long_enough_sound_is_audible() {
        assert!(!audible(&tone(0.5, 0.29)));
        assert!(audible(&tone(0.5, 0.31)));
        assert!(!audible(&tone(0.002, 5.0)));
        let word_in_silence = [tone(0.0, 3.0), tone(0.05, 0.2), tone(0.0, 3.0)].concat();
        assert!(audible(&word_in_silence));
    }

    #[test]
    fn loudness_grows_with_volume() {
        let l = [0.0, 0.01, 0.1, 1.0].map(|v| loudness(&tone(v, 0.1)));
        assert!(l[0] == 0.0 && l[1] > 0.0 && l[1] < l[2] && l[2] < l[3] && l[3] == 1.0, "{l:?}");
        assert_eq!(loudness(&[]), 0.0);
    }

    /// 說明要讓使用者知道怎麼處理
    #[test]
    fn microphone_errors_are_explained() {
        assert_eq!(explain(&ERROR_NOT_FOUND.to_hresult().into()), "找不到麥克風");
        assert!(explain(&E_ACCESSDENIED.into()).contains("隱私權"));
        assert_eq!(explain(&windows::core::HRESULT(0x8889_0008u32 as i32).into()), "無法使用麥克風（0x88890008）");
    }

    #[test]
    fn wav_file_replaces_the_microphone() {
        let wav = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/voice/tw4.wav");
        let r = Recorder::start(Source::Wav(wav.into()));
        sleep(Duration::from_millis(900));
        assert!(!r.ended());
        let got = r.finish();
        assert!(got.error.is_none() && audible(&got.pcm) && got.pcm.len() < SAMPLE_RATE * 2, "{}", got.pcm.len());
        let r = Recorder::start(Source::Wav("沒有這個檔案.wav".into()));
        while !r.ended() {
            sleep(PERIOD);
        }
        assert!(r.finish().error.is_some());
    }
}
