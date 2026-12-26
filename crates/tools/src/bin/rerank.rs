//! 逐音節模擬打字，比較有沒有重排的結果。
//! rerank model.bin rerank.bin [time] file...   每行「文字<TAB>音節-音節[<TAB>前文]」
//! 有 time 時只用一個執行緒，量測重排的時間。環境變數 W 可覆寫重排模型的權重，DUMP 會列出不同的句子
use engine::{Cache, Decoder, Editor, Model, RerankModel, Syl};
use std::{env, fs, path::Path, process::ExitCode, time::Instant};
use tools::{Kind, aligned, kind, number, parallel, string};

struct Item {
    text: Vec<char>,
    syls: Vec<Syl>,
    before: String,
}

/// 沒有重排、有重排
#[derive(Default)]
struct Stat {
    sentences: usize,
    chars: usize,
    perfect: [usize; 2],
    errors: [usize; 2],
    /// 已顯示的字被改掉；原本是對的，被改成錯的
    flips: [usize; 2],
    bad: [usize; 2],
    fixed: usize,
    broken: usize,
    us: Vec<f64>,
}

/// 他／她與異體字不算錯
fn same(a: char, b: char) -> bool {
    a == b || kind(a, b) != Kind::Real
}

fn parse(l: &str) -> Option<Item> {
    let mut f = l.split('\t');
    let (text, syls) = aligned(f.next()?, f.next()?)?;
    Some(Item { text, syls, before: f.next().unwrap_or("").into() })
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, model, rerank, files @ ..] = &args[..] else {
        println!("usage: rerank model.bin rerank.bin [time] file...");
        return ExitCode::FAILURE;
    };
    let (Some(model), Some(mut rerank)) = (Model::load(Path::new(model)), RerankModel::load_legacy(Path::new(rerank))) else {
        println!("model load failed");
        return ExitCode::FAILURE;
    };
    if let Ok(w) = env::var("W") {
        rerank.weight = number(&w);
    }
    let dump = env::var_os("DUMP").is_some();
    let time = files.first().is_some_and(|f| f == "time");
    let dec = Decoder { model: &model, user: None };
    let sentence = |(e, cache, stat): &mut (Editor, Cache, Stat), x: &Item| {
        let mut wrong = [0; 2];
        let mut got = [String::new(), String::new()];
        for on in 0..2 {
            e.reset();
            e.set_before(&x.before);
            if on == 1 {
                rerank.warm(cache, &x.before.chars().collect::<Vec<_>>());
            }
            let mut shown = Vec::new();
            for &s in &x.syls {
                e.type_syllable(s);
                if let Some(job) = e.rerank_job().filter(|_| on == 1) {
                    let start = Instant::now();
                    if let Some(r) = job.run(&dec, &rerank, cache) {
                        e.reranked(r);
                    }
                    stat.us.push(start.elapsed().as_secs_f64() * 1e6);
                }
                let now = e.text();
                for ((new, old), want) in now.iter().zip(&shown).zip(&x.text).filter(|((new, old), _)| new != old) {
                    stat.flips[on] += 1;
                    stat.bad[on] += (same(*old, *want) && !same(*new, *want)) as usize;
                }
                shown = now;
            }
            shown.resize(x.text.len(), '\0');
            wrong[on] = shown.iter().zip(&x.text).filter(|(a, b)| !same(**a, **b)).count();
            stat.errors[on] += wrong[on];
            stat.perfect[on] += (wrong[on] == 0) as usize;
            got[on] = string(&shown);
        }
        stat.sentences += 1;
        stat.chars += x.text.len();
        stat.fixed += (wrong[0] > 0 && wrong[1] == 0) as usize;
        stat.broken += (wrong[0] == 0 && wrong[1] > 0) as usize;
        if dump && (wrong[0] == 0) != (wrong[1] == 0) {
            println!("{}\t{}\t{} -> {}\t{}", if wrong[1] == 0 { "改對" } else { "改壞" }, string(&x.text), got[0], got[1], x.before);
        }
    };
    for file in &files[time as usize..] {
        let text = fs::read_to_string(file).unwrap_or_default();
        let data: Vec<Item> = text.lines().filter_map(parse).collect();
        let init = || (Editor::new(&model, None), Cache::default(), Stat::default());
        let stats = if time {
            let mut one = init();
            data.iter().for_each(|x| sentence(&mut one, x));
            vec![one]
        } else {
            parallel(&data, init, &sentence)
        };
        let mut s = Stat::default();
        for (.., x) in stats {
            s.sentences += x.sentences;
            s.chars += x.chars;
            s.fixed += x.fixed;
            s.broken += x.broken;
            s.us.extend(x.us);
            for i in 0..2 {
                s.perfect[i] += x.perfect[i];
                s.errors[i] += x.errors[i];
                s.flips[i] += x.flips[i];
                s.bad[i] += x.bad[i];
            }
        }
        let name = Path::new(file).file_stem().unwrap_or_default().to_string_lossy();
        let per = |n: usize, total: usize| 100.0 * n as f64 / total as f64;
        for (i, label) in ["不重排", "重排"].into_iter().enumerate() {
            println!(
                "{name:<10} {label:<4}\t整句 {:.1}%  字 {:.2}%  每千音節改字 {:.1}（改壞 {:.2}）",
                per(s.perfect[i], s.sentences),
                per(s.chars - s.errors[i], s.chars),
                10.0 * per(s.flips[i], s.chars),
                10.0 * per(s.bad[i], s.chars)
            );
        }
        println!("{name:<10} {} 句  改對 {}  改壞 {}", s.sentences, s.fixed, s.broken);
        if time {
            s.us.sort_by(f64::total_cmp);
            let at = |q: f64| s.us.get((q * s.us.len() as f64) as usize).map_or(0.0, |x| x / 1000.0);
            println!("{name:<10} 每次重排 中位數 {:.1} ms  p95 {:.1}  p99 {:.1}  最長 {:.1}", at(0.5), at(0.95), at(0.99), s.us.last().map_or(0.0, |x| x / 1000.0));
        }
    }
    ExitCode::SUCCESS
}
