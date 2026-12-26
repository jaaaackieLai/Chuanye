//! 英文補字的評測：encomp english.bin [舊版門檻] < 英文文字（每行一段）
//! 對每個單字逐一加上字母，統計顯示的比例、正確率、省下的按鍵與延遲。
use engine::{CONTEXT, EnglishModel};
use std::{env, io, path::Path, process::ExitCode, time::Instant};

fn main() -> ExitCode {
    let Some(model) = env::args().nth(1).and_then(|p| EnglishModel::load(Path::new(&p))) else { return ExitCode::FAILURE };
    let threshold = env::args().nth(2).map(|s| tools::number::<f32>(&s));
    let (mut keys, mut shown, mut right, mut saved) = (0, 0, 0, 0);
    let mut prefixes = [[0usize; 4]; 3];
    let mut times = Vec::new();
    for l in io::stdin().lines().map_while(Result::ok) {
        let mut at = 0;
        for word in l.split_inclusive(' ') {
            let start = at;
            at += word.len();
            let word = word.trim_end();
            keys += word.len() + 1;
            if !word.is_ascii() {
                continue;
            }
            let mut done = false;
            for k in 1..=word.len() {
                let end = start + k;
                let from = l.ceil_char_boundary(end.saturating_sub(CONTEXT));
                let t = Instant::now();
                let before = &l[from..end];
                let best = match threshold {
                    Some(min) => model.best(before).filter(|b| b.1 >= min).map(|b| b.0),
                    None => model.suggest(before),
                };
                times.push(t.elapsed().as_secs_f32() * 1000.0);
                // 與字首評測相同，只計入五個字母以上的完整英文字。
                if let Some([words, offered, first, listed]) = prefixes.get_mut(k - 1) {
                    let target = word.trim_end_matches(['.', ',', ';', '!', '?']);
                    if target.len() >= 5 && target.bytes().all(|b| b.is_ascii_alphabetic()) {
                        *words += 1;
                        if let Some(c) = &best {
                            *offered += 1;
                            *first += c.rest.eq_ignore_ascii_case(&target[k..]) as usize;
                            *listed += c.suffixes().take(3).any(|s| s.eq_ignore_ascii_case(&target[k..])) as usize;
                        }
                    }
                }
                let Some(c) = best.filter(|_| !done) else { continue };
                shown += 1;
                if tools::completes(&c.rest, &word[k..]) {
                    right += 1;
                    saved += c.rest.len() - 1;               // 按 Tab 也算一次
                    done = true;
                }
            }
        }
    }
    if times.is_empty() {
        return ExitCode::FAILURE;
    }
    times.sort_by(f32::total_cmp);
    let pct = |a: usize, b: usize| 100.0 * a as f32 / b.max(1) as f32;
    let p = |q: f32| times[((times.len() - 1) as f32 * q) as usize];
    println!("{keys} 次按鍵，顯示 {:.1}%，正確 {:.1}%，省下 {:.1}%", pct(shown, keys), pct(right, shown), pct(saved, keys));
    for (k, [words, offered, first, listed]) in (1..).zip(prefixes) {
        if words > 0 {
            println!("字首 {k}（{words} 個單字）顯示 {offered} 次，第一名 {first} 次（{:.2}%），前三名 {listed} 次（{:.2}%）", pct(first, words), pct(listed, words));
        }
    }
    println!("延遲（毫秒）：中位數 {:.3}，p95 {:.3}，最慢 {:.3}", p(0.5), p(0.95), p(1.0));
    ExitCode::SUCCESS
}
