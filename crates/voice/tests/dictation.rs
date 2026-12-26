//! 聽寫流程的測試：用假的錄音、語音模型和視窗，時間由測試決定
use std::time::Duration;
use voice::{
    dictation::{Dictation, Recorded, World},
    capsule::Phase,
    speech::Transcript,
};

/// 記錄流程對外做的每件事
#[derive(Default)]
struct Fake {
    log: Vec<String>,
    /// 不能開始的原因
    refuse: Option<&'static str>,
    /// 錄音自己結束了（麥克風被拔掉）
    ended: bool,
    recorded: Vec<f32>,
    recording_error: Option<&'static str>,
    /// 送出文字後要告訴使用者的話
    notice: Option<&'static str>,
    jobs: Vec<u64>,
}

impl World for Fake {
    fn begin(&mut self) -> Result<(), String> {
        self.log.push("begin".into());
        self.refuse.map_or(Ok(()), |r| Err(r.into()))
    }
    fn recording_ended(&self) -> bool {
        self.ended
    }
    fn stop(&mut self) -> Recorded {
        self.log.push("stop".into());
        Recorded { pcm: self.recorded.clone(), error: self.recording_error.map(Into::into) }
    }
    fn discard(&mut self) {
        self.log.push("discard".into());
    }
    fn transcribe(&mut self, id: u64, pcm: Vec<f32>) {
        self.log.push(format!("transcribe {}", pcm.len()));
        self.jobs.push(id);
    }
    fn abort(&mut self, id: u64) {
        assert_eq!(Some(&id), self.jobs.last());
        self.log.push("abort".into());
    }
    fn deliver(&mut self, text: &str) -> Result<(), String> {
        self.log.push(format!("deliver {text}"));
        self.notice.map_or(Ok(()), |n| Err(n.into()))
    }
    fn show(&mut self, phase: Phase, label: &str) {
        self.log.push(match phase {
            Phase::Message => format!("say {label}"),
            _ => format!("show {label}"),
        });
    }
    fn hide(&mut self) {
        self.log.push("hide".into());
    }
}

struct Desk {
    flow: Dictation,
    world: Fake,
    now: u64,
}

impl Desk {
    fn new() -> Desk {
        // 一秒的聲音，夠長也夠大聲
        let recorded = (0..16_000).map(|i| (i as f32 * 0.1).sin() * 0.2).collect();
        Desk { flow: Dictation::default(), world: Fake { recorded, ..Default::default() }, now: 0 }
    }

    fn time(&self) -> Duration {
        Duration::from_millis(self.now)
    }

    fn press(&mut self) -> &mut Self {
        self.flow.press(self.time(), &mut self.world);
        self
    }

    /// 過了 ms 毫秒，期間快捷鍵一直是 down 的狀態
    fn wait(&mut self, ms: u64, down: bool) -> &mut Self {
        for _ in 0..ms / 10 {
            self.now += 10;
            self.flow.tick(self.time(), down, &mut self.world);
        }
        self
    }

    /// 按一下就放開
    fn tap(&mut self) -> &mut Self {
        self.press().wait(100, true).wait(100, false)
    }

    fn cancel(&mut self) -> &mut Self {
        self.flow.cancel(&mut self.world);
        self
    }

    /// 語音模型回覆第 n 次辨識
    fn answer(&mut self, n: usize, text: Result<&str, &str>) -> &mut Self {
        self.reply(n, text.map(|t| Transcript { text: t.into(), complete: true }).map_err(Into::into))
    }

    /// 語音模型只辨識出前面的部分
    fn answer_partly(&mut self, n: usize, text: &str) -> &mut Self {
        self.reply(n, Ok(Transcript { text: text.into(), complete: false }))
    }

    fn reply(&mut self, n: usize, result: Result<Transcript, String>) -> &mut Self {
        let id = self.world.jobs[n];
        self.flow.finished(id, result, self.time(), &mut self.world);
        self
    }

    fn log(&mut self) -> String {
        std::mem::take(&mut self.world.log).join("|")
    }
}

#[test]
fn tap_to_start_and_tap_to_finish() {
    let mut d = Desk::new();
    d.tap().wait(3000, false);
    assert_eq!(d.log(), "begin|show 聆聽中");
    assert!(d.flow.busy());
    d.tap();
    assert_eq!(d.log(), "stop|show 辨識中|transcribe 16000");
    d.answer(0, Ok("你好"));
    assert_eq!(d.log(), "hide|deliver 你好");
    assert!(!d.flow.busy());
}

#[test]
fn holding_the_key_finishes_on_release() {
    let mut d = Desk::new();
    d.press().wait(1500, true);
    assert_eq!(d.log(), "begin|show 聆聽中");
    d.wait(10, false);
    assert_eq!(d.log(), "stop|show 辨識中|transcribe 16000");
}

/// 0.5 秒是分界：短的是「按一下」，要再按一次才結束
#[test]
fn short_press_keeps_listening() {
    let mut d = Desk::new();
    d.press().wait(480, true).wait(5000, false);
    assert_eq!(d.log(), "begin|show 聆聽中");
}

#[test]
fn cancelled_speech_is_never_typed() {
    let mut d = Desk::new();
    d.tap().cancel();
    assert_eq!(d.log(), "begin|show 聆聽中|discard|hide");
    assert!(!d.flow.busy());

    d.tap().tap().cancel();
    assert_eq!(d.log(), "begin|show 聆聽中|stop|show 辨識中|transcribe 16000|abort|hide");
    d.answer(0, Ok("太晚了"));                               // 取消時辨識可能剛好完成
    assert_eq!(d.log(), "");
}

/// 上一次取消的結果晚到時，不能當成這一次的
#[test]
fn late_answer_does_not_end_the_next_dictation() {
    let mut d = Desk::new();
    d.tap().tap().cancel().tap();
    d.log();
    d.answer(0, Ok("舊的"));
    assert_eq!(d.log(), "");
    d.tap().answer(1, Ok("新的"));
    assert_eq!(d.log(), "stop|show 辨識中|transcribe 16000|hide|deliver 新的");
}

#[test]
fn pressing_while_transcribing_does_nothing() {
    let mut d = Desk::new();
    d.tap().tap();
    d.log();
    d.tap().tap();
    assert_eq!(d.log(), "");
    d.answer(0, Ok("一次"));
    assert_eq!(d.log(), "hide|deliver 一次");
}

#[test]
fn silence_and_short_recordings_are_not_transcribed() {
    for recorded in [vec![], vec![0.2; 4000], vec![0.0005; 48_000]] {
        let mut d = Desk::new();
        d.world.recorded = recorded;
        d.tap().tap();
        assert_eq!(d.log(), "begin|show 聆聽中|stop|say 沒有聽到聲音");
        d.wait(2200, false);                                 // 前面的 tap 已經過了 0.2 秒
        assert_eq!(d.log(), "");
        d.wait(200, false);
        assert_eq!(d.log(), "hide");                         // 2.5 秒後消失
        assert!(!d.flow.busy());
    }
}

#[test]
fn empty_result_is_reported() {
    let mut d = Desk::new();
    d.tap().tap().answer(0, Ok(""));
    assert!(d.log().ends_with("|say 沒有聽到聲音"));
}

#[test]
fn reasons_are_shown_to_the_user() {
    let mut d = Desk::new();
    d.world.refuse = Some("還沒有下載語音模型");
    d.press();
    assert_eq!(d.log(), "begin|say 還沒有下載語音模型");

    let mut d = Desk::new();
    d.tap().tap().answer(0, Err("記憶體不足"));
    assert!(d.log().ends_with("|say 記憶體不足"));

    let mut d = Desk::new();
    d.world.notice = Some("視窗已切換，文字已複製");
    d.tap().tap().answer(0, Ok("你好"));
    assert!(d.log().ends_with("|hide|deliver 你好|say 視窗已切換，文字已複製"));
}

/// 辨識到一半就停止時，仍然送出前面的文字，但要說明後面少了內容
#[test]
fn incomplete_result_is_typed_and_reported() {
    let mut d = Desk::new();
    d.tap().tap().answer_partly(0, "你好");
    assert!(d.log().ends_with("|hide|deliver 你好|say 後面的內容沒有辨識完成"));

    // 改用剪貼簿時，兩件事都要說
    let mut d = Desk::new();
    d.world.notice = Some("視窗已切換，文字已複製");
    d.tap().tap().answer_partly(0, "你好");
    assert!(d.log().ends_with("|deliver 你好|say 視窗已切換，文字已複製。後面的內容沒有辨識完成"));

    // 一個字都沒有辨識出來時，不能說成沒有聲音
    let mut d = Desk::new();
    d.tap().tap().answer_partly(0, "");
    assert!(d.log().ends_with("|transcribe 16000|say 後面的內容沒有辨識完成"));
}

/// 語音模型載入失敗時立刻說明，不讓使用者白白說完
#[test]
fn load_failure_stops_listening() {
    let mut d = Desk::new();
    d.tap();
    d.log();
    let now = d.time();
    d.flow.load_failed("無法載入", now, &mut d.world);
    assert_eq!(d.log(), "discard|say 無法載入");
    d.flow.load_failed("無法載入", now, &mut d.world);
    assert_eq!(d.log(), "");
}

#[test]
fn listening_ends_by_itself_after_five_minutes() {
    let mut d = Desk::new();
    d.tap().wait(299_000, false);
    assert_eq!(d.log(), "begin|show 聆聽中");
    d.wait(1500, false);
    assert_eq!(d.log(), "stop|show 辨識中|transcribe 16000");
}

/// 麥克風中途消失：已經錄到的仍然辨識；什麼都沒錄到時說明原因
#[test]
fn microphone_disappears() {
    let mut d = Desk::new();
    d.world.recording_error = Some("找不到麥克風");
    d.tap();
    d.world.ended = true;
    d.wait(10, false);
    assert_eq!(d.log(), "begin|show 聆聽中|stop|show 辨識中|transcribe 16000");

    let mut d = Desk::new();
    (d.world.recording_error, d.world.recorded, d.world.ended) = (Some("找不到麥克風"), vec![], true);
    d.press().wait(10, true);
    assert_eq!(d.log(), "begin|show 聆聽中|stop|say 找不到麥克風");
}

#[test]
fn new_dictation_replaces_a_message() {
    let mut d = Desk::new();
    d.tap().tap().answer(0, Err("錯誤"));
    d.log();
    d.wait(1000, false).tap().wait(3000, false);
    assert_eq!(d.log(), "begin|show 聆聽中");                // 舊訊息的時間到了也不能隱藏新的聆聽窗
}
