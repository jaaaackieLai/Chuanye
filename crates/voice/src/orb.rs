//! 聆聽窗的畫面：會呼吸的光球，以及訊息的深色膠囊。純函式，不碰視窗。
use std::f32::consts::{PI, TAU};

/// 目前要畫哪一種畫面
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// 正在錄音：光球隨音量變大、變亮
    Listening,
    /// 正在辨識：光球裡有轉動的光環。值是進入這個階段後的秒數
    Transcribing(f32),
    /// 一行文字，只畫底色
    Message,
}

/// 光球畫面的邊長（96 DPI），包含外面的光暈
pub const SIZE: usize = 132;

type Color = [f32; 3];

/// 光球的半徑（96 DPI），以及最大聲時增加多少
const RADIUS: f32 = 39.0;
const GROW: f32 = 7.0;
/// 光暈在這個距離以前淡到 0（光球半徑的倍數）。最大的光球乘上它，剛好在 SIZE 裡面
const GLOW_END: f32 = 1.42;
/// 光球的底色與訊息的底色（RGB，0～1）
const BASE: Color = [0.027, 0.082, 0.157];
const CAPSULE: Color = [0.114, 0.137, 0.169];
/// 聆聽變成辨識需要的秒數
const MORPH: f32 = 0.4;

/// 四團光：青、藍、金、天藍，平均分布在圓周上
const LOBES: [Color; 4] = [[0.12, 0.84, 0.78], [0.17, 0.42, 1.0], [1.0, 0.71, 0.18], [0.25, 0.71, 1.0]];

struct Lobe {
    x: f32,
    y: f32,
    radius: f32,
}

/// `size` 是像素，`scale` 是 DPI 倍率，`time` 是秒，`level` 是 0～1 的音量。
/// 回傳由上而下的像素，格式是預乘 alpha 的 BGRA（0xAARRGGBB）
pub fn render(size: (usize, usize), scale: f32, time: f32, level: f32, phase: Phase) -> Vec<u32> {
    let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
    match phase {
        Phase::Listening => orb(size, scale, time, level, 0.0),
        Phase::Transcribing(t) => {
            let k = smooth(0.0, MORPH, t);
            orb(size, scale, time, level * (1.0 - k), k)
        }
        Phase::Message => capsule(size, scale),
    }
}

/// `ring`：0 是聆聽，1 是辨識
fn orb((w, h): (usize, usize), scale: f32, time: f32, level: f32, ring: f32) -> Vec<u32> {
    let radius = (RADIUS + GROW * level) * (1.0 - 0.14 * ring) * scale;
    let lobes: [Lobe; 4] = std::array::from_fn(|i| {
        let start = i as f32 * PI / 2.0;
        let angle = start + time * 0.8 + 0.35 * (time * 0.9 + start * 1.7).sin();
        let far = 0.46 + 0.09 * (time * 1.3 + start * 2.0).sin() + 0.06 * level;
        let radius = (0.25 + 0.27 * level + 0.04 * (time * 2.1 + start).sin()) * (1.0 - 0.35 * ring);
        Lobe { x: angle.cos() * far, y: angle.sin() * far, radius }
    });
    let turn = time * 4.2;
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            // 光球半徑是 1 的座標
            let (dx, dy) = ((x as f32 + 0.5 - w as f32 / 2.0) / radius, (y as f32 + 0.5 - h as f32 / 2.0) / radius);
            let r = dx.hypot(dy);
            let cover = ((1.0 - r) * radius + 0.5).clamp(0.0, 1.0);
            let glow = if cover < 1.0 && r < GLOW_END { glow(&lobes, dx, dy, r, level) } else { ([0.0; 3], 0.0) };
            let body = if cover > 0.0 { inside(&lobes, dx, dy, r, ring, turn) } else { [0.0; 3] };
            out.push(pack(std::array::from_fn(|c| body[c] * cover + glow.0[c] * glow.1 * (1.0 - cover)), cover + glow.1 * (1.0 - cover)));
        }
    }
    out
}

/// 光球裡面的顏色。各團光用濾色混合：重疊處變亮，但不會超出範圍
fn inside(lobes: &[Lobe; 4], dx: f32, dy: f32, r: f32, ring: f32, turn: f32) -> Color {
    let mut color = BASE.map(|v| v * (1.5 - 0.7 * r));
    let bend = 1.0 + 0.35 * r * r;                           // 越靠近邊緣壓縮越多，看起來像球面
    for (lobe, tint) in lobes.iter().zip(LOBES) {
        let d = (dx * bend - lobe.x).powi(2) + (dy * bend - lobe.y).powi(2);
        screen(&mut color, tint, fall(d / (lobe.radius * lobe.radius) * 1.15) * 0.92 * (1.0 - 0.8 * ring));
    }
    if ring > 0.0 {
        let band = fall(((r - 0.70) / 0.095).powi(2));
        if band > 0.004 {
            // 0 是尾巴，1 是頭。尾巴青色、漸漸變淡；頭是白色，最前端用很短的漸層收圓
            let along = (dy.atan2(dx) - turn).rem_euclid(TAU) / TAU;
            let white = along.powi(12);
            let strength = along * along * smooth(1.0, 0.965, along);
            screen(&mut color, LOBES[0].map(|v| v + (1.0 - v) * white), band * strength * ring);
        }
    }
    // 邊緣的亮線讓光球在深色桌面上也有輪廓；上方的反光讓它看起來是玻璃
    let rim = r.min(1.0).powi(18) * 0.72;
    let shine = fall((dx / 0.42).powi(2) + ((dy + 0.72) / 0.13).powi(2)) * 0.34;
    screen(&mut color, [0.82, 0.93, 1.0], rim);
    screen(&mut color, [1.0; 3], shine);
    color
}

/// 光球外面的光暈：（顏色, 濃度）。顏色取自同方向的光
fn glow(lobes: &[Lobe; 4], dx: f32, dy: f32, r: f32, level: f32) -> (Color, f32) {
    let r = r.max(1.0);
    let alpha = fall((r - 1.0) * 7.5) * (0.20 + 0.45 * level) * (1.0 - smooth(1.2, GLOW_END, r));
    let (mut color, mut sum) = ([0.0; 3], 1e-6);
    for (lobe, tint) in lobes.iter().zip(LOBES) {
        let k = fall(2.2 * ((dx / r - lobe.x * 1.7).powi(2) + (dy / r - lobe.y * 1.7).powi(2)));
        sum += k;
        for (c, t) in color.iter_mut().zip(tint) {
            *c += t * k;
        }
    }
    (color.map(|c| c / sum), alpha)
}

/// 訊息的膠囊：深色底加上一圈較亮的邊線
fn capsule((w, h): (usize, usize), scale: f32) -> Vec<u32> {
    let r = h as f32 / 2.0;
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5 - r);
            let dx = px - px.clamp(r, (w as f32 - r).max(r));
            let inside = r - dx.hypot(py);                   // 到邊緣的距離，外面是負的
            let alpha = (inside + 0.5).clamp(0.0, 1.0) * 0.96;
            let edge = 0.24 * (1.5 - inside / scale).clamp(0.0, 1.0);
            out.push(pack(CAPSULE.map(|v| (v + (1.0 - v) * edge) * alpha), alpha));
        }
    }
    out
}

/// 預乘的顏色（RGB）與 alpha 組成一個像素
fn pack(color: Color, alpha: f32) -> u32 {
    let to = |v: f32| (v * 255.0 + 0.5) as u32;
    let a = to(alpha.min(1.0));
    let [r, g, b] = color.map(|v| to(v).min(a));
    a << 24 | r << 16 | g << 8 | b
}

fn screen(dst: &mut Color, color: Color, k: f32) {
    for (d, c) in dst.iter_mut().zip(color) {
        *d += c * k * (1.0 - *d);
    }
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let k = ((x - from) / (to - from)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// 接近 exp(-x)，但只用乘法。每個像素要算十次，`exp` 太慢
fn fall(x: f32) -> f32 {
    let mut k = (1.0 - x / 64.0).max(0.0);
    for _ in 0..6 {
        k *= k;
    }
    k
}
