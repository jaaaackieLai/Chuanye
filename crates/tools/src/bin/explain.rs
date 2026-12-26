//! 診斷：對 stdin 每行 "文字<TAB>音節-音節"，列出最佳路徑與正確文字路徑的逐詞分數
//! explain model.bin   每個詞印出 (unigram/bigram/trigram)
use engine::{Cell, Decoder, FROZEN, Model, NO_WORD};
use std::{env, io, path::Path, process::ExitCode};
use tools::{parse_syllables, string};

fn explain(d: &Decoder, title: &str, cells: &[Cell]) {
    let (mut prev, mut ctx, mut sum) = (0, None, 0.0);
    print!("  {title} ");
    for x in d.decode(cells, &[], 0) {
        let (uni, bi, tri) = (d.lm(NO_WORD, x.word, None), d.lm(prev, x.word, None), d.lm(prev, x.word, ctx));
        sum += tri;
        print!("{}({uni:.1}/{bi:.1}/{tri:.1}) ", string(&x.text));
        ctx = if prev == NO_WORD || x.word == NO_WORD { None } else { d.model.context(prev, x.word) };
        prev = x.word;
    }
    println!("= {sum:.2}");
}

fn main() -> ExitCode {
    let Some(model) = env::args().nth(1).and_then(|p| Model::load(Path::new(&p))) else { return ExitCode::FAILURE };
    let d = Decoder { model: &model, user: None };
    for l in io::stdin().lines().map_while(Result::ok) {
        let Some((text, reading)) = l.split_once('\t') else { continue };
        let mut cells: Vec<Cell> =
            parse_syllables(reading.trim_end()).into_iter().map(|syl| Cell { syl, ..Cell::default() }).collect();
        explain(&d, "hyp", &cells);
        for (c, t) in cells.iter_mut().zip(text.chars()) {
            (c.shown, c.hold) = (Some(t), FROZEN);
        }
        explain(&d, "ref", &cells);
    }
    ExitCode::SUCCESS
}
