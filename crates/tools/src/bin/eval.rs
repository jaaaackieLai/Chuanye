//! 逐音節模擬打字，量測準確率與「已顯示的字被改掉」的頻率。
//! eval model.bin freeze hold file...   freeze 很大、hold=0 時，整句都依後文修正
use engine::{Config, Editor, Model, Syl};
use std::{env, fs, path::Path, process::ExitCode, time::Instant};
use tools::{aligned, number, parallel, string};

#[derive(Default)]
struct Stat {
    chars: usize,
    errors: usize,
    sentences: usize,
    perfect: usize,
    /// 已顯示的字被改掉的次數；far = 離輸入點 3 個字以上
    flips: usize,
    far_flips: usize,
    /// 原本是對的，被改成錯的
    bad: usize,
    far_bad: usize,
    us: f64,
    worst: f64,
}

impl Stat {
    fn merge(mut self, x: Stat) -> Stat {
        self.chars += x.chars;
        self.errors += x.errors;
        self.sentences += x.sentences;
        self.perfect += x.perfect;
        self.flips += x.flips;
        self.far_flips += x.far_flips;
        self.bad += x.bad;
        self.far_bad += x.far_bad;
        self.us += x.us;
        self.worst = self.worst.max(x.worst);
        self
    }

    fn sentence(&mut self, e: &mut Editor, reference: &[char], syls: &[Syl], dump: bool) {
        e.reset();
        let mut shown = Vec::new();
        for (k, &s) in syls.iter().enumerate() {
            let start = Instant::now();
            e.type_syllable(s);
            let us = start.elapsed().as_secs_f64() * 1e6;
            self.us += us;
            self.worst = self.worst.max(us);
            let now = e.text();
            for (j, (_, old)) in now.iter().zip(&shown).enumerate().filter(|(_, (new, old))| new != old) {
                let (far, bad) = (k - j >= 3, *old == reference[j]);
                self.flips += 1;
                self.far_flips += far as usize;
                self.bad += bad as usize;
                self.far_bad += (bad && far) as usize;
            }
            shown = now;
        }
        // 模型不認得的音節打不出來，句尾沒有對應的字也算錯
        shown.resize(reference.len(), '\0');
        let wrong: Vec<_> = reference.iter().zip(&shown).filter(|(want, got)| want != got).collect();
        if dump {
            for (want, got) in &wrong {
                println!("{want}>{got}\t{}\t{}", string(reference), string(&shown));
            }
        }
        self.chars += reference.len();
        self.errors += wrong.len();
        self.sentences += 1;
        self.perfect += wrong.is_empty() as usize;
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, model, freeze, hold, files @ ..] = &args[..] else {
        println!("usage: eval model.bin freeze hold file...");
        return ExitCode::FAILURE;
    };
    let Some(model) = Model::load(Path::new(model)) else {
        println!("model load failed");
        return ExitCode::FAILURE;
    };
    let cfg = Config { freeze: number(freeze), hold: number(hold), max_len: 100, ..Config::default() };
    let dump = env::var_os("DUMP").is_some();
    for file in files {
        let text = fs::read_to_string(file).unwrap_or_default();
        let data: Vec<_> = text.lines().filter_map(|l| l.split_once('\t')).filter_map(|(text, reading)| aligned(text, reading)).collect();
        let init = || {
            let mut e = Editor::new(&model, None);
            e.cfg = cfg.clone();
            (e, Stat::default())
        };
        let stats = parallel(&data, init, |(e, stat), (text, syls)| stat.sentence(e, text, syls, dump));
        let s = stats.into_iter().map(|(_, s)| s).fold(Stat::default(), Stat::merge);
        let name = file.rsplit_once("eval.").map_or(file.as_str(), |(_, n)| n);
        let per = |k: f64, n: usize, total: usize| k * n as f64 / total as f64;
        println!(
            "{name:<14} K={} h={:.1} | char {:.2}% sent {:.1}% | /1000 syl: flip {:.1} far {:.2} \
             good->bad {:.2} far {:.3} | {:.0}us avg {:.1}ms max",
            cfg.freeze,
            cfg.hold,
            per(100.0, s.chars - s.errors, s.chars),
            per(100.0, s.perfect, s.sentences),
            per(1000.0, s.flips, s.chars),
            per(1000.0, s.far_flips, s.chars),
            per(1000.0, s.bad, s.chars),
            per(1000.0, s.far_bad, s.chars),
            s.us / s.chars as f64,
            s.worst / 1000.0
        );
    }
    ExitCode::SUCCESS
}
