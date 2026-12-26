//! 畫圖的工具：反鋸齒的圓角矩形、文字、logo 的水流。都先畫在點陣圖上，再一次放到畫面，所以不會閃爍
use crate::theme::swap;
pub use common::gdi::mix;
use common::gdi::Canvas;
use windows::{
    Win32::{
        Foundation::{COLORREF, POINT, RECT},
        Graphics::Gdi::*,
    },
    core::Result,
};

/// logo 由 scripts/make_icon.py 產生。直接讀取它的水流，所以改了 logo，側欄也會跟著改
const LOGO: &str = include_str!("../../../docs/logo.svg");
const LOGO_SIZE: f32 = 512.0;
/// 水流先放大這麼多倍再縮小，邊緣才會平滑
const FINE: i32 = 4;

/// 左、上、右、下
pub type Area = [i32; 4];

pub struct Surface {
    canvas: Canvas,
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Result<Surface> {
        Ok(Surface { canvas: Canvas::new(w.max(1), h.max(1))? })
    }

    pub fn clear(&mut self, color: u32) {
        self.canvas.pixels().fill(color);
    }

    /// 圓角矩形，`alpha` 是 0～1
    pub fn round(&mut self, area: Area, radius: f32, color: u32, alpha: f32) {
        self.shape(area, radius, color, alpha, None);
    }

    /// `hole` 是中間不畫的圓角矩形
    fn shape(&mut self, area: Area, radius: f32, color: u32, alpha: f32, hole: Option<(Area, f32)>) {
        let (w, h) = self.canvas.size;
        let pixels = self.canvas.pixels();
        for y in area[1].max(0)..area[3].min(h) {
            for x in area[0].max(0)..area[2].min(w) {
                let cut = hole.map_or(0.0, |(area, radius)| cover(area, radius, x, y));
                let p = &mut pixels[(y * w + x) as usize];
                *p = mix(*p, color, (cover(area, radius, x, y) - cut).max(0.0) * alpha);
            }
        }
    }

    /// 有外框的圓角矩形
    pub fn frame(&mut self, [l, t, r, b]: Area, radius: f32, width: i32, edge: u32, fill: u32) {
        self.round([l, t, r, b], radius, edge, 1.0);
        self.round([l + width, t + width, r - width, b - width], radius - width as f32, fill, 1.0);
    }

    /// 只有框線，不蓋掉裡面
    pub fn outline(&mut self, area: Area, radius: f32, width: i32, color: u32) {
        let inside = |v: Area, d: i32| [v[0] + d, v[1] + d, v[2] - d, v[3] - d];
        self.shape(area, radius, color, 1.0, Some((inside(area, width), radius - width as f32)));
    }

    pub fn text(&mut self, font: HFONT, color: u32, [left, top, right, bottom]: Area, text: &str, align: DRAW_TEXT_FORMAT) {
        let mut text: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT { left, top, right, bottom };
        // SAFETY: 字型由呼叫者保管，畫完就換下
        unsafe {
            let old = SelectObject(self.canvas.dc, font.into());
            SetTextColor(self.canvas.dc, COLORREF(swap(color)));
            SetBkMode(self.canvas.dc, TRANSPARENT);
            DrawTextW(self.canvas.dc, &mut text, &mut rect, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            SelectObject(self.canvas.dc, old);
        }
    }

    pub fn text_width(&self, font: HFONT, text: &str) -> i32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = Default::default();
        // SAFETY: 同 text()
        unsafe {
            let old = SelectObject(self.canvas.dc, font.into());
            _ = GetTextExtentPoint32W(self.canvas.dc, &text, &mut size);
            SelectObject(self.canvas.dc, old);
        }
        size.cx
    }

    /// 把 `from` 的一塊複製過來，左上角是 `from` 的（x, y）
    pub fn copy(&mut self, from: &Surface, x: i32, y: i32) {
        let (w, h) = self.canvas.size;
        // SAFETY: 兩個 DC 都有效；超出 from 的部分不會畫
        unsafe { _ = BitBlt(self.canvas.dc, 0, 0, w, h, Some(from.canvas.dc), x, y, SRCCOPY) };
    }

    /// 放到畫面上
    pub fn present(&self, dc: HDC, x: i32, y: i32) {
        let (w, h) = self.canvas.size;
        // SAFETY: dc 由呼叫者保證有效
        unsafe { _ = BitBlt(dc, x, y, w, h, Some(self.canvas.dc), 0, 0, SRCCOPY) };
    }
}

/// 圓角矩形蓋住這個像素的比例
fn cover([l, t, r, b]: Area, radius: f32, x: i32, y: i32) -> f32 {
    let (half_w, half_h) = ((r - l) as f32 / 2.0, (b - t) as f32 / 2.0);
    let radius = radius.min(half_w).min(half_h).max(0.0);
    let dx = (x as f32 + 0.5 - l as f32 - half_w).abs() - half_w + radius;
    let dy = (y as f32 + 0.5 - t as f32 - half_h).abs() - half_h + radius;
    // 到邊緣的距離，裡面是負的
    let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
    (0.5 - d).clamp(0.0, 1.0)
}

/// 側欄：由上到下的漸層，加上靠在底部的水流。`art` 是水流的（左緣, 邊長）
pub fn rail(w: i32, h: i32, top: u32, bottom: u32, art: Option<(i32, i32)>) -> Result<Surface> {
    let mut big = Canvas::new(w * FINE, h * FINE)?;
    for (y, row) in big.pixels().chunks_mut((w * FINE) as usize).enumerate() {
        row.fill(mix(top, bottom, y as f32 / (h * FINE) as f32));
    }
    if let Some((left, side)) = art {
        let k = (side * FINE) as f32 / LOGO_SIZE;
        for (color, points) in streams() {
            let points: Vec<POINT> = points.iter().map(|(x, y)| POINT { x: (left * FINE) + (x * k) as i32, y: (h - side) * FINE + (y * k) as i32 }).collect();
            // SAFETY: 畫筆與筆刷在換下之後才刪除
            unsafe {
                let brush = CreateSolidBrush(COLORREF(swap(color)));
                let old = (SelectObject(big.dc, brush.into()), SelectObject(big.dc, GetStockObject(NULL_PEN)));
                _ = Polygon(big.dc, &points);
                SelectObject(big.dc, old.0);
                SelectObject(big.dc, old.1);
                _ = DeleteObject(brush.into());
            }
        }
    }
    let mut small = Surface::new(w, h)?;
    let (n, wide) = (FINE as usize, (w * FINE) as usize);
    let source = big.pixels();
    for (i, p) in small.canvas.pixels().iter_mut().enumerate() {
        let (x, y) = (i % w as usize * n, i / w as usize * n);
        let average = |shift: u32| (0..n * n).map(|j| source[(y + j / n) * wide + x + j % n] >> shift & 0xFF).sum::<u32>() / (n * n) as u32;
        *p = average(16) << 16 | average(8) << 8 | average(0);
    }
    Ok(small)
}

/// logo.svg 的每一塊：（顏色, 頂點）。頂點的範圍是 0～512，有些會超出
fn streams() -> impl Iterator<Item = (u32, Vec<(f32, f32)>)> {
    LOGO.split("<path fill=\"#").skip(1).filter_map(|path| {
        let color = u32::from_str_radix(path.get(..6)?, 16).ok()?;
        let points = path.split_once("d=\"M")?.1.split_once('Z')?.0;
        let points = points.split('L').filter_map(|p| p.split_once(' ')).filter_map(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
        Some((color, points.collect()))
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    /// make_icon.py 改變輸出格式時，側欄會少掉水流，這裡先發現
    #[test]
    fn logo_has_three_streams_in_four_shades() {
        let all: Vec<_> = streams().collect();
        assert_eq!(all.len(), 12);
        assert!(all.iter().all(|(_, points)| points.len() > 50));
    }

    #[test]
    fn colors_mix_from_one_to_the_other() {
        assert_eq!((mix(0x102030, 0xF0E0D0, 0.0), mix(0x102030, 0xF0E0D0, 1.0)), (0x102030, 0xF0E0D0));
        assert_eq!(mix(0x000000, 0xFF8000, 0.5), 0x804000);
    }

    #[test]
    fn round_corners_stay_transparent() {
        let mut s = Surface::new(20, 20).unwrap();
        s.clear(0xFFFFFF);
        s.round([0, 0, 20, 20], 8.0, 0x000000, 1.0);
        let p = s.canvas.pixels();
        assert_eq!((p[0] & 0xFFFFFF, p[10 * 20 + 10] & 0xFFFFFF, p[10] & 0xFFFFFF), (0xFFFFFF, 0, 0));
    }
}
