//! 將注音模型的逐字分數加入中文模型。整句與逐音節模式共用解碼器。
use engine::{Cache, Cell, Composer, Decoder, FROZEN, Model, RerankModel};
use std::{
    collections::HashMap,
    env,
    io::{self, BufRead},
    path::Path,
    time::Instant,
};
use tools::string;

type Scores = Vec<Vec<(char, f32)>>;

struct Pairs {
    base: Vec<(f32, f32)>,
    rows: Vec<Vec<(u16, f32)>>,
    triples: Vec<u64>,
}

impl Pairs {
    fn load(use_triples: bool) -> Self {
        let data = std::fs::read("build/phonetic/pairs.bin").unwrap();
        let mut pairs = Self { base: Vec::new(), rows: vec![Vec::new(); 65536], triples: Vec::new() };
        if use_triples {
            let bytes = std::fs::read("build/phonetic/triples.bin").unwrap();
            pairs.triples = bytes.chunks_exact(8).map(|r| u64::from_le_bytes(r.try_into().unwrap())).collect();
        }
        for (i, r) in data.chunks_exact(8).enumerate() {
            let value = f32::from_le_bytes(r[4..].try_into().unwrap());
            if i < 65536 {
                pairs.base.push((f32::from_le_bytes(r[..4].try_into().unwrap()), value));
            } else {
                let a = u16::from_le_bytes([r[0], r[1]]);
                let b = u16::from_le_bytes([r[2], r[3]]);
                pairs.rows[a as usize].push((b, value));
            }
        }
        pairs
    }

    fn score(&self, prefix: &[Cell], text: &[char], strength: f32) -> f32 {
        let key = |c: char| u16::try_from(c as u32).unwrap_or(0);
        let mut history = prefix.iter().rev().filter_map(|c| c.shown).map(key);
        let mut prev = history.next().unwrap_or(0) as usize;
        let mut older = history.next().unwrap_or(0) as u64;
        let mut score = 0.;
        for (i, &ch) in text.iter().enumerate() {
            let row = &self.rows[prev];
            let next = key(ch);
            score += row.binary_search_by_key(&next, |p| p.0).map_or_else(|_| self.base[prev].1 + self.base[next as usize].0, |i| row[i].1);
            if strength > 0. && i + prefix.len() >= 1 {
                let key = (older << 32) | ((prev as u64) << 16) | next as u64;
                if let Ok(j) = self.triples.binary_search_by_key(&key, |x| x >> 16) {
                    score += strength * (self.triples[j] as u16) as f32 / 4096.;
                }
            }
            older = prev as u64;
            prev = next as usize;
        }
        score
    }
}

struct Ranker<'a> {
    pairs: Option<&'a Pairs>,
    lm: Option<&'a RerankModel>,
    before: Vec<char>,
    cache: Cache,
    features: bool,
}

fn predict(
    dec: &Decoder,
    cells: &[Cell],
    evidence: &Scores,
    params: &[f32; 8],
    rank: &mut Ranker,
    audit: Option<&mut Vec<String>>,
) -> Vec<char> {
    let [weight, prior, _, scale, strength, context, search, _] = *params;
    let offset = cells.len() - evidence.len();
    let score = |start: usize, text: &[char]| -> f32 {
        let mut total = 0.;
        for (i, ch) in text.iter().enumerate() {
            if start + i < offset {
                continue;
            }
            let candidates = &evidence[start + i - offset];
            let lp = candidates.iter().find(|(c, _)| c == ch).map_or(-6., |x| x.1);
            total += lp.max(-8.);
        }
        total
    };
    let common = |text: &[char]| -> f32 {
        text.iter()
            .enumerate()
            .map(|(i, c)| dec.model.find(&[cells[offset + i].syl], &[*c]).map_or(-14., |id| dec.model.uni(id).max(-14.)))
            .sum()
    };
    // 第一輪保留自然的詞頻。重排時才修正多個模型重複計入的常用字分數。
    let single = scale == 0. && context == 0. && search == weight && prior == 0.;
    let paths = dec.decode_scored(cells, &[], 0, if single { 1 } else { 16 }, |i, s, _| search * score(i, s));
    let texts: Vec<Vec<char>> = paths.iter().map(|p| p.segs.iter().flat_map(|s| &s.text).skip(offset).copied().collect()).collect();
    let scores = if context != 0. && texts.len() > 1 {
        let refs: Vec<_> = texts.iter().map(Vec::as_slice).collect();
        rank.lm.expect("缺少字級語言模型").score(&mut rank.cache, &rank.before, &refs).expect("超過模型長度")
    } else {
        vec![0.; texts.len()]
    };
    if let Some(out) = audit {
        if rank.features {
            for ((p, text), lm) in paths.iter().zip(&texts).zip(&scores) {
                let pairs = rank.pairs.unwrap();
                let pair = pairs.score(&cells[..offset], text, 0.);
                let tri = pairs.score(&cells[..offset], text, 1.) - pair;
                let direct = score(offset, text);
                out.push(format!("{} {} {} {} {} {} {}", string(text), p.score - search * direct, direct, common(text), pair, tri, lm));
            }
        } else {
            out.extend(texts.iter().map(|v| string(v)));
        }
    }
    paths
        .iter()
        .zip(texts)
        .zip(scores)
        .map(|((p, text), lm)| {
            let extra = if scale == 0. { 0. } else { scale * rank.pairs.unwrap().score(&cells[..offset], &text, strength) };
            let correction = if prior == 0. { 0. } else { weight * prior * common(&text) };
            let phone = if weight == search { 0. } else { (weight - search) * score(offset, &text) };
            (p.score + extra + lm * context + phone - correction, text)
        })
        .reduce(|a, b| if a.0 < b.0 { b } else { a })
        .unwrap()
        .1
}

fn main() {
    let mut args = env::args().skip(1);
    let model = Model::load(Path::new(&args.next().unwrap())).expect("中文模型");
    let dec = Decoder { model: &model, user: None };
    // 前文末尾可能和第一個音節組成一個詞，例如「公」和 ㄙ。
    let mut reading = HashMap::<char, (f32, u16)>::new();
    for syl in 1..6160 {
        for e in model.lookup(&[syl]) {
            if let [ch] = model.text(e.word) {
                let best = reading.entry(*ch).or_insert((e.emis, syl));
                if e.emis > best.0 {
                    *best = (e.emis, syl);
                }
            }
        }
    }
    let lm = env::var_os("PHONETIC_CONTEXT").map(|s| RerankModel::load_legacy(Path::new(&s)).expect("字級語言模型"));
    let features = env::var_os("PHONETIC_FEATURES").is_some();
    let configs: Vec<[f32; 8]> = args
        .map(|s| {
            let mut params: Vec<f32> = s.split(',').map(|n| n.parse().unwrap()).collect();
            assert!((3..=8).contains(&params.len()));
            if params.len() < 7 {
                params.resize(6, 0.);
                params.push(params[0]);
            }
            params.resize(8, 0.);
            params.try_into().unwrap()
        })
        .collect();
    let pairs = configs.iter().any(|c| c[3] != 0.).then(|| Pairs::load(configs.iter().any(|c| c[4] > 0.)));
    for row in io::stdin().lock().lines().map(Result::unwrap) {
        let mut fields = row.split('\t');
        let before = fields.next().unwrap();
        let mut input: Vec<Cell> = before
            .chars()
            .rev()
            .take(6)
            .map_while(|ch| reading.get(&ch).map(|p| Cell { syl: p.1, shown: Some(ch), hold: FROZEN, ..Default::default() }))
            .collect();
        input.reverse();
        let offset = input.len();
        input.extend(fields.next().unwrap().split('-').map(|s| Cell { syl: Composer::parse(s).unwrap(), ..Default::default() }));
        let steps: Vec<Scores> = fields
            .map(|step| {
                step.split(' ')
                    .map(|pos| {
                        pos.split(',')
                            .map(|p| {
                                let c = p.chars().next().unwrap();
                                (c, p[c.len_utf8()..].parse().unwrap())
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        if !features {
            assert_eq!(steps.len() + offset, input.len());
        }
        assert_eq!(steps.last().unwrap().len() + offset, input.len());
        for params in &configs {
            let hold = params[2];
            let mut cells = input.clone();
            let mut rank =
                Ranker { pairs: pairs.as_ref(), lm: lm.as_ref(), before: before.chars().collect(), cache: Cache::default(), features };
            let mut audit = vec![];
            let mut results = vec![string(&predict(&dec, &input, steps.last().unwrap(), params, &mut rank, Some(&mut audit)))];
            if features {
                println!("{}", audit.join("\t"));
                continue;
            }
            rank.cache = Cache::default();
            let mut elapsed = vec![];
            for (i, scores) in steps.iter().enumerate() {
                let t = Instant::now();
                for (j, cell) in cells[offset..offset + i].iter_mut().enumerate() {
                    let d = i - j;
                    cell.hold = if d >= 4 { FROZEN } else { params[7] + hold * (d as f32 - 0.5) };
                }
                let got = predict(&dec, &cells[..=i + offset], scores, params, &mut rank, None);
                elapsed.push(t.elapsed().as_micros().to_string());
                for (c, &ch) in cells[offset..].iter_mut().zip(&got) {
                    c.shown = Some(ch);
                }
                results.push(string(&got));
            }
            println!("{}\t{}\t{}", results.join("\t"), audit.join(","), elapsed.join(","));
        }
    }
}
