//! 對話情境模擬：逐音節打字，統計選錯的字並分類。
//! scenes model.bin scene.tsv [errors.tsv]   環境變數 K、HOLD 可覆寫 freeze、hold
use engine::{Editor, Model, Syl};
use std::{collections::BTreeSet, env, fs, path::Path, process::ExitCode};
use tools::{Kind, aligned, kind, number, parallel, string};

struct Item {
    scene: i32,
    daily: bool,
    text: Vec<char>,
    syls: Vec<Syl>,
}

fn parse_item(l: &str) -> Option<Item> {
    let mut f = l.splitn(4, '\t');
    let (scene, daily, text, reading) = (f.next()?, f.next()?, f.next()?, f.next()?);
    let (text, syls) = aligned(text, reading)?;
    Some(Item { scene: number(scene), daily: daily == "日常", text, syls })
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, model, scenes, rest @ ..] = &args[..] else { return ExitCode::FAILURE };
    let Some(model) = Model::load(Path::new(model)) else { return ExitCode::FAILURE };
    let text = fs::read_to_string(scenes).unwrap_or_default();
    let data: Vec<Item> = text.lines().filter_map(parse_item).collect();
    let init = || {
        let mut e = Editor::new(&model, None);
        e.cfg.max_len = 200;
        if let Ok(k) = env::var("K") {
            e.cfg.freeze = number(&k);
        }
        if let Ok(h) = env::var("HOLD") {
            e.cfg.hold = number(&h);
        }
        (e, Vec::new())
    };
    let results = parallel(&data, init, |(e, errors), x| {
        e.reset();
        for &s in &x.syls {
            e.type_syllable(s);
        }
        let got = e.text();
        for (&want, &c) in x.text.iter().zip(&got).filter(|(want, c)| want != c) {
            let k = kind(want, c);
            let line = format!("{}\t{want}>{c}\t{}\t{}\n", k as u8, string(&x.text), string(&got));
            errors.push((x.daily, x.scene, k, line));
        }
    });
    let errors: Vec<_> = results.into_iter().flat_map(|(_, errors)| errors).collect();
    if let Some(path) = rest.first() {
        let lines: String = errors.iter().map(|(.., line)| line.as_str()).collect();
        if let Err(e) = fs::write(path, lines) {
            eprintln!("無法寫入 {path}：{e}");
            return ExitCode::FAILURE;
        }
    }
    for (name, daily) in [("dialogue", false), ("daily", true)] {
        let chars: usize = data.iter().filter(|x| x.daily == daily).map(|x| x.text.len()).sum();
        let all: BTreeSet<_> = data.iter().filter(|x| x.daily == daily).map(|x| x.scene).collect();
        let count = |k| errors.iter().filter(|e| e.0 == daily && e.2 == k).count();
        let bad = |real: bool| {
            let scenes = errors.iter().filter(|e| e.0 == daily && (!real || e.2 == Kind::Real)).map(|e| e.1);
            scenes.collect::<BTreeSet<_>>().len()
        };
        let good = |wrong: usize, total: usize| 100.0 - 100.0 * wrong as f64 / total as f64;
        let [pronoun, variant, real] = [Kind::Pronoun, Kind::Variant, Kind::Real].map(count);
        println!(
            "{name:<8} scenes {} chars {chars} | pronoun {pronoun} variant {variant} REAL {real} | acc {:.2}% \
             real-acc {:.2}% | scenes all-correct {:.1}% no-real-error {:.1}%",
            all.len(),
            good(pronoun + variant + real, chars),
            good(real, chars),
            good(bad(false), all.len()),
            good(bad(true), all.len())
        );
    }
    ExitCode::SUCCESS
}
