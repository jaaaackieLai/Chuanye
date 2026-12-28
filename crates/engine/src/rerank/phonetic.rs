//! 川頁自訓注音模型與助詞模型。檔案配置與 scripts/phonetic_pack.py 一致。
use super::{Cache, Job, Norm, Reader, RerankModel, Reranked, SENTENCES, rivals, simd};
use crate::{Cell, Decoder, FROZEN, NO_WORD};
use std::collections::HashMap;

const D: usize = 192;
type Scores = Vec<Vec<(char, f32)>>;

#[derive(Clone, Copy)]
struct Choice {
    index: usize,
    score: f32,
    stats: f32,
    changes: usize,
}

/// 兩組候選句的末字相同時，才比較是否該改動已顯示的字。
/// 每個方向各用一個隱藏單元。訓練與逐音節評測見 docs/HOMOPHONES.md。
fn choose(keep: Choice, edit: Choice, texts: &[Vec<char>], paths: &[crate::decoder::Path], offset: usize) -> usize {
    let gap = edit.score - keep.score;
    let (a, b) = (keep.index, edit.index);
    if gap == 0. {
        return a.min(b);
    }
    let (old, new) = (&texts[a], &texts[b]);
    let normalize = |v: f32, mean: f32, scale: f32| ((v - mean) / scale).clamp(-3., 3.);
    let activation = |x: f32| (0.5 + 0.5 * x.tanh()).tanh();
    if old.last() == new.last() && edit.changes <= 2 {
        if gap > 0. && gap <= 0.3 {
            // 改字只略勝時，從相鄰字統計的差距和輸入長度估計保留原字的分數。
            let length = (new.len() - offset).saturating_sub(1).min(10);
            let z = -37.4865 - 6.390919 * normalize(edit.stats - keep.stats, -0.14262842, 2.9323347)
                - 31.355322 * normalize(length as f32, 4.067356, 2.4242718);
            if gap <= 0.3939106 * activation(z) {
                return a;
            }
        } else if (-1.0..0.).contains(&gap) && edit.changes == 2 {
            // 兩字一起改時，各計入所在詞的長度。兩字在同一詞內時會計兩次。
            let span = |index: usize| {
                paths[index].segs.iter().map(|s| {
                    (s.start.max(offset)..s.end()).filter(|&i| old[i] != new[i]).count() * s.len
                }).sum::<usize>()
            };
            // 不靠額外加分把原有的詞拆成較短的詞。
            let edited = span(b);
            if edited < span(a) {
                return a;
            }
            let z = -4.1455684 + 1.7318307 * normalize(edit.changes as f32, 1.0592976, 0.25)
                - 0.83236647 * normalize(edited as f32, 1.3645657, 0.6805367)
                + 0.554913 * normalize(offset as f32, 0.94912195, 1.9311959);
            if gap + 1.3130352 * activation(z) > 0. {
                return b;
            }
        }
    }
    if gap > 0. { b } else { a }
}

struct Matrix8 {
    width: usize,
    scale: &'static [f32],
    bytes: &'static [u8],
}

impl Matrix8 {
    fn read(r: &mut Reader, rows: usize, width: usize) -> Option<Self> {
        Some(Self { width, scale: r.floats(rows)?, bytes: r.take(rows.checked_mul(width)?)? })
    }

    // 字向量逐列儲存，只有需要的列才轉為浮點數。
    fn row(&self, id: usize, dst: &mut [f32]) {
        let k = self.scale[id];
        for (v, &byte) in dst.iter_mut().zip(&self.bytes[id * self.width..][..self.width]) {
            *v = (byte as i8) as f32 * k;
        }
    }
}

struct Linear {
    weight: Matrix8,
    bias: &'static [f32],
}

impl Linear {
    fn read(r: &mut Reader, width: usize, rows: usize) -> Option<Self> {
        Some(Self { weight: Matrix8::read(r, rows, width)?, bias: r.floats(rows)? })
    }

    fn apply(&self, x: &[f32]) -> Vec<f32> {
        if x.is_empty() {
            return Vec::new();
        }
        let (d, m) = (self.weight.width, self.bias.len());
        let mut y = vec![0.; x.len() / d * m];
        let mut q = vec![0i8; x.len()];
        let mut scales = Vec::with_capacity(x.len() / d);
        for (row, dst) in x.chunks_exact(d).zip(q.chunks_exact_mut(d)) {
            let peak = row.iter().fold(1e-9f32, |a, v| a.max(v.abs()));
            let k = 127. / peak;
            for (z, v) in dst.iter_mut().zip(row) {
                *z = (v * k).round_ties_even() as i8;
            }
            scales.push(peak / 127.);
        }
        for (j, w) in self.weight.bytes.chunks_exact(8 * d).enumerate() {
            simd::linear8_rows(w, &q, &mut y[8 * j..], &scales, m);
        }
        for row in y.chunks_exact_mut(m) {
            for ((v, k), b) in row.iter_mut().zip(self.weight.scale).zip(self.bias) {
                *v = *v * k + b;
            }
        }
        y
    }
}

struct Block {
    norm: Norm,
    first: Linear,
    second: Linear,
    feed: Option<(Norm, Linear, Linear)>,
}

impl Block {
    fn read(r: &mut Reader, attention: bool) -> Option<Self> {
        let norm = r.norm(D)?;
        let first = if attention { Linear::read(r, D, 3 * D)? } else { Linear::read(r, 3 * D, 2 * D)? };
        let second = Linear::read(r, if attention { D } else { 2 * D }, D)?;
        let feed = if attention { Some((r.norm(D)?, Linear::read(r, D, 2 * D)?, Linear::read(r, 2 * D, D)?)) } else { None };
        Some(Self { norm, first, second, feed })
    }

    fn apply(&self, x: &mut [f32]) {
        let mut normalized = vec![0.; x.len()];
        simd::norm(x, &self.norm, &mut normalized);
        if let Some((norm, first, second)) = &self.feed {
            let qkv = self.first.apply(&normalized);
            let mut result = vec![0.; x.len()];
            let mut scores = vec![0.; x.len() / D];
            for (query, row) in qkv.chunks_exact(3 * D).zip(result.chunks_exact_mut(D)) {
                for h in (0..D).step_by(64) {
                    for (kv, score) in qkv.chunks_exact(3 * D).zip(&mut scores) {
                        *score = simd::dot(&query[h..h + 64], &kv[D + h..D + h + 64]) / 8.;
                    }
                    let z = simd::log_sum_exp(&scores);
                    for (kv, &score) in qkv.chunks_exact(3 * D).zip(&scores) {
                        simd::add_scaled(&mut row[h..h + 64], &kv[2 * D + h..2 * D + h + 64], (score - z).exp());
                    }
                }
            }
            simd::add(x, &self.second.apply(&result));
            simd::norm(x, norm, &mut normalized);
            let mut wide = first.apply(&normalized);
            simd::gelu(&mut wide);
            simd::add(x, &second.apply(&wide));
        } else {
            let mut joined = vec![0.; x.len() * 3];
            for (i, row) in joined.chunks_exact_mut(3 * D).enumerate() {
                let (start, end) = (i.saturating_sub(1) * D, ((i + 2) * D).min(x.len()));
                let pad = if i == 0 { D } else { 0 };
                row[pad..pad + end - start].copy_from_slice(&normalized[start..end]);
            }
            let mut wide = self.first.apply(&joined);
            simd::gelu(&mut wide);
            simd::add(x, &self.second.apply(&wide));
        }
    }
}

struct Statistics {
    index: &'static [u16],
    rank: &'static [u16],
    rows: &'static [u32],
    base: &'static [u16],
    blocks: &'static [u32],
    keys: &'static [u16],
    values: &'static [u8],
    stream: &'static [u8],
}

impl Statistics {
    fn read(r: &mut Reader) -> Option<Self> {
        let &[rows, pairs, size] = r.take::<u32>(3)? else { return None };
        let (n, m) = (rows as usize, pairs as usize);
        if !(1..=65536).contains(&n) || m > 16_000_000 {
            return None;
        }
        let stats = Self {
            index: r.take(65536)?,
            rank: r.take(65536)?,
            rows: r.take(n + 1)?,
            base: r.take(2 * n)?,
            blocks: r.take(m / 16 + 1)?,
            keys: r.take(m)?,
            values: r.take(m)?,
            stream: r.take(size as usize)?,
        };
        if stats.index.iter().any(|&i| i as usize >= n) || !stats.rows.is_sorted() || stats.rows[n] != pairs {
            return None;
        }
        Some(stats)
    }

    fn pair(&self, a: u16, b: u16) -> Option<usize> {
        let i = self.index[a as usize] as usize;
        let start = self.rows[i] as usize;
        self.keys[start..self.rows[i + 1] as usize].binary_search(&b).ok().map(|j| start + j)
    }

    // 每 16 個字對有一個索引。前綴相同的三字組按末字排名差分編碼。
    fn triple(&self, pair: usize, c: u16) -> Option<f32> {
        let mut src = self.stream.get(self.blocks[pair / 16] as usize..)?.iter();
        let wanted = self.rank[c as usize] as usize;
        for j in (pair / 16 * 16)..=pair {
            if self.values[j] < 128 {
                continue;
            }
            let mut id = 0usize;
            loop {
                let first = *src.next()?;
                let mut gap = (first & 127) as usize;
                if first >= 128 {
                    gap += (*src.next()? as usize) << 7;
                }
                id += gap;
                if id > 65535 {
                    return None;
                }
                let v = *src.next()?;
                if j == pair && id >= wanted {
                    return (id == wanted).then_some((v & 127) as f32 * (384. / 4096.));
                }
                if v >= 128 {
                    break;
                }
            }
        }
        None
    }

    fn score(&self, prefix: &[Cell], text: &[char]) -> f32 {
        let code = |c: char| u16::try_from(c as u32).unwrap_or(0);
        let mut left = prefix.iter().rev().filter_map(|c| c.shown).map(code);
        let mut prev = left.next().unwrap_or(0);
        let mut pair = (!prefix.is_empty()).then(|| self.pair(left.next().unwrap_or(0), prev)).flatten();
        let mut total = 0.;
        for &ch in text {
            let next = code(ch);
            if let Some(j) = pair {
                total += 1.638 * self.triple(j, next).unwrap_or(0.);
            }
            pair = self.pair(prev, next);
            total += match pair {
                Some(j) => -((self.values[j] & 127) as f32) / 8.,
                None => {
                    let base = |c: u16, k| self.base[self.index[c as usize] as usize * 2 + k] as i16 as f32 / 1024.;
                    base(prev, 1) + base(next, 0)
                }
            };
            prev = next;
        }
        total
    }
}

pub(super) struct Phonetic {
    sid: &'static [u16],
    cid: HashMap<char, usize>,
    chars: Vec<char>,
    table: &'static [u16],
    de: usize,
    counts: &'static [f32],
    sound: Matrix8,
    character: Matrix8,
    context: Linear,
    blocks: Vec<Block>,
    norm: Norm,
    output: Linear,
    particle: Matrix8,
    classifier: [Linear; 3],
    stats: Statistics,
}

impl Phonetic {
    pub(super) fn read(r: &mut Reader) -> Option<Self> {
        let &[s, c, de] = r.take::<u32>(3)? else { return None };
        if !(3..=6162).contains(&s) || !(3..=65535).contains(&c) || !(2..s).contains(&de) {
            return None;
        }
        let sid = r.take::<u16>(6160)?;
        let chars: Vec<char> = r.take::<u32>(c as usize)?.iter().map(|&u| char::from_u32(u)).collect::<Option<_>>()?;
        let cid = chars.iter().copied().enumerate().map(|(i, c)| (c, i)).collect();
        let table = r.take::<u16>(s as usize * 32)?;
        if sid.iter().any(|&i| i as u32 >= s) || table.iter().any(|&i| i as u32 >= c) {
            return None;
        }
        Some(Self {
            sid,
            cid,
            chars,
            table,
            de: de as usize,
            counts: r.floats(3)?,
            sound: Matrix8::read(r, s as usize, D)?,
            character: Matrix8::read(r, c as usize, 64)?,
            context: Linear::read(r, 64, D)?,
            blocks: (0..5).map(|i| Block::read(r, i == 2 || i == 4)).collect::<Option<_>>()?,
            norm: r.norm(D)?,
            output: Linear::read(r, D, 64)?,
            particle: Matrix8::read(r, s as usize, 48)?,
            classifier: [Linear::read(r, 416, 192)?, Linear::read(r, 192, 96)?, Linear::read(r, 96, 8)?],
            stats: Statistics::read(r)?,
        })
    }

    fn particles(&self, sounds: &[usize], pos: usize) -> [f32; 3] {
        let mut x = [0.; 416];
        let mut window = [0; 8];
        for (j, delta) in [-5isize, -4, -3, -2, -1, 1, 2, 3].into_iter().enumerate() {
            if let Some(&id) = pos.checked_add_signed(delta).and_then(|i| sounds.get(i)) {
                window[j] = id;
                self.particle.row(id, &mut x[48 * j..48 * j + 48]);
            }
        }
        for (i, j) in [4, 6].into_iter().enumerate() {
            if window[j] != 0 && window[j] == window[j - 1] {
                x[384 + i] = 4.;
            }
        }
        let mut a = self.classifier[0].apply(&x);
        simd::gelu(&mut a);
        let mut b = self.classifier[1].apply(&a);
        simd::gelu(&mut b);
        let y = self.classifier[2].apply(&b);
        std::array::from_fn(|j| 2. * y[j] - self.counts[j])
    }

    fn predict(&self, before: &[char], cells: &[Cell]) -> Option<Scores> {
        let sounds: Vec<_> = cells.iter().map(|c| self.sid.get(c.syl as usize).map(|&n| n as usize)).collect::<Option<_>>()?;
        if sounds.iter().any(|&i| i < 2) {
            return None;
        }
        let mut prior = vec![];
        for c in before {
            let id = self.cid.get(c).copied().unwrap_or(1);
            if id != 1 || (!prior.is_empty() && prior.last() != Some(&1)) {
                prior.push(id)
            }
        }
        let keep = 16.min(40usize.saturating_sub(cells.len()));
        let prior = &prior[prior.len().saturating_sub(keep)..];
        let mut emb = vec![0.; prior.len() * 64];
        for (&id, row) in prior.iter().zip(emb.chunks_exact_mut(64)) {
            self.character.row(id, row);
        }
        let mut x = self.context.apply(&emb);
        x.resize((prior.len() + sounds.len()) * D, 0.);
        for (&id, row) in sounds.iter().zip(x[prior.len() * D..].chunks_exact_mut(D)) {
            self.sound.row(id, row);
        }
        for block in &self.blocks {
            block.apply(&mut x);
        }
        let mut h = vec![0.; sounds.len() * D];
        simd::norm(&x[prior.len() * D..], &self.norm, &mut h);
        let values = self.output.apply(&h);
        let mut result = Vec::with_capacity(cells.len());
        for (i, (&s, row)) in sounds.iter().zip(values.chunks_exact(64)).enumerate() {
            let mut out = Vec::with_capacity(32);
            if s == self.de {
                out.extend(['的', '得', '地'].into_iter().zip(self.particles(&sounds, i)));
            } else {
                for &id in &self.table[32 * s..32 * s + 32] {
                    if id == 0 {
                        break;
                    }
                    let mut v = [0.; 64];
                    self.character.row(id as usize, &mut v);
                    out.push((self.chars[id as usize], simd::dot(&v, row)));
                }
            }
            out.sort_by(|a, b| b.1.total_cmp(&a.1));
            out.truncate(8);
            let best = out.first()?.1;
            for (_, v) in &mut out {
                *v = (*v - best).max(-8.);
            }
            result.push(out);
        }
        Some(result)
    }

    pub(super) fn run(&self, job: &Job, dec: &Decoder, model: &RerankModel, cache: &mut Cache) -> Option<Reranked> {
        if job.cells.len() >= 64 {
            return None;
        }
        let evidence = self.predict(&job.before, &job.cells)?;
        let mut cells: Vec<_> = job
            .before
            .iter()
            .rev()
            .take(6)
            .map_while(|&ch| Some(Cell { syl: dec.model.reading(ch)?, shown: Some(ch), hold: FROZEN, ..Default::default() }))
            .collect();
        cells.reverse();
        let offset = cells.len();
        cells.extend_from_slice(&job.cells);
        // 將前景改字代價換算為重排的基本代價 0.28 和斜率 0.24。
        for cell in &mut cells[offset..] {
            if cell.hold > 0. && cell.hold < FROZEN {
                cell.hold = 0.28 + (0.24 / crate::Config::default().hold) * cell.hold;
            }
        }
        let mut locks = job.locks.clone();
        for s in &mut locks {
            s.start += offset;
        }
        let phone = |i: usize, ch: char| evidence[i].iter().find(|x| x.0 == ch).map_or(-6., |x| x.1);
        // 廣義詞庫也要參與候選句搜尋，以免專有名詞在重排前就被排除。
        let bonus = |start: usize, len: usize| {
            let alone = start == offset && len == job.cells.len();
            match (len, alone) {
                (2, true) => 7.,
                (2, false) => 1.5,
                (_, true) => 14.,
                (_, false) => 6.,
            }
        };
        // 沒有前文時，在搜尋階段多採用注音模型的分數，並提高改字代價。
        // 最後評分只補足差額，讓注音模型的總權重維持 0.805。
        let (search_weight, change_cost) = if job.before.is_empty() { (0.70, 2.15) } else { (0.50, 2.0) };
        let search = |start: usize, text: &[char], word: u32| {
            let mut value =
                text.iter().enumerate().filter_map(|(j, &c)| (start + j).checked_sub(offset).map(|i| phone(i, c))).sum::<f32>() * search_weight;
            if text.len() >= 2 && start >= offset && dec.model.registered(word) {
                value += bonus(start, text.len()) * 0.4;
            }
            value
        };
        let mut paths = dec.decode_scored(&cells, &locks, if offset > 0 { 0 } else { job.ctx }, SENTENCES, search);
        paths.first()?;
        let (texts, indices) = rivals(&paths);
        let refs: Vec<_> = indices.iter().map(|&i| &texts[i][offset..]).collect();
        let scores = if refs.len() == 1 { vec![0.] } else { model.score(cache, &job.before, &refs)? };
        let choices = indices
            .iter()
            .zip(refs)
            .zip(scores)
            .map(|((&i, text), lm)| {
                let stats = self.stats.score(&cells[..offset], text);
                let mut score = paths[i].score + model.weight * lm + 0.787 * stats;
                for s in &paths[i].segs {
                    if s.start >= offset && !s.picked && dec.model.registered(s.word) {
                        score += bonus(s.start, s.len) * 0.6;
                    }
                }
                for (j, &ch) in text.iter().enumerate() {
                    let prior = dec.model.find(&[job.cells[j].syl], &[ch]).map_or(-14., |id| dec.model.uni(id).max(-14.));
                    score += (0.805 - search_weight) * phone(j, ch) - 0.805 * 0.661 * prior;
                }
                // 只在重排時增加改字代價，避免在搜尋前 16 句時丟掉必要修正。
                if i == 0 {
                    score += 0.5;
                }
                let changes = text.iter().zip(&job.cells).filter(|(ch, c)| c.hold > 0. && c.shown.is_some_and(|v| v != **ch)).count();
                score -= change_cost * changes as f32;
                Choice { index: i, score, stats, changes }
            });
        let mut keep = None;
        let mut edit = None;
        for choice in choices {
            let best = if choice.changes == 0 { &mut keep } else { &mut edit };
            if best.is_none_or(|prev: Choice| choice.score > prev.score) {
                *best = Some(choice);
            }
        }
        let best = match (keep, edit) {
            (Some(a), Some(b)) => choose(a, b, &texts, &paths, offset),
            (Some(v), None) | (None, Some(v)) => v.index,
            (None, None) => return None,
        };
        let mut segs = paths.swap_remove(best).segs;
        // 前文只用來評分，跨界詞只保留組字區的部分，不能改動游標之前的文字。
        segs.retain(|s| s.end() > offset);
        for seg in &mut segs {
            if seg.start < offset {
                let end = seg.end();
                seg.text.drain(..offset - seg.start);
                seg.len = seg.text.len();
                seg.start = offset;
                let syllables: Vec<_> = cells[offset..end].iter().map(|c| c.syl).collect();
                seg.word = dec.model.find(&syllables, &seg.text).unwrap_or(NO_WORD);
            }
            seg.start = seg.start - offset + job.start;
        }
        Some(Reranked { seq: job.seq, segs })
    }
}
