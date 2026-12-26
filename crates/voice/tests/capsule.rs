//! 聆聽窗膠囊的測試：只檢查使用者看得出來的性質，不比對像素
use voice::capsule::{DOT, HEIGHT, LISTEN_WIDTH, Motion, PAD, Phase, REST, Text, render};

const FRAME: f32 = 0.015;

fn channels(p: u32) -> [u32; 4] {
    [p & 0xFF, p >> 8 & 0xFF, p >> 16 & 0xFF, p >> 24]
}

/// 照實際的畫面更新頻率走 `seconds` 秒。回傳最後一次 `step` 的結果
fn run(m: &mut Motion, seconds: f32, level: f32) -> bool {
    let mut alive = true;
    for _ in 0..(seconds / FRAME).round() as usize {
        alive = m.step(FRAME, level, true);
    }
    alive
}

fn shown(phase: Phase, text_width: f32) -> Motion {
    let mut m = Motion::default();
    m.show(phase, text_width);
    run(&mut m, 1.5, 0.0);
    m
}

/// 整個膠囊加上陰影的畫面，scale 是 DPI 倍率
fn picture(m: &Motion, scale: f32, texts: [Option<Text>; 2]) -> (usize, usize, Vec<u32>) {
    let (w, h) = (((m.width + PAD * 2.0) * scale).ceil() as usize, ((m.height + PAD * 2.0) * scale).ceil() as usize);
    (w, h, render(m, scale, (w, h), (w as f32 / 2.0, h as f32 / 2.0), texts))
}

/// 一行假的文字：整塊都蓋滿
fn block(w: usize, h: usize) -> Vec<u8> {
    vec![255; w * h]
}

#[test]
fn appears_as_a_dot_rising_from_the_bottom_then_opens() {
    let mut m = Motion::default();
    m.show(Phase::Listening, 0.0);
    m.step(FRAME, 0.0, true);
    assert!(m.lift < REST * 0.5 && m.width < DOT + 1.0, "一開始是工作列上緣的圓點：{m:?}");
    run(&mut m, 0.15, 0.0);
    assert!(m.width < DOT + 2.0 && m.lift > REST * 0.8, "先升到定位，還是圓點：{m:?}");
    run(&mut m, 1.0, 0.0);
    assert!((m.width - LISTEN_WIDTH).abs() < 0.5 && (m.height - HEIGHT).abs() < 0.5 && (m.lift - REST).abs() < 0.5, "{m:?}");
}

/// 語音聽寫的端對端測試要求文字送出後 0.5 秒內看不到聆聽窗
#[test]
fn leaves_as_a_dot_sinking_below_the_screen_quickly() {
    let mut m = shown(Phase::Transcribing, 42.0);
    m.hide();
    let mut time = 0.0;
    while m.step(FRAME, 0.0, true) {
        time += FRAME;
        if m.lift < REST - 3.0 {
            assert!(m.width < DOT + 6.0, "縮成圓點以後才往下沉：{m:?}");
        }
        assert!(time < 0.45, "{m:?}");
    }
    assert!(m.lift + DOT / 2.0 <= 0.0, "完全沉到工作區底部以下：{m:?}");
}

#[test]
fn showing_again_while_leaving_turns_back_without_a_jump() {
    let mut m = shown(Phase::Listening, 0.0);
    m.hide();
    run(&mut m, 0.2, 0.0);
    let (lift, width) = (m.lift, m.width);
    m.show(Phase::Listening, 0.0);
    m.step(FRAME, 0.0, true);
    assert!((m.lift - lift).abs() < 3.0 && (m.width - width).abs() < 3.0, "{lift} {width} {m:?}");
    run(&mut m, 1.0, 0.0);
    assert!((m.width - LISTEN_WIDTH).abs() < 0.5 && (m.lift - REST).abs() < 0.5);
}

#[test]
fn width_fits_the_text() {
    assert!((shown(Phase::Transcribing, 42.0).width - 86.0).abs() < 0.5);
    assert!((shown(Phase::Message, 200.0).width - 244.0).abs() < 0.5);
    let mut m = shown(Phase::Transcribing, 42.0);
    m.show(Phase::Message, 200.0);
    run(&mut m, 1.0, 0.0);
    assert!((m.width - 244.0).abs() < 0.5, "辨識直接換成訊息時彈開：{m:?}");
}

/// 系統關閉動畫時，直接出現在定位，收起時直接消失
#[test]
fn no_motion_when_animations_are_off() {
    let mut m = Motion::default();
    m.show(Phase::Listening, 0.0);
    assert!(m.step(FRAME, 0.0, false));
    assert_eq!((m.width, m.height, m.lift), (LISTEN_WIDTH, HEIGHT, REST));
    m.hide();
    assert!(!m.step(FRAME, 0.0, false));
}

#[test]
fn hidden_motion_stays_gone() {
    let mut m = Motion::default();
    assert!(!m.step(FRAME, 1.0, true));
}

/// 不符合時 UpdateLayeredWindow 會畫出錯誤的顏色
#[test]
fn every_pixel_is_premultiplied() {
    let text = block(40, 30);
    for (phase, width) in [(Phase::Listening, 0.0), (Phase::Transcribing, 42.0), (Phase::Message, 200.0)] {
        let mut m = Motion::default();
        m.show(phase, width);
        for step in 0..40 {
            run(&mut m, 0.04, [-1.0, 0.0, 0.5, 1.0, 9.0, f32::NAN][step % 6]);
            if step == 30 {
                m.hide();
            }
            for scale in [1.0, 1.25, 2.0] {
                let texts = [Some(Text { size: (40, 30), cover: &text }), Some(Text { size: (40, 30), cover: &text })];
                for p in picture(&m, scale, texts).2 {
                    let [b, g, r, a] = channels(p);
                    assert!(b <= a && g <= a && r <= a, "{p:08x}");
                }
            }
        }
    }
}

/// 陰影要在畫面邊緣以前淡到 0，否則會看到方形的邊
#[test]
fn shadow_never_reaches_the_picture_edge() {
    for scale in [1.0, 1.5, 2.0] {
        let m = shown(Phase::Message, 200.0);
        let (w, h, f) = picture(&m, scale, [None, None]);
        for x in 0..w {
            for y in [0, h - 1] {
                assert!(f[y * w + x] >> 24 <= 2, "{:08x}", f[y * w + x]);
            }
        }
        for y in 0..h {
            for x in [0, w - 1] {
                assert!(f[y * w + x] >> 24 <= 2, "{:08x}", f[y * w + x]);
            }
        }
    }
}

/// 膠囊中間附近亮的像素：音柱或文字
fn lit(m: &Motion, texts: [Option<Text>; 2]) -> usize {
    let (w, h, f) = picture(m, 1.0, texts);
    let (cx, cy) = (w / 2, h / 2);
    (cy - 16..cy + 16).flat_map(|y| (cx - 40..cx + 40).map(move |x| (x, y))).filter(|&(x, y)| channels(f[y * w + x])[2] > 150).count()
}

#[test]
fn louder_voice_makes_taller_bars() {
    let mut quiet = shown(Phase::Listening, 0.0);
    let mut loud = shown(Phase::Listening, 0.0);
    let (mut a, mut b) = (0, 0);
    for _ in 0..10 {
        run(&mut quiet, 0.13, 0.0);
        run(&mut loud, 0.13, 1.0);
        (a, b) = (a + lit(&quiet, [None, None]), b + lit(&loud, [None, None]));
    }
    assert!(a > 0, "安靜時音柱是一排小點，不會完全消失");
    assert!(b > a * 3, "{a} {b}");
}

/// 「辨識中」上面有一道亮光掃過，和音量無關
#[test]
fn shine_sweeps_across_the_transcribing_text() {
    let text = block(42, 20);
    let label = || [Some(Text { size: (42, 20), cover: &text }), None];
    let mut m = shown(Phase::Transcribing, 42.0);
    let first = picture(&m, 1.0, label()).2;
    run(&mut m, 0.3, 0.0);
    let later = picture(&m, 1.0, label()).2;
    assert_ne!(first, later);
    let mut loud = shown(Phase::Transcribing, 42.0);
    run(&mut loud, 0.3, 1.0);
    assert_eq!(later, picture(&loud, 1.0, label()).2);
    assert!(lit(&m, label()) > 0);
}

/// 訊息只畫訊息的文字，不畫「辨識中」
#[test]
fn message_shows_its_own_text() {
    let text = block(60, 20);
    let m = shown(Phase::Message, 60.0);
    assert_eq!(lit(&m, [Some(Text { size: (60, 20), cover: &text }), None]), 0);
    assert!(lit(&m, [None, Some(Text { size: (60, 20), cover: &text })]) > 600);
}

/// WCAG 對比：深色膠囊在淺色桌面上看得出來，白色的音柱和字在膠囊上清楚
#[test]
fn readable_on_light_and_dark_desktops() {
    let luminance = |c: [f32; 3]| [0.0722, 0.7152, 0.2126].iter().zip(c).map(|(k, v)| k * if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }).sum::<f32>();
    let ratio = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    let text = block(60, 20);
    let m = shown(Phase::Message, 60.0);
    let (w, h, f) = picture(&m, 1.0, [None, Some(Text { size: (60, 20), cover: &text })]);
    let on = |p: u32, desk: f32| luminance([0, 1, 2].map(|i| (channels(p)[i] as f32 + desk * (255 - channels(p)[3]) as f32) / 255.0));
    let (fill, letter) = (f[h / 2 * w + w / 2 - 50], f[h / 2 * w + w / 2]);
    for desk in [1.0, 0.0] {
        assert!(ratio(on(fill, desk), luminance([desk; 3])) >= if desk > 0.5 { 3.0 } else { 1.0 });
        assert!(ratio(on(letter, desk), on(fill, desk)) >= 7.0);
    }
    let edge = f[PAD as usize * w + w / 2];
    assert!(on(edge, 0.0) > on(fill, 0.0), "邊緣比底色亮，深色桌面上也有輪廓");
}
