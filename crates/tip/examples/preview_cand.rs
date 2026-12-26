//! 候選窗與補字窗預覽：深淺色 × 三種字級，把真實的 CandWindow 畫成 BMP（不需安裝輸入法）。
//! cargo run -p tip --example preview_cand -- <輸出資料夾>
#[path = "../src/candwin.rs"]
#[allow(dead_code)]
mod candwin;

use candwin::{CandItem, CandView, CandWindow};
use common::gdi::Canvas;
use std::{fs, io, path::Path};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::DwmFlush,
    Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

const PW_RENDERFULLCONTENT: u32 = 2;

fn shot(h: HWND, path: &Path) -> io::Result<()> {
    let mut r = RECT::default();
    // SAFETY: h 是這個執行緒的視窗
    unsafe { GetClientRect(h, &mut r)? };
    let (w, n) = (r.right, r.bottom);
    let mut canvas = Canvas::new(w, n)?;
    // SAFETY: 同上
    unsafe { _ = PrintWindow(h, canvas.dc, PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT)) };
    let pixels = canvas.pixels();
    let mut out = b"BM".to_vec();
    // 高度是負的，表示由上而下
    for v in [54 + 4 * pixels.len() as u32, 0, 54, 40, w as u32, -n as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(pixels.iter().flat_map(|p| p.to_le_bytes()));
    println!("{} {w}x{n}", path.display());
    fs::write(path, out)
}

fn view(reading: &str, items: &str, learned: Option<usize>, sel: usize, pages: usize) -> CandView {
    let items: Vec<_> = items.split(' ').enumerate().map(|(i, t)| CandItem { text: t.into(), learned: learned == Some(i) }).collect();
    CandView { reading: reading.into(), rows: if items.len() > 9 { 9 } else { items.len() }, items, sel, pages, ..Default::default() }
}

fn main() -> io::Result<()> {
    let dir = std::env::args_os().nth(1).ok_or_else(|| io::Error::other("用法：preview_cand <輸出資料夾>"))?;
    // SAFETY: 還沒有建立視窗
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };
    let views = [
        view("ㄊㄚ", "他 她 它 牠 祂 塌 踏 趿", Some(1), 0, 2),
        view("ㄕˋ ㄐㄧㄝˋ", "世界 視界 事 是 市 式 試 室", None, 1, 9),
        view("ㄈㄛˊ", "佛 坲", None, 0, 1),
        view("ㄕˋ", "世界 視界 事 是 市 式 試 室 視 勢 士 適 示 氏 侍 釋 飾 逝 嗜 誓 拭 恃 噬 仕 柿 軾 弒 諡 舐 蒔 筮 豉 奭 貰 螫 澨 襫 睗 忕 眂", Some(20), 20, 5),
        CandView { hints: vec!["row".into()], ..Default::default() },
        CandView { hints: vec!["mmunication".into()], ..Default::default() },
        CandView { hints: vec!["tomorrow".into(), "tonight".into(), "then".into()], ..Default::default() },
    ];
    for dark in [false, true] {
        for pt in [14, 16, 22] {
            let win = CandWindow::new(|_| {});
            for (i, v) in views.iter().enumerate() {
                win.show(HWND::default(), RECT { left: 200, top: 200, right: 202, bottom: 224 }, CandView { dark: Some(dark), ..v.clone() }, pt);
                for _ in 0..8 {
                    // SAFETY: 標準訊息迴圈；DwmFlush 等合成器真的畫完
                    unsafe {
                        let mut m = MSG::default();
                        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                            DispatchMessageW(&m);
                        }
                        _ = DwmFlush();
                    }
                }
                shot(win.hwnd(), &Path::new(&dir).join(format!("{}_{pt}_{i}.bmp", if dark { "dark" } else { "light" })))?;
            }
        }
    }
    Ok(())
}
