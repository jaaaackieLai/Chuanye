//! 聽寫的流程：聆聽 → 辨識 → 送出文字。錄音、語音模型、視窗都在 [`World`] 後面，所以可以單獨測試。
use crate::{audio, orb::Phase, speech::Transcript};
use std::time::Duration;

/// 按住快捷鍵超過這個時間，放開時就結束聆聽
const HOLD: Duration = Duration::from_millis(500);
/// 訊息顯示多久
const MESSAGE: Duration = Duration::from_millis(2500);
/// 最長的錄音；到了就自動結束並辨識
pub const MAX_LISTENING: Duration = Duration::from_secs(5 * 60);

const NOTHING_HEARD: &str = "沒有聽到聲音";
const INCOMPLETE: &str = "後面的內容沒有辨識完成";

/// 錄音的結果
pub struct Recorded {
    pub pcm: Vec<f32>,
    /// 錄音提前結束的原因
    pub error: Option<String>,
}

/// 流程需要外界做的事。所有函式都要立刻返回，辨識在背景進行
pub trait World {
    /// 記住目前的視窗、開始錄音、在背景載入語音模型。不能開始時回傳原因
    fn begin(&mut self) -> Result<(), String>;
    /// 錄音已經自己結束，例如麥克風被拔掉
    fn recording_ended(&self) -> bool;
    fn stop(&mut self) -> Recorded;
    fn discard(&mut self);
    /// 結果由 [`Dictation::finished`] 收回，用 `id` 對應
    fn transcribe(&mut self, id: u64, pcm: Vec<f32>);
    fn abort(&mut self, id: u64);
    /// 送出文字；沒有直接送出時回傳要告訴使用者的話
    fn deliver(&mut self, text: &str) -> Result<(), String>;
    fn show(&mut self, phase: Phase, label: &str);
    fn hide(&mut self);
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    /// `held`：從開始到現在都沒有放開快捷鍵
    Listening { since: Duration, held: bool },
    Transcribing,
    Message { until: Duration },
}

#[derive(Default)]
pub struct Dictation {
    state: State,
    /// 最近一次辨識的編號；取消後舊的結果編號不同，所以會被忽略
    id: u64,
}

impl Dictation {
    /// 正在聆聽或辨識。這時 Esc 是取消
    pub fn busy(&self) -> bool {
        matches!(self.state, State::Listening { .. } | State::Transcribing)
    }

    /// 需要持續呼叫 `tick`
    pub fn active(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    /// 按下快捷鍵
    pub fn press(&mut self, now: Duration, world: &mut impl World) {
        match self.state {
            State::Listening { .. } => self.finish_listening(now, world),
            State::Transcribing => {}
            State::Idle | State::Message { .. } => match world.begin() {
                Ok(()) => {
                    self.state = State::Listening { since: now, held: true };
                    world.show(Phase::Listening, "聆聽中");
                }
                Err(reason) => self.say(&reason, now, world),
            },
        }
    }

    /// 定時呼叫；`key_down` 表示快捷鍵現在還按著
    pub fn tick(&mut self, now: Duration, key_down: bool, world: &mut impl World) {
        match &mut self.state {
            State::Listening { since, held } => {
                let released = *held && !key_down;
                *held &= key_down;
                let listened = now.saturating_sub(*since);
                if released && listened > HOLD || listened >= MAX_LISTENING || world.recording_ended() {
                    self.finish_listening(now, world);
                }
            }
            State::Message { until } if now >= *until => {
                self.state = State::Idle;
                world.hide();
            }
            _ => {}
        }
    }

    pub fn cancel(&mut self, world: &mut impl World) {
        match self.state {
            State::Listening { .. } => world.discard(),
            State::Transcribing => world.abort(self.id),
            _ => return,
        }
        self.state = State::Idle;
        world.hide();
    }

    /// 語音模型無法載入：立刻說明，不讓使用者白白說完
    pub fn load_failed(&mut self, reason: &str, now: Duration, world: &mut impl World) {
        if let State::Listening { .. } = self.state {
            world.discard();
            self.say(reason, now, world);
        }
    }

    /// 辨識與後處理完成
    pub fn finished(&mut self, id: u64, result: Result<Transcript, String>, now: Duration, world: &mut impl World) {
        if id != self.id || !matches!(self.state, State::Transcribing) {
            return;
        }
        match result {
            Ok(Transcript { text, complete }) if text.is_empty() => self.say(if complete { NOTHING_HEARD } else { INCOMPLETE }, now, world),
            Ok(Transcript { text, complete }) => {
                self.state = State::Idle;
                world.hide();
                match (world.deliver(&text), complete) {
                    (Ok(()), true) => {}
                    (Ok(()), false) => self.say(INCOMPLETE, now, world),
                    (Err(notice), true) => self.say(&notice, now, world),
                    (Err(notice), false) => self.say(&format!("{notice}。{INCOMPLETE}"), now, world),
                }
            }
            Err(reason) => self.say(&reason, now, world),
        }
    }

    /// 顯示一行訊息，2.5 秒後消失
    pub fn say(&mut self, text: &str, now: Duration, world: &mut impl World) {
        self.state = State::Message { until: now + MESSAGE };
        world.show(Phase::Message, text);
    }

    fn finish_listening(&mut self, now: Duration, world: &mut impl World) {
        let Recorded { pcm, error } = world.stop();
        if !audio::audible(&pcm) {
            return self.say(error.as_deref().unwrap_or(NOTHING_HEARD), now, world);
        }
        self.id += 1;
        self.state = State::Transcribing;
        world.show(Phase::Transcribing(0.0), "辨識中");
        world.transcribe(self.id, pcm);
    }
}
