//! 聆聽窗畫面的測試：只檢查使用者看得出來的性質，不比對像素
use std::f32::consts::TAU;
use voice::orb::{Phase, SIZE, render};

fn frame(time: f32, level: f32, phase: Phase) -> Vec<u32> {
    let f = render((SIZE, SIZE), 1.0, time, level, phase);
    assert_eq!(f.len(), SIZE * SIZE);
    f
}

fn channels(p: u32) -> [u32; 4] {
    [p & 0xFF, p >> 8 & 0xFF, p >> 16 & 0xFF, p >> 24]
}

/// 平均亮度乘以大小：光球越大或越亮，值越大
fn light(f: &[u32]) -> u32 {
    f.iter().map(|&p| channels(p)[..3].iter().sum::<u32>()).sum()
}

/// 光球本體（不透明的部分）的像素個數
fn body(f: &[u32]) -> usize {
    f.iter().filter(|&&p| channels(p)[3] > 250).count()
}

/// 不符合時 UpdateLayeredWindow 會畫出錯誤的顏色
#[test]
fn every_pixel_is_premultiplied() {
    for phase in [Phase::Listening, Phase::Transcribing(0.1), Phase::Transcribing(2.0), Phase::Message] {
        for level in [-1.0, 0.0, 0.5, 1.0, 9.0, f32::NAN] {
            for time in [0.0, 0.7, 3600.0] {
                for scale in [1.0, 1.25, 2.0] {
                    let side = (SIZE as f32 * scale) as usize;
                    for p in render((side, side), scale, time, level, phase) {
                        let [b, g, r, a] = channels(p);
                        assert!(b <= a && g <= a && r <= a, "{p:08x}");
                    }
                }
            }
        }
    }
}

/// 光暈要在視窗邊緣以前淡到 0，否則會看到方形的邊
#[test]
fn glow_never_reaches_the_window_edge() {
    for time in [0.0, 1.3, 2.9] {
        for phase in [Phase::Listening, Phase::Transcribing(1.0)] {
            let f = frame(time, 1.0, phase);
            for i in 0..SIZE {
                for at in [i, (SIZE - 1) * SIZE + i, i * SIZE, i * SIZE + SIZE - 1] {
                    assert!(f[at] >> 24 <= 2, "{:08x}", f[at]);
                }
            }
        }
    }
}

#[test]
fn message_is_a_dark_capsule_with_transparent_corners() {
    let (w, h) = (240, 44);
    let f = render((w, h), 1.0, 0.0, 0.0, Phase::Message);
    for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1), (3, 3)] {
        assert_eq!(f[y * w + x] >> 24, 0);
    }
    let [b, g, r, a] = channels(f[h / 2 * w + w / 2]);
    assert!(a > 235 && b.max(g).max(r) < 60, "白色文字的底色要夠深、夠不透明");
}

#[test]
fn louder_voice_makes_a_bigger_and_brighter_orb() {
    let sum = |level, f: fn(&[u32]) -> u32| (0..10).map(|i| f(&frame(i as f32 * 0.37, level, Phase::Listening))).sum::<u32>();
    let (quiet, normal, loud) = (sum(0.0, light), sum(0.4, light), sum(1.0, light));
    assert!(normal * 10 > quiet * 12 && loud * 10 > normal * 12, "{quiet} {normal} {loud}");
    assert!(sum(1.0, |f| body(f) as u32) * 10 > sum(0.0, |f| body(f) as u32) * 12);
}

#[test]
fn orb_is_alive_when_silent() {
    assert_ne!(frame(0.0, 0.0, Phase::Listening), frame(0.2, 0.0, Phase::Listening));
}

/// 沒有底框，所以光球自己要在淺色和深色桌面上都看得出輪廓
#[test]
fn outline_is_visible_on_light_and_dark_desktops() {
    let luminance = |c: [f32; 3]| [0.0722, 0.7152, 0.2126].iter().zip(c).map(|(k, v)| k * if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }).sum::<f32>();
    for desk in [1.0, 0.96, 0.12, 0.0] {
        for (time, level, phase) in [(0.0, 0.0, Phase::Listening), (1.7, 0.5, Phase::Listening), (3.1, 1.0, Phase::Listening), (4.0, 0.0, Phase::Transcribing(1.0))] {
            let f = frame(time, level, phase);
            for sector in 0..24 {
                let (sin, cos) = (sector as f32 / 24.0 * TAU).sin_cos();
                let best = (30..52).map(|r| {
                    let at = |v: f32| (SIZE as f32 / 2.0 + v * r as f32) as usize;
                    let p = channels(f[at(sin) * SIZE + at(cos)]);
                    let shown = luminance([0, 1, 2].map(|i| (p[i] as f32 + desk * (255 - p[3]) as f32) / 255.0));
                    let back = luminance([desk; 3]);
                    (shown.max(back) + 0.05) / (shown.min(back) + 0.05)
                });
                let best = best.fold(0.0, f32::max);
                assert!(best >= 3.0, "桌面 {desk} {phase:?} 方向 {sector}：{best}");
            }
        }
    }
}

/// 辨識中的光環會轉動，而且不受音量影響
#[test]
fn transcribing_shows_a_turning_ring() {
    let ring = frame(5.0, 0.0, Phase::Transcribing(1.0));
    assert_ne!(ring, frame(5.2, 0.0, Phase::Transcribing(1.2)));
    assert_eq!(ring, frame(5.0, 1.0, Phase::Transcribing(1.0)));
    assert_ne!(ring, frame(5.0, 0.0, Phase::Listening));
}

/// 從聆聽換成辨識時，第一格要和前一格相同，不能跳一下
#[test]
fn transcribing_starts_from_the_listening_picture() {
    assert_eq!(frame(2.0, 0.6, Phase::Listening), frame(2.0, 0.6, Phase::Transcribing(0.0)));
}
