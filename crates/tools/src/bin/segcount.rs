//! 離線訓練工具：以 unigram Viterbi 斷詞，重估詞頻後輸出 unigram / bigram / trigram 計數。
//! segcount vocab.tsv out_prefix corpus1.txt [corpus2.txt ...]
//! 輸出 <prefix>.uni (f64[V][語料數])、<prefix>.bi (u32 v,w,c[語料數])、<prefix>.tri (u32 u,v,w,c[語料數])；id 0 = 句界
use std::{env, fs, fs::File, io, io::BufWriter, io::Write, process::ExitCode, thread};
use tools::{THREADS, number};

const ROUNDS: usize = 3;
/// 詞典外單字的 log-prob
const UNKNOWN: f32 = 25.0;

/// 寬鬆的 UTF-8 解碼：不檢查格式，錯誤的位元組不會中斷整份語料
fn decode(s: &[u8], out: &mut Vec<u32>) {
    out.clear();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let (len, first) = match c {
            0..0x80 => (1, c),
            0x80..0xE0 => (2, c & 31),
            0xE0..0xF0 => (3, c & 15),
            _ => (4, c & 7),
        };
        let rest = s[i + 1..].iter().take(len - 1);
        out.push(rest.fold(first as u32, |v, &b| v << 6 | (b & 63) as u32));
        i += len;
    }
}

const HASH_SEED: u64 = 1469598103934665603;

fn mix(h: u64, c: u32) -> u64 {
    (h ^ c as u64).wrapping_mul(1099511628211)
}

fn finish(h: u64) -> u64 {
    h ^ h >> 31
}

/// 開放定址雜湊：詞的雜湊值 -> id
struct Table {
    slots: Vec<(u64, u32)>,
}

impl Table {
    fn new(n: usize) -> Table {
        Table { slots: vec![(0, 0); (n * 3).next_power_of_two()] }
    }

    /// h 所在的格子；沒有則為第一個空格
    fn slot(&self, h: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = h as usize & mask;
        while self.slots[i].0 != 0 && self.slots[i].0 != h {
            i = (i + 1) & mask;
        }
        i
    }

    fn put(&mut self, h: u64, id: u32) {
        let i = self.slot(h);
        self.slots[i] = (h, id);
    }

    /// 沒有時為 0
    fn get(&self, h: u64) -> u32 {
        self.slots[self.slot(h)].1
    }
}

/// 一個執行緒對一份語料的計數
struct Counts {
    uni: Vec<f64>,
    /// v << 32 | w，已排序
    pairs: Vec<u64>,
    /// u << 36 | v << 18 | w，已排序
    triples: Vec<u64>,
}

struct Segmenter {
    table: Table,
    /// 每個詞的字數
    lens: Vec<usize>,
    max_len: usize,
    log_prob: Vec<f32>,
}

impl Segmenter {
    /// 斷詞並計數 data 的第 part 等分；ngrams = 是否收集 bigram 與 trigram
    fn count(&self, data: &[u8], part: usize, ngrams: bool) -> Counts {
        let mut n = Counts { uni: vec![0.0; self.lens.len()], pairs: Vec::new(), triples: Vec::new() };
        let mut at = data.len() / THREADS * part;
        let end = if part == THREADS - 1 { data.len() } else { data.len() / THREADS * (part + 1) };
        // 從下一行的開頭開始；跨界的行由前一個執行緒處理
        while at > 0 && at < data.len() && data[at - 1] != b'\n' {
            at += 1;
        }
        let (mut line, mut best, mut last, mut words) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        while at < end {
            let len = data[at..].iter().position(|&b| b == b'\n').unwrap_or(data.len() - at);
            decode(&data[at..at + len], &mut line);
            at += len + 1;
            self.segment(&line, &mut best, &mut last, &mut words);
            n.uni[0] += 1.0;
            let (mut u, mut v) = (0, 0);
            for &w in words.iter().rev() {
                n.uni[w as usize] += 1.0;
                if ngrams {
                    n.pairs.push((v as u64) << 32 | w as u64);
                    if v != 0 {
                        n.triples.push((u as u64) << 36 | (v as u64) << 18 | w as u64);
                    }
                }
                (u, v) = (v, w);
            }
            if ngrams {
                n.pairs.push((v as u64) << 32);
            }
        }
        n.pairs.sort_unstable();
        n.triples.sort_unstable();
        n
    }

    /// 最佳切分的詞 id，由句尾到句首；0 = 詞典外單字
    fn segment(&self, s: &[u32], best: &mut Vec<f32>, last: &mut Vec<u32>, words: &mut Vec<u32>) {
        best.clear();
        best.resize(s.len() + 1, -1e30);
        last.clear();
        last.resize(s.len() + 1, 0);
        best[0] = 0.0;
        for i in 0..s.len() {
            let mut h = HASH_SEED;
            for (k, &c) in s[i..].iter().take(self.max_len).enumerate() {
                h = mix(h, c);
                let w = self.table.get(finish(h));
                let score = match w {
                    0 if k > 0 => continue,
                    0 => best[i] - UNKNOWN,
                    _ => best[i] + self.log_prob[w as usize],
                };
                if score > best[i + k + 1] {
                    best[i + k + 1] = score;
                    last[i + k + 1] = w;
                }
            }
        }
        words.clear();
        let mut i = s.len();
        while i > 0 {
            let w = last[i];
            words.push(w);
            i -= if w == 0 { 1 } else { self.lens[w as usize] };
        }
    }
}

/// 合併各執行緒已排序的 n-gram，只輸出總次數 >= 2 者；回傳輸出的個數。sources[c] 為第 c 份語料
fn merge<const N: usize>(sources: &[Vec<&[u64]>], path: &str, unpack: fn(u64) -> [u32; N]) -> io::Result<usize> {
    let mut out = BufWriter::with_capacity(1 << 22, File::create(path)?);
    let mut rest = sources.to_vec();
    let mut counts = vec![0_u32; rest.len()];
    let mut written = 0;
    while let Some(key) = rest.iter().flatten().filter_map(|s| s.first()).min().copied() {
        for (count, source) in counts.iter_mut().zip(&mut rest) {
            *count = 0;
            for s in source {
                let n = s.iter().take_while(|&&x| x == key).count();
                *count += n as u32;
                *s = &s[n..];
            }
        }
        if counts.iter().sum::<u32>() >= 2 {
            for x in unpack(key).iter().chain(&counts) {
                out.write_all(&x.to_le_bytes())?;
            }
            written += 1;
        }
    }
    out.flush()?;
    Ok(written)
}

fn run(vocab: &str, prefix: &str, corpora: &[String]) -> io::Result<()> {
    let vocab = fs::read(vocab)?;
    let (mut freq, mut lens, mut hashes) = (vec![0.0_f64], vec![0], Vec::new());
    let mut word = Vec::new();
    for l in vocab.split_inclusive(|&b| b == b'\n') {
        let mut fields = l.strip_suffix(b"\n").unwrap_or(l).split(|&b| b == b'\t');
        decode(fields.next().unwrap_or_default(), &mut word);
        lens.push(word.len());
        hashes.push(finish(word.iter().fold(HASH_SEED, |h, &c| mix(h, c))));
        freq.push(number(&String::from_utf8_lossy(fields.next().unwrap_or_default())));
    }
    let v = lens.len();
    let mut table = Table::new(v);
    for (h, id) in hashes.into_iter().zip(1..) {
        table.put(h, id);
    }
    let max_len = lens.iter().copied().max().unwrap_or(0).max(1);
    let mut seg = Segmenter { table, lens, max_len, log_prob: Vec::new() };
    let data = corpora.iter().map(fs::read).collect::<io::Result<Vec<_>>>()?;

    for round in 1..=ROUNDS {
        let total = freq.iter().fold(0.0, |a, x| a + (x + 0.1));
        seg.log_prob = freq.iter().map(|x| ((x + 0.1) / total).ln() as f32).collect();
        let seg = &seg;
        let counts: Vec<Vec<Counts>> = data
            .iter()
            .map(|d| {
                thread::scope(|s| {
                    let work: Vec<_> =
                        (0..THREADS).map(|t| s.spawn(move || seg.count(d, t, round == ROUNDS))).collect();
                    work.into_iter().map(|h| h.join().expect("斷詞執行緒當機")).collect()
                })
            })
            .collect();
        let uni: Vec<Vec<f64>> =
            counts.iter().map(|c| (0..v).map(|i| c.iter().map(|x| x.uni[i]).sum()).collect()).collect();
        if round < ROUNDS {
            // 下一輪詞頻 = 語料計數 + 少量原詞庫先驗
            for (i, f) in freq.iter_mut().enumerate().skip(1) {
                *f = uni.iter().map(|u| u[i]).sum::<f64>() + 0.05 * *f;
            }
            continue;
        }
        let mut out = BufWriter::new(File::create(format!("{prefix}.uni"))?);
        for i in 0..v {
            for u in &uni {
                out.write_all(&u[i].to_le_bytes())?;
            }
        }
        out.flush()?;
        let sources = |get: fn(&Counts) -> &[u64]| -> Vec<Vec<&[u64]>> {
            counts.iter().map(|c| c.iter().map(get).collect()).collect()
        };
        let (pairs, triples) = (sources(|c| &c.pairs), sources(|c| &c.triples));
        let (bi, tri) = thread::scope(|s| {
            let bi = s.spawn(|| merge(&pairs, &format!("{prefix}.bi"), |k| [(k >> 32) as u32, k as u32]));
            let split = |k| [(k >> 36) as u32, (k >> 18) as u32 & 0x3FFFF, k as u32 & 0x3FFFF];
            let tri = merge(&triples, &format!("{prefix}.tri"), split);
            (bi.join().expect("合併執行緒當機"), tri)
        });
        println!("trigrams(c>=2) {}", tri?);
        for u in &uni {
            println!("tokens {:.0}", u.iter().sum::<f64>());
        }
        println!("V {v} bigrams(c>=2) {}", bi?);
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, vocab, prefix, corpora @ ..] = &args[..] else {
        println!("usage: segcount vocab.tsv out_prefix corpus1.txt [corpus2.txt ...]");
        return ExitCode::FAILURE;
    };
    if let Err(e) = run(vocab, prefix, corpora) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
