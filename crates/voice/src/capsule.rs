//! 聆聽窗的畫面：深色的膠囊。聆聽時裡面是音柱，辨識時是「辨識中」，出問題時是訊息。
//! 出現時是一個圓點從工作區底部升上來再展開，收起時縮回圓點沉下去。純函式，不碰視窗。
use std::f32::consts::PI;

/// 目前要畫哪一種內容
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// 正在錄音：音柱跟著音量起伏
    Listening,
    /// 正在辨識：「辨識中」，上面有一道亮光掃過
    Transcribing,
    /// 一行訊息
    Message,
}

/// 尺寸都是 96 DPI 的像素。膠囊的高度、聆聽時的寬度，以及圓點的直徑
pub const HEIGHT: f32 = 44.0;
pub const LISTEN_WIDTH: f32 = 104.0;
pub const DOT: f32 = 10.0;
/// 停好時，膠囊中心離工作區底部的高度：下緣離底部 48
pub const REST: f32 = 48.0 + HEIGHT / 2.0;
/// 畫面在膠囊四周留給陰影的寬度
pub const PAD: f32 = 18.0;
/// 文字左右各留的寬度
const TEXT_MARGIN: f32 = 22.0;

/// 13 根音柱：寬 2、間距 3、最高 24
const BARS: usize = 13;
const BAR_WIDTH: f32 = 2.0;
const BAR_PITCH: f32 = 5.0;
const BAR_GROW: f32 = 22.0;

/// 底色（RGB，0～1）與不透明度；邊緣混入白色的比例，圓點的邊緣更亮
const FILL: [f32; 3] = [0.071, 0.078, 0.094];
const FILL_ALPHA: f32 = 0.94;
const EDGE: f32 = 0.24;
const DOT_EDGE: f32 = 0.30;
/// 陰影：不透明度、往下的位移、淡掉的距離
const SHADOW: f32 = 0.30;
const SHADOW_DROP: f32 = 4.0;
const SHADOW_SPREAD: f32 = 7.0;
/// 「辨識中」平時的亮度，以及亮光掃過一次的秒數和寬度
const DIM: f32 = 0.45;
const SHINE_PERIOD: f32 = 1.4;
const SHINE_HALF: f32 = 28.0;

/// 圓點升到定位的秒數；收起時先縮成圓點，再花 SINK 秒沉下去
const RISE: f32 = 0.2;
const SHRINK: f32 = 0.18;
const SINK: f32 = 0.2;
/// 彈簧：寬高與上下的剛性、阻尼比。阻尼比小於 1，會稍微超過一點再回來
const SIZE_SPRING: (f32, f32) = (320.0, 0.78);
const LIFT_SPRING: (f32, f32) = (260.0, 0.72);
/// 內容淡入淡出、音量變大、變小的時間常數（秒）
const FADE: f32 = 0.07;
const LOUDER: f32 = 0.05;
const QUIETER: f32 = 0.20;
const BAR_UP: f32 = 0.04;
const BAR_DOWN: f32 = 0.12;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Stage {
    /// 沒有顯示
    #[default]
    Gone,
    /// 圓點升上來；值是出現後的秒數
    Rising(f32),
    Shown,
    /// 縮成圓點再沉下去；值是開始收起後的秒數
    Leaving(f32),
}

/// 膠囊的形狀與位置，一格一格往目標移動
#[derive(Clone, Debug, Default)]
pub struct Motion {
    pub width: f32,
    pub height: f32,
    /// 膠囊中心離工作區底部的高度。小於 -DOT / 2 時完全在工作區外面
    pub lift: f32,
    /// 寬、高、上下的速度
    speed: [f32; 3],
    bars: [f32; BARS],
    /// 聆聽、辨識、訊息內容的不透明度
    fade: [f32; 3],
    level: f32,
    /// 出現後與進入目前階段後的秒數
    clock: f32,
    phase_clock: f32,
    phase: Option<Phase>,
    /// 辨識或訊息文字的寬度
    text_width: f32,
    stage: Stage,
}

impl Motion {
    /// 換成 `phase`；還沒顯示時從工作區底部升上來。`text_width` 是文字的寬度，聆聽時不用
    pub fn show(&mut self, phase: Phase, text_width: f32) {
        if self.stage == Stage::Gone {
            *self = Motion { width: DOT, height: DOT, lift: -DOT / 2.0, stage: Stage::Rising(0.0), ..Motion::default() };
        } else if let Stage::Leaving(_) = self.stage {
            self.stage = Stage::Shown;
        }
        if self.phase != Some(phase) {
            self.phase_clock = 0.0;
        }
        (self.phase, self.text_width) = (Some(phase), text_width);
    }

    /// 還在畫面上，或正在出現、收起
    pub fn active(&self) -> bool {
        self.stage != Stage::Gone
    }

    /// 縮成圓點沉下去；`step` 回傳 false 時才完全消失
    pub fn hide(&mut self) {
        if matches!(self.stage, Stage::Rising(_) | Stage::Shown) {
            self.stage = Stage::Leaving(0.0);
        }
    }

    /// 往下一格走 `dt` 秒；`level` 是 0～1 的音量，`animate` 是系統是否開著動畫。回傳 false 表示已經消失
    pub fn step(&mut self, dt: f32, level: f32, animate: bool) -> bool {
        let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        self.stage = match self.stage {
            Stage::Gone => return false,
            Stage::Rising(t) if !animate || t + dt >= RISE => Stage::Shown,
            Stage::Rising(t) => Stage::Rising(t + dt),
            Stage::Leaving(_) if !animate => Stage::Gone,
            Stage::Leaving(t) if t + dt >= SHRINK + SINK => Stage::Gone,
            Stage::Leaving(t) => Stage::Leaving(t + dt),
            Stage::Shown => Stage::Shown,
        };
        if self.stage == Stage::Gone {
            (self.width, self.height, self.lift) = (DOT, DOT, -(DOT / 2.0 + 1.0));
            return false;
        }
        (self.clock, self.phase_clock) = (self.clock + dt, self.phase_clock + dt);
        let open = self.stage == Stage::Shown;
        let phase = if open { self.phase } else { None };
        let (width, height) = match phase {
            None => (DOT, DOT),
            Some(Phase::Listening) => (LISTEN_WIDTH, HEIGHT),
            Some(_) => (self.text_width + TEXT_MARGIN * 2.0, HEIGHT),
        };
        let heard = if phase == Some(Phase::Listening) { level } else { 0.0 };
        self.level += (heard - self.level) * ease(dt, if heard > self.level { LOUDER } else { QUIETER });
        for (i, bar) in self.bars.iter_mut().enumerate() {
            let goal = bar_goal(i, self.clock, self.level);
            *bar += (goal - *bar) * ease(dt, if goal > *bar { BAR_UP } else { BAR_DOWN });
        }
        for (i, f) in self.fade.iter_mut().enumerate() {
            let goal = if phase.map(|p| p as usize) == Some(i) { 1.0 } else { 0.0 };
            *f = if animate { *f + (goal - *f) * ease(dt, FADE) } else { goal };
        }
        if !animate {
            (self.width, self.height, self.lift, self.speed) = (width, height, REST, [0.0; 3]);
            return true;
        }
        spring(&mut self.width, &mut self.speed[0], width, SIZE_SPRING, dt);
        spring(&mut self.height, &mut self.speed[1], height, SIZE_SPRING, dt);
        match self.stage {
            // 先加速往下，像沉下去一樣
            Stage::Leaving(t) if t > SHRINK => {
                let k = (t - SHRINK) / SINK;
                let drop = REST + DOT / 2.0 + 1.0;           // 停在工作區底部以下 1 像素
                (self.lift, self.speed[2]) = (REST - drop * k * k, -2.0 * drop * k / SINK);
            }
            _ => spring(&mut self.lift, &mut self.speed[2], REST, LIFT_SPRING, dt),
        }
        true
    }
}

/// 第 i 根音柱的目標高度（0～1）：中間高、兩邊低，各自起伏
fn bar_goal(i: usize, clock: f32, level: f32) -> f32 {
    let u = (i as f32 - (BARS - 1) as f32 / 2.0) / ((BARS - 1) as f32 / 2.0);
    let profile = 0.35 + 0.65 * (u * PI / 2.0).cos();
    level * profile * (0.5 + 0.5 * (clock * (6.3 + i as f32 * 1.37) + i as f32 * 2.7).sin())
}

/// 一階平滑在 dt 秒內走完的比例
fn ease(dt: f32, time: f32) -> f32 {
    1.0 - (-dt / time).exp()
}

/// 彈簧往目標走 dt 秒。分四小步，畫面更新慢時也不會發散
fn spring(value: &mut f32, speed: &mut f32, goal: f32, (k, zeta): (f32, f32), dt: f32) {
    let h = dt / 4.0;
    for _ in 0..4 {
        *speed += (k * (goal - *value) - 2.0 * zeta * k.sqrt() * *speed) * h;
        *value += *speed * h;
    }
}

/// 一行文字的覆蓋率（0～255），大小是畫面的像素
pub struct Text<'a> {
    pub size: (usize, usize),
    pub cover: &'a [u8],
}

/// 畫一格。`size` 是畫面的像素，`scale` 是 DPI 倍率，`center` 是膠囊中心在畫面中的位置（像素）。
/// `texts` 是「辨識中」和訊息的文字，置中畫在膠囊上。回傳由上而下的像素，格式是預乘 alpha 的 BGRA（0xAARRGGBB）
pub fn render(m: &Motion, scale: f32, (w, h): (usize, usize), (cx, cy): (f32, f32), texts: [Option<Text>; 2]) -> Vec<u32> {
    let (half_w, radius) = (m.width.max(DOT) * scale / 2.0, m.height.max(DOT) * scale / 2.0);
    let reach = (half_w - radius).max(0.0);
    let dot = ((30.0 - m.height) / 20.0).clamp(0.0, 1.0);
    let edge = EDGE + DOT_EDGE * dot;
    let bars: [(f32, f32); BARS] = std::array::from_fn(|i| {
        let x = cx + (i as f32 - (BARS - 1) as f32 / 2.0) * BAR_PITCH * scale;
        (x, ((BAR_WIDTH + BAR_GROW * m.bars[i]) * scale / 2.0 - BAR_WIDTH * scale / 2.0).max(0.0))
    });
    let shine = |x: f32, left: f32, width: f32| {
        let at = left - 30.0 * scale + (m.phase_clock / SHINE_PERIOD).fract() * (width + 60.0 * scale);
        DIM + (1.0 - DIM) * (1.0 - (x - at).abs() / (SHINE_HALF * scale)).max(0.0)
    };
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            // 到膠囊邊緣的距離，裡面是負的
            let dist = |dy: f32| ((px - cx).abs() - reach).max(0.0).hypot(py - dy - cy) - radius;
            let d = dist(0.0);
            let shade = SHADOW * {
                let s = dist(SHADOW_DROP * scale).max(0.0) / (SHADOW_SPREAD * scale);
                (-s * s).exp()
            };
            let cover = (0.5 - d).clamp(0.0, 1.0);
            let alpha = cover * FILL_ALPHA;
            let inside = -d;
            let k = edge * (1.5 - inside / scale).clamp(0.0, 1.0);
            let mut color = FILL.map(|v| (v + (1.0 - v) * k) * alpha);
            let mut a = alpha + shade * (1.0 - alpha);
            // 內容只畫在膠囊裡面，白色
            let clip = (inside - scale + 0.5).clamp(0.0, 1.0);
            if clip > 0.0 {
                let mut ink = 0.0f32;
                if m.fade[0] > 0.0 {
                    for &(bx, reach) in &bars {
                        let d = (px - bx).abs().hypot(((py - cy).abs() - reach).max(0.0)) - BAR_WIDTH * scale / 2.0;
                        ink = ink.max((0.5 - d).clamp(0.0, 1.0) * m.fade[0]);
                    }
                }
                for (i, text) in texts.iter().enumerate() {
                    let Some(Text { size: (tw, th), cover }) = text else { continue };
                    let fade = m.fade[i + 1];
                    let (left, top) = ((cx - *tw as f32 / 2.0).round(), (cy - *th as f32 / 2.0).round());
                    let (tx, ty) = (x as f32 - left, y as f32 - top);
                    if fade > 0.0 && tx >= 0.0 && ty >= 0.0 && (tx as usize) < *tw && (ty as usize) < *th {
                        let c = cover[ty as usize * tw + tx as usize] as f32 / 255.0;
                        let bright = if i == 0 { shine(px, left, *tw as f32) } else { 1.0 };
                        ink = ink.max(c * bright * fade);
                    }
                }
                let ink = ink * clip;
                color = color.map(|c| ink + c * (1.0 - ink));
                a = ink + a * (1.0 - ink);
            }
            out.push(pack(color, a));
        }
    }
    out
}

/// 預乘的顏色（RGB）與 alpha 組成一個像素
fn pack(color: [f32; 3], alpha: f32) -> u32 {
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let a = to(alpha);
    let [r, g, b] = color.map(|v| to(v).min(a));
    a << 24 | r << 16 | g << 8 | b
}
