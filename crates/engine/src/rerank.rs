//! 川頁選字：用注音模型找候選，再用字級 Transformer 和相鄰字統計重排。
//!
//! 模型檔由 `scripts/phonetic_pack.py` 產生，以 memory-map 載入，各程式共用。
//! 計算需要 AVX2、FMA、F16C；CPU 沒有時 `RerankModel::load` 回傳 None，川頁照舊只用中文模型。
//!
//! 候選句大多只差幾個字，所以把所有句子疊成一棵樹，相同的開頭只算一次。
//! `Cache` 保留算過的字：多打一個音節時，只要計算新的字。
use crate::{
    decoder::{Cell, Decoder, Seg},
    model::Mapping,
};
use std::path::Path;
mod phonetic;

/// 參加重排的候選句數
const SENTENCES: usize = 16;
/// 字級 Transformer 的分數權重。其他分數由 phonetic 計算。
const WEIGHT: f32 = 1.614;

const MAGIC: u32 = u32::from_le_bytes(*b"CYRR");
const VERSION: u32 = 2;
/// 量化的一組輸入，與同時計算的輸出數
const GROUP: usize = 32;
const LANES: usize = 8;
/// 一組的長度：8 個 f16 縮放，加 32×8 個 4 位元權重
const GROUP_BYTES: usize = LANES * 2 + GROUP * LANES / 2;

const UNKNOWN: u32 = 1;
const START: u32 = 2;
/// 前文少於這麼多個漢字時，只看緊鄰的兩個字（和模型的訓練方式一致）
const LONG: usize = 4;
/// 保留的字超過這個數量時重新開始，記憶體最多約 10 MB
const MAX_NODES: usize = 300;

/// 一次重排的內容：剛打完一個音節的那一段（標點之間的字）
pub struct Job {
    seq: u64,
    start: usize,
    cells: Vec<Cell>,
    locks: Vec<Seg>,
    ctx: u32,
    before: Vec<char>,
}

/// 重排的結果，交給 `Editor::reranked`
pub struct Reranked {
    pub(crate) seq: u64,
    pub(crate) segs: Vec<Seg>,
}

impl Job {
    /// cells、locks 是整個緩衝區，at 是剛打的音節。ctx 與 before 是緩衝區之前的詞與文字
    pub(crate) fn new(seq: u64, cells: &[Cell], locks: &[Seg], at: usize, ctx: u32, before: &[char]) -> Job {
        let is_lit = |c: &Cell| c.lit.is_some();
        let start = cells[..at].iter().rposition(is_lit).map_or(0, |i| i + 1);
        let end = cells[at..].iter().position(is_lit).map_or(cells.len(), |i| at + i);
        let inside = |s: &&Seg| s.start >= start && s.start < end;
        Job {
            seq,
            start,
            cells: cells[start..end].to_vec(),
            locks: locks.iter().filter(inside).map(|s| Seg { start: s.start - start, ..s.clone() }).collect(),
            ctx: if start == 0 { ctx } else { 0 },
            before: before.iter().copied().chain(cells[..start].iter().filter_map(|c| c.shown)).collect(),
        }
    }

    /// 在背景執行緒執行。沒有可以比較的句子時為 None
    pub fn run(&self, dec: &Decoder, model: &RerankModel, cache: &mut Cache) -> Option<Reranked> {
        if let Some(net) = &model.phonetic {
            return net.run(self, dec, model, cache);
        }
        let mut paths = dec.decode_n(&self.cells, &self.locks, self.ctx, SENTENCES);
        let (texts, rivals) = rivals(&paths);
        if rivals.len() < 2 {
            return None;
        }
        let scores = model.score(cache, &self.before, &rivals.iter().map(|&i| &texts[i][..]).collect::<Vec<_>>())?;
        let total = |(&i, lm): (&usize, f32)| (i, paths[i].score + model.weight * lm);
        // 同分時取解碼器的順序
        let (best, _) = rivals.iter().zip(scores).map(total).reduce(|a, b| if a.1 < b.1 { b } else { a })?;
        let mut segs = paths.swap_remove(best).segs;
        segs.iter_mut().for_each(|s| s.start += self.start);
        Some(Reranked { seq: self.seq, segs })
    }
}

// ---------------------------------------------------------------- 模型檔
struct Matrix {
    data: &'static [u8],
    inputs: usize,
}

struct Norm {
    scale: &'static [f32],
    shift: &'static [f32],
}

struct Layer {
    ln1: Norm,
    qkv_b: &'static [f32],
    proj_b: &'static [f32],
    ln2: Norm,
    fc1_b: &'static [f32],
    fc2_b: &'static [f32],
    qkv: Matrix,
    proj: Matrix,
    fc1: Matrix,
    fc2: Matrix,
}

pub struct RerankModel {
    /// 預設是 WEIGHT；評測工具會改
    pub weight: f32,
    _file: Mapping,
    heads: usize,
    width: usize,
    /// 一句最多的 token 數
    context: usize,
    vocab: usize,
    /// 由小到大；第 i 個字的編號是 i + 3
    chars: &'static [u32],
    positions: &'static [f32],
    last: Norm,
    layers: Vec<Layer>,
    embedding: Matrix,
    phonetic: Option<phonetic::Phonetic>,
}

struct Reader<'a> {
    file: &'a Mapping,
    at: u64,
}

/// 每條路徑的文字，以及可以比較的路徑。
/// 使用者教過的詞不參加比較：換掉它的句子一律不選
fn rivals(paths: &[crate::decoder::Path]) -> (Vec<Vec<char>>, Vec<usize>) {
    let texts: Vec<Vec<char>> = paths.iter().map(|p| p.segs.iter().flat_map(|s| &s.text).copied().collect()).collect();
    let Some(first) = paths.first() else { return (texts, Vec::new()) };
    let kept = (0..paths.len()).filter(|&i| first.learned.iter().all(|r| texts[i][r.clone()] == texts[0][r.clone()])).collect();
    (texts, kept)
}

impl Reader<'_> {
    fn take<T: crate::model::Pod>(&mut self, n: usize) -> Option<&'static [T]> {
        let x = self.file.slice(self.at, n)?;
        self.at += std::mem::size_of_val(x) as u64;
        Some(x)
    }

    fn floats(&mut self, n: usize) -> Option<&'static [f32]> {
        self.take(n)
    }

    fn norm(&mut self, n: usize) -> Option<Norm> {
        Some(Norm { scale: self.floats(n)?, shift: self.floats(n)? })
    }

    fn matrix(&mut self, inputs: usize, outputs: usize) -> Option<Matrix> {
        let n = outputs.div_ceil(LANES) * (inputs / GROUP) * GROUP_BYTES;
        Some(Matrix { data: self.take(n)?, inputs })
    }
}

impl RerankModel {
    /// 只讀川頁的第 2 版，輸入法用這個
    pub fn load(path: &Path) -> Option<RerankModel> {
        Self::open(path, VERSION)
    }

    /// 也讀第 1 版：只有字級模型，例如舊版會意轉換檔。只給評測工具使用
    pub fn load_legacy(path: &Path) -> Option<RerankModel> {
        Self::open(path, 1)
    }

    fn open(path: &Path, oldest: u32) -> Option<RerankModel> {
        if !simd::available() {
            return None;
        }
        let file = Mapping::open(path)?;
        let &[MAGIC, version, layers, heads, width, context, vocab] = file.slice::<u32>(0, 7)? else { return None };
        if !(oldest..=VERSION).contains(&version) {
            return None;
        }
        let [heads, width, context, vocab] = [heads, width, context, vocab].map(|x| x as usize);
        // 上限只用來避免損壞的檔案造成溢位或過大的配置
        let sane = layers <= 64 && (1..=64).contains(&heads) && (GROUP..=4096).contains(&width) && (8..=4096).contains(&context);
        if !sane || !(5..=100_000).contains(&vocab) || width % GROUP != 0 || width % (heads * LANES) != 0 {
            return None;
        }
        let chars = file.slice(64, vocab - 4)?;
        let mut r = Reader { file: &file, at: 64 + 4 * chars.len() as u64 };
        let positions = r.floats(context * width)?;
        let last = r.norm(width)?;
        let mut vectors = Vec::new();
        for _ in 0..layers {
            vectors.push((r.norm(width)?, r.floats(3 * width)?, r.floats(width)?, r.norm(width)?, r.floats(4 * width)?, r.floats(width)?));
        }
        let embedding = r.matrix(width, vocab)?;
        let mut all = Vec::new();
        for (ln1, qkv_b, proj_b, ln2, fc1_b, fc2_b) in vectors {
            let (qkv, proj) = (r.matrix(width, 3 * width)?, r.matrix(width, width)?);
            let (fc1, fc2) = (r.matrix(width, 4 * width)?, r.matrix(4 * width, width)?);
            all.push(Layer { ln1, qkv_b, proj_b, ln2, fc1_b, fc2_b, qkv, proj, fc1, fc2 });
        }
        let phonetic = if version == VERSION { Some(phonetic::Phonetic::read(&mut r)?) } else { None };
        if r.at != file.len() as u64 {
            return None;
        }
        let weight = if phonetic.is_some() { WEIGHT } else { 1.3 };
        Some(RerankModel { weight, heads, width, context, vocab, chars, positions, last, layers: all, embedding, phonetic, _file: file })
    }

    fn token(&self, c: char) -> u32 {
        self.chars.binary_search(&(c as u32)).map_or(UNKNOWN, |i| i as u32 + 3)
    }

    /// 模型看到的前文：漢字，加上代表標點與英數的分隔。len 是候選句的長度
    fn prefix(&self, before: &[char], len: usize) -> Vec<u32> {
        // 長度分段決定，句子變長時才不會每個音節都要重算前文
        let room = self.context - 1;
        let keep = [room / 4, room * 5 / 8].into_iter().find(|n| len <= *n).map_or(room.saturating_sub(len), |n| room - n);
        let separator = self.vocab as u32 - 1;
        let mut out = Vec::new();
        for &c in before {
            if is_han(c) {
                out.push(self.token(c));
            } else if out.last().is_some_and(|&t| t != separator) {
                out.push(separator);
            }
        }
        out.drain(..out.len().saturating_sub(keep));
        let blank = out.iter().take_while(|t| **t == separator).count();
        out.drain(..blank);
        let han = out.iter().filter(|t| **t != separator).count();
        if han < LONG {
            let near = before.iter().rev().take(2.min(keep)).take_while(|c| is_han(**c)).count();
            out = before[before.len() - near..].iter().map(|&c| self.token(c)).collect();
        }
        out
    }

    /// 先計算前文，之後的重排才會快
    pub fn warm(&self, cache: &mut Cache, before: &[char]) {
        cache.nodes.clear();
        self.descend(cache, &self.prefix(before, 1), None);
        self.compute(cache);
    }

    /// 每一句的 ln P(句子 | 前文)，只計入各句不同的部分。各句長度相同；太長時為 None
    pub fn score(&self, cache: &mut Cache, before: &[char], sentences: &[&[char]]) -> Option<Vec<f32>> {
        let len = sentences.first()?.len();
        if len == 0 || len >= 64 || sentences.iter().any(|s| s.len() != len) {
            return None;
        }
        // 從右邊分段，讓穩定模式下仍可改動的末尾幾字保有前文。
        if len >= self.context {
            let mut total = vec![0.; sentences.len()];
            for end in (1..=len).rev().step_by(self.context - 1) {
                let start = end.saturating_sub(self.context - 1);
                let parts: Vec<_> = sentences.iter().map(|s| &s[start..end]).collect();
                let left = if start == 0 { before } else { &[] };
                if parts.iter().any(|s| *s != parts[0]) {
                    for (x, y) in total.iter_mut().zip(self.score(cache, left, &parts)?) {
                        *x += y;
                    }
                }
            }
            return Some(total);
        }
        let same = (0..len).find(|&i| sentences.iter().any(|s| s[i] != sentences[0][i])).unwrap_or(len);
        let prefix = self.prefix(before, len);
        if cache.nodes.len() + sentences.len() * (len - same) > MAX_NODES {
            cache.nodes.clear();
        }
        let root = self.descend(cache, &prefix, None);
        let paths: Vec<Vec<(usize, u32)>> = sentences
            .iter()
            .map(|s| {
                let mut at = root;
                let mut path = Vec::new();
                for (i, &c) in s.iter().enumerate() {
                    let t = self.token(c);
                    if i >= same {
                        path.push((at, t));
                    }
                    if i + 1 < len {
                        at = self.descend(cache, &[t], Some(at)); // 最後一個字的後面不用算
                    }
                }
                path
            })
            .collect();
        self.compute(cache);
        let parents = paths.iter().flatten().map(|p| p.0);
        self.normalize(cache, parents);
        let mut row = vec![0.0; self.width];
        let mut sum = |path: &Vec<(usize, u32)>| {
            let log_p = |&(at, t): &(usize, u32)| {
                self.embedding.row(t as usize, &mut row);
                simd::dot(&cache.hidden[at * self.width..][..self.width], &row) - cache.nodes[at].log_z.unwrap_or(0.0)
            };
            path.iter().map(log_p).sum()
        };
        Some(paths.iter().map(&mut sum).collect())
    }

    /// 從 from（None = 句首）沿著 tokens 往下走，沒有的節點就加入，回傳最後的節點
    fn descend(&self, cache: &mut Cache, tokens: &[u32], from: Option<usize>) -> usize {
        let mut at = from.unwrap_or_else(|| {
            if cache.nodes.is_empty() {
                cache.nodes.push(Node { token: START, parent: 0, depth: 0, log_z: None });
                cache.done = 0;
            }
            0
        });
        for &token in tokens {
            let next = (1..cache.nodes.len()).find(|&i| cache.nodes[i].parent == at && cache.nodes[i].token == token);
            at = next.unwrap_or_else(|| {
                cache.nodes.push(Node { token, parent: at, depth: cache.nodes[at].depth + 1, log_z: None });
                cache.nodes.len() - 1
            });
        }
        at
    }

    /// 計算還沒算過的節點
    fn compute(&self, cache: &mut Cache) {
        let (d, first, total) = (self.width, cache.done, cache.nodes.len());
        let n = total - first;
        if n == 0 {
            return;
        }
        let stride = 2 * d * self.layers.len();
        cache.kv.resize(total * stride, 0.0);
        cache.hidden.resize(total * d, 0.0);
        // 每個節點看得到的字：自己和祖先
        let mut paths = Vec::with_capacity(n);
        let mut x = vec![0.0; n * d];
        for (i, x) in (first..total).zip(x.chunks_exact_mut(d)) {
            let node = &cache.nodes[i];
            self.embedding.row(node.token as usize, x);
            simd::add(x, &self.positions[node.depth * d..][..d]);
            let mut path = vec![i];
            while path[path.len() - 1] != 0 {
                path.push(cache.nodes[path[path.len() - 1]].parent);
            }
            paths.push(path);
        }
        let (mut normed, mut wide, mut y) = (vec![0.0; n * d], vec![0.0; n * 4 * d], vec![0.0; n * d]);
        let mut input = Input::default();
        for (l, layer) in self.layers.iter().enumerate() {
            simd::norm(&x, &layer.ln1, &mut normed);
            let qkv = &mut wide[..n * 3 * d];
            layer.qkv.apply(&mut input, &normed, layer.qkv_b, qkv);
            for (i, qkv) in (first..total).zip(qkv.chunks_exact(3 * d)) {
                cache.kv[i * stride + 2 * l * d..][..2 * d].copy_from_slice(&qkv[d..]);
            }
            for ((path, qkv), y) in paths.iter().zip(qkv.chunks_exact(3 * d)).zip(y.chunks_exact_mut(d)) {
                self.attend(&cache.kv, 2 * l * d, stride, path, &qkv[..d], y);
            }
            layer.proj.apply(&mut input, &y, layer.proj_b, &mut normed);
            simd::add(&mut x, &normed);
            simd::norm(&x, &layer.ln2, &mut normed);
            layer.fc1.apply(&mut input, &normed, layer.fc1_b, &mut wide);
            simd::gelu(&mut wide);
            layer.fc2.apply(&mut input, &wide, layer.fc2_b, &mut y);
            simd::add(&mut x, &y);
        }
        simd::norm(&x, &self.last, &mut cache.hidden[first * d..]);
        cache.done = total;
    }

    fn attend(&self, kv: &[f32], layer: usize, stride: usize, path: &[usize], q: &[f32], out: &mut [f32]) {
        let (d, size) = (self.width, self.width / self.heads);
        let unit = 1.0 / (size as f32).sqrt();
        let mut weights = vec![0.0; path.len()];
        out.fill(0.0);
        for h in (0..d).step_by(size) {
            let mut top = f32::MIN;
            for (w, &at) in weights.iter_mut().zip(path) {
                *w = unit * simd::dot(&q[h..h + size], &kv[at * stride + layer + h..][..size]);
                top = top.max(*w);
            }
            weights.iter_mut().for_each(|w| *w = (*w - top).exp());
            let sum: f32 = weights.iter().sum();
            for (w, &at) in weights.iter().zip(path) {
                simd::add_scaled(&mut out[h..h + size], &kv[at * stride + layer + d + h..][..size], w / sum);
            }
        }
    }

    /// 算出這些節點的 ln Σ exp，之後才能得到下一個字的機率
    fn normalize(&self, cache: &mut Cache, nodes: impl Iterator<Item = usize>) {
        let mut todo: Vec<usize> = nodes.filter(|&i| cache.nodes[i].log_z.is_none()).collect();
        todo.sort_unstable();
        todo.dedup();
        let x: Vec<f32> = todo.iter().flat_map(|i| &cache.hidden[i * self.width..][..self.width]).copied().collect();
        let outputs = self.vocab.next_multiple_of(LANES);
        let mut logits = vec![0.0; todo.len() * outputs];
        self.embedding.apply(&mut Input::default(), &x, &[], &mut logits);
        for (i, logits) in todo.into_iter().zip(logits.chunks_exact(outputs)) {
            cache.nodes[i].log_z = Some(simd::log_sum_exp(&logits[..self.vocab]));
        }
    }
}

/// 算過的字。`Default` 是空的，不佔記憶體
#[derive(Default)]
pub struct Cache {
    /// 樹：0 是句首，父節點都在子節點之前
    nodes: Vec<Node>,
    /// 前 done 個節點已經算完
    done: usize,
    /// 每個節點每一層的 key 與 value
    kv: Vec<f32>,
    /// 每個節點最後的向量
    hidden: Vec<f32>,
}

struct Node {
    token: u32,
    parent: usize,
    depth: usize,
    log_z: Option<f32>,
}

/// 與模型的訓練資料相同的漢字範圍
fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3007 | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF | 0x2A700..=0x2EBEF | 0x2F800..=0x2FA1F | 0x30000..=0x3134F)
}

// ---------------------------------------------------------------- 計算
/// 量化成 8 位元的輸入
#[derive(Default)]
struct Input {
    values: Vec<i8>,
    /// 每組的縮放，與「8 × 總和」：權重存成加 8 的值，計算後要減掉
    groups: Vec<(f32, i32)>,
}

impl Matrix {
    /// out = x·W + bias；x 有好幾列時一起算，權重只要讀一次
    fn apply(&self, input: &mut Input, x: &[f32], bias: &[f32], out: &mut [f32]) {
        let rows = x.len() / self.inputs;
        if rows == 0 {
            return;
        }
        let groups = self.inputs / GROUP;
        simd::quantize(x, input);
        let outputs = out.len() / rows;
        for (b, block) in self.data.chunks_exact(groups * GROUP_BYTES).enumerate() {
            let bias = bias.get(b * LANES..).and_then(|b| b.first_chunk::<LANES>()).unwrap_or(&[0.0; LANES]);
            simd::blocks(block, &input.values, &input.groups, bias, &mut out[b * LANES..], outputs);
        }
    }

    /// 解出一個輸出的全部權重；用來查字向量
    fn row(&self, i: usize, out: &mut [f32]) {
        let groups = self.inputs / GROUP;
        let block = &self.data[i / LANES * groups * GROUP_BYTES..][..groups * GROUP_BYTES];
        let lane = i % LANES;
        for (g, out) in block.chunks_exact(GROUP_BYTES).zip(out.chunks_exact_mut(GROUP)) {
            let scale = half(u16::from_le_bytes([g[2 * lane], g[2 * lane + 1]]));
            for (k, out) in out.iter_mut().enumerate() {
                let byte = g[2 * LANES + k / 8 * GROUP + 4 * lane + k % 4];
                let q = if k % 8 < 4 { byte & 15 } else { byte >> 4 };
                *out = scale * (q as f32 - 8.0);
            }
        }
    }
}

/// f16 → f32。縮放都是正數
fn half(x: u16) -> f32 {
    let (exp, frac) = ((x >> 10 & 31) as i32, (x & 1023) as f32 / 1024.0);
    if exp == 0 { frac * 2f32.powi(-14) } else { (1.0 + frac) * 2f32.powi(exp - 15) }
}

/// 只有 `available` 為 true 時才會有 `RerankModel`，所以其他函式都可以直接使用 AVX2
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod simd {
    use super::{GROUP, GROUP_BYTES, Input, LANES, Norm};
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    pub fn available() -> bool {
        is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c")
    }

    /// 對外的安全函式：確認長度後，呼叫使用 AVX2 的版本
    macro_rules! avx2 {
        ($($(#[$doc:meta])* pub fn $name:ident($($x:ident: $t:ty),*) $(-> $r:ty)? $body:block)*) => {$(
            $(#[$doc])*
            pub fn $name($($x: $t),*) $(-> $r)? {
                #[target_feature(enable = "avx2,fma,f16c")]
                fn inner($($x: $t),*) $(-> $r)? $body
                // SAFETY: RerankModel::load 已確認 CPU 支援
                unsafe { inner($($x),*) }
            }
        )*};
    }

    #[target_feature(enable = "avx2,fma")]
    fn load(x: &[f32; 8]) -> __m256 {
        // SAFETY: 陣列剛好 32 bytes
        unsafe { _mm256_loadu_ps(x.as_ptr()) }
    }

    #[target_feature(enable = "avx2,fma")]
    fn store(x: &mut [f32; 8], v: __m256) {
        // SAFETY: 陣列剛好 32 bytes
        unsafe { _mm256_storeu_ps(x.as_mut_ptr(), v) }
    }

    #[target_feature(enable = "avx2,fma")]
    fn sum(v: __m256) -> f32 {
        let mut x = [0.0; 8];
        store(&mut x, v);
        x.iter().sum()
    }

    /// e^x；x 限制在不會溢位的範圍。誤差約 1e-7
    #[target_feature(enable = "avx2,fma")]
    fn exp(x: __m256) -> __m256 {
        let c = |v| _mm256_set1_ps(v);
        let x = _mm256_max_ps(_mm256_min_ps(x, c(88.0)), c(-87.0));
        let n = _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(_mm256_mul_ps(x, c(std::f32::consts::LOG2_E)));
        let r = _mm256_fnmadd_ps(n, c(0.693_359_4), x);
        let r = _mm256_fnmadd_ps(n, c(-2.121_944_4e-4), r);
        let mut p = c(1.0 / 720.0);
        for k in [1.0 / 120.0, 1.0 / 24.0, 1.0 / 6.0, 0.5, 1.0, 1.0] {
            p = _mm256_fmadd_ps(p, r, c(k));
        }
        let power = _mm256_slli_epi32::<23>(_mm256_add_epi32(_mm256_cvtps_epi32(n), _mm256_set1_epi32(127)));
        _mm256_mul_ps(p, _mm256_castsi256_ps(power))
    }

    /// 共用解開的 4 位元權重，分別累加 N 列輸入與 8 個輸出的內積。
    #[inline]
    #[target_feature(enable = "avx2,fma,f16c")]
    fn tile<const N: usize>(weights: &[[u8; GROUP_BYTES]], inputs: &[[i8; GROUP]], scales: &[(f32, i32)], bias: &[f32; LANES], out: &mut [f32], stride: usize) {
        let width = weights.len();
        let (low, ones) = (_mm256_set1_epi8(15), _mm256_set1_epi16(1));
        let mut sums = [load(bias); N];
        for (j, g) in weights.iter().enumerate() {
            let mut totals = [_mm256_setzero_si256(); N];
            for m in 0..GROUP / 8 {
                // SAFETY: g 有 16 bytes 的縮放，後面是 4 段各 32 bytes 的權重。
                let w = unsafe { _mm256_loadu_si256(g.as_ptr().add(2 * LANES + 32 * m).cast()) };
                let high = _mm256_and_si256(_mm256_srli_epi16::<4>(w), low);
                let lo = _mm256_and_si256(w, low);
                for r in 0..N {
                    let x = &inputs[r * width + j];
                    // SAFETY: x 有 32 bytes，m 為 0 到 3。
                    let (a, b) = unsafe {
                        let p = x.as_ptr().add(8 * m).cast::<i32>();
                        (p.read_unaligned(), p.add(1).read_unaligned())
                    };
                    // 每次最多 15×127×2，加 8 次不會超過 i16。
                    totals[r] = _mm256_add_epi16(totals[r], _mm256_maddubs_epi16(lo, _mm256_set1_epi32(a)));
                    totals[r] = _mm256_add_epi16(totals[r], _mm256_maddubs_epi16(high, _mm256_set1_epi32(b)));
                }
            }
            // SAFETY: g 的開頭是 16 bytes 的縮放。
            let weight = _mm256_cvtph_ps(unsafe { _mm_loadu_si128(g.as_ptr().cast()) });
            for r in 0..N {
                let (scale, shift) = scales[r * width + j];
                let total = _mm256_sub_epi32(_mm256_madd_epi16(totals[r], ones), _mm256_set1_epi32(shift));
                sums[r] = _mm256_fmadd_ps(_mm256_cvtepi32_ps(total), _mm256_mul_ps(weight, _mm256_set1_ps(scale)), sums[r]);
            }
        }
        for (r, value) in sums.into_iter().enumerate() {
            store(out[r * stride..].first_chunk_mut().unwrap(), value);
        }
    }

    // 保留輸入的位元排列。逐項轉型可避免未啟用 LTO 時在內層迴圈呼叫 array::map。
    #[inline]
    fn packed([a, b, c, d]: [i8; 4]) -> i32 {
        i32::from_le_bytes([a as u8, b as u8, c as u8, d as u8])
    }

    /// 每 16 個輸入分成四組，讓 CPU 同時累加四組互不相依的整數乘積。
    #[target_feature(enable = "avx2,avxvnni,fma")]
    fn vnni_rows(w: &[u8], input: &[i8], out: &mut [f32], scales: &[f32], stride: usize) {
        let weights = w.as_chunks::<128>().0;
        for ((src, dst), &scale) in input.chunks_exact(w.len() / LANES).zip(out.chunks_mut(stride)).zip(scales) {
            let mut acc = [_mm256_setzero_si256(); 4];
            for (block, x) in weights.iter().zip(src.as_chunks::<16>().0) {
                for (j, sum) in acc.iter_mut().enumerate() {
                    // SAFETY: block 固定有四組 32 bytes，載入時不要求對齊。
                    let a = unsafe { _mm256_loadu_si256(block.as_chunks::<32>().0[j].as_ptr().cast()) };
                    let b = _mm256_set1_epi32(packed(x.as_chunks::<4>().0[j]));
                    // 指令的第一組乘數無符號，所以把權重的正負號移到輸入。
                    *sum = _mm256_dpbusd_avx_epi32(*sum, _mm256_abs_epi8(a), _mm256_sign_epi8(b, a));
                }
            }
            let sum = _mm256_add_epi32(_mm256_add_epi32(acc[0], acc[1]), _mm256_add_epi32(acc[2], acc[3]));
            store(dst.first_chunk_mut().unwrap(), _mm256_mul_ps(_mm256_cvtepi32_ps(sum), _mm256_set1_ps(scale)));
        }
    }

    pub fn linear8_rows(w: &[u8], input: &[i8], out: &mut [f32], scales: &[f32], stride: usize) {
        if w.len().is_multiple_of(16 * LANES) && is_x86_feature_detected!("avxvnni") {
            // SAFETY: 載入模型時已檢查 AVX2、FMA。這裡另檢查 AVX-VNNI。
            unsafe { vnni_rows(w, input, out, scales, stride) };
        } else {
            for ((src, dst), &scale) in input.chunks_exact(w.len() / LANES).zip(out.chunks_mut(stride)).zip(scales) {
                linear8(w, src, dst, scale);
            }
        }
    }

    avx2! {
        /// 四個相鄰輸入對八個輸出，權重和輸入皆為 -127..127。
        pub fn linear8(w: &[u8], input: &[i8], out: &mut [f32], scale: f32) {
            let mut acc = _mm256_setzero_si256();
            for (block, x) in w.as_chunks::<32>().0.iter().zip(input.as_chunks::<4>().0) {
                // SAFETY: block 固定為 32 bytes，不要求對齊。
                let a = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
                let b = _mm256_set1_epi32(packed(*x));
                let pair = _mm256_maddubs_epi16(_mm256_abs_epi8(a), _mm256_sign_epi8(b, a));
                acc = _mm256_add_epi32(acc, _mm256_madd_epi16(pair, _mm256_set1_epi16(1)));
            }
            store(out.first_chunk_mut().unwrap(), _mm256_mul_ps(_mm256_cvtepi32_ps(acc), _mm256_set1_ps(scale)));
        }

        pub fn dot(a: &[f32], b: &[f32]) -> f32 {
            let mut s = _mm256_setzero_ps();
            for (a, b) in a.as_chunks().0.iter().zip(b.as_chunks().0) {
                s = _mm256_fmadd_ps(load(a), load(b), s);
            }
            sum(s)
        }

        pub fn add(a: &mut [f32], b: &[f32]) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }

        pub fn add_scaled(a: &mut [f32], b: &[f32], k: f32) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += k * b);
        }

        /// 逐列 LayerNorm
        pub fn norm(x: &[f32], n: &Norm, out: &mut [f32]) {
            let d = n.scale.len();
            for (x, out) in x.chunks_exact(d).zip(out.chunks_exact_mut(d)) {
                let one = [1.0; 8];
                let mut s = _mm256_setzero_ps();
                for x in x.as_chunks().0 {
                    s = _mm256_fmadd_ps(load(x), load(&one), s);
                }
                let mean = sum(s) / d as f32;
                let mut s = _mm256_setzero_ps();
                for x in x.as_chunks().0 {
                    let v = _mm256_sub_ps(load(x), _mm256_set1_ps(mean));
                    s = _mm256_fmadd_ps(v, v, s);
                }
                let k = 1.0 / (sum(s) / d as f32 + 1e-5).sqrt();
                for (((out, x), scale), shift) in out.iter_mut().zip(x).zip(n.scale).zip(n.shift) {
                    *out = (x - mean) * k * scale + shift;
                }
            }
        }

        /// GELU 的 tanh 近似：x · sigmoid(2·√(2/π)·(x + 0.044715·x³))
        pub fn gelu(x: &mut [f32]) {
            let c = |v| _mm256_set1_ps(v);
            for x in x.as_chunks_mut().0 {
                let v = load(x);
                let z = _mm256_mul_ps(v, _mm256_fmadd_ps(_mm256_mul_ps(v, v), c(0.044715), c(1.0)));
                let e = exp(_mm256_mul_ps(z, c(-1.595_769_2)));
                store(x, _mm256_div_ps(v, _mm256_add_ps(e, c(1.0))));
            }
        }

        pub fn log_sum_exp(x: &[f32]) -> f32 {
            let (chunks, rest) = x.as_chunks();
            let mut peak = _mm256_set1_ps(f32::MIN);
            for row in chunks {
                peak = _mm256_max_ps(load(row), peak);
            }
            let mut lanes = [0.; LANES];
            store(&mut lanes, peak);
            let top = lanes.iter().chain(rest).copied().fold(f32::MIN, f32::max);
            let mut s = _mm256_setzero_ps();
            for x in chunks {
                s = _mm256_add_ps(s, exp(_mm256_sub_ps(load(x), _mm256_set1_ps(top))));
            }
            top + (sum(s) + rest.iter().map(|x| (x - top).exp()).sum::<f32>()).ln()
        }

        /// 每組各自量化到 -127～127
        pub fn quantize(x: &[f32], out: &mut Input) {
            out.values.resize(x.len(), 0);
            out.groups.clear();
            for (x, q) in x.chunks_exact(GROUP).zip(out.values.chunks_exact_mut(GROUP)) {
                let top = x.iter().fold(1e-9f32, |a, b| a.max(b.abs()));
                let k = 127.0 / top;
                let mut total = 0;
                for (q, x) in q.iter_mut().zip(x) {
                    *q = (x * k).round_ties_even() as i8;
                    total += *q as i32;
                }
                out.groups.push((top / 127.0, 8 * total));
            }
        }

        pub fn blocks(block: &[u8], x: &[i8], groups: &[(f32, i32)], bias: &[f32; LANES], out: &mut [f32], stride: usize) {
            // 一次處理 3 列。剩餘的 1 或 2 列各自計算，不需要補零。
            const BATCH: usize = 3;
            let weights = block.as_chunks::<GROUP_BYTES>().0;
            let width = weights.len();
            let inputs = x.as_chunks::<GROUP>().0;
            let rows = inputs.len() / width;
            let mut first = 0;
            while first + BATCH <= rows {
                tile::<BATCH>(weights, &inputs[first * width..], &groups[first * width..], bias, &mut out[first * stride..], stride);
                first += BATCH;
            }
            for i in first..rows {
                tile::<1>(weights, &inputs[i * width..], &groups[i * width..], bias, &mut out[i * stride..], stride);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int8_rows_match_signed_dot_products_and_leave_other_outputs_alone() {
        if !simd::available() {
            return;
        }
        const STRIDE: usize = 3 * LANES;
        // 12 和 20 不是 16 的倍數，即使 CPU 有 AVX-VNNI 也必須保留末尾輸入。
        for width in [12, 16, 20, 64, 96, 192, 384, 416, 576] {
            let weights: Vec<u8> = (0..width * LANES).map(|i| match i / 4 % LANES {
                0 => 127,
                1 => (-127i8) as u8,
                _ => ((i * 73 % 255) as i32 - 127) as u8,
            }).collect();
            for rows in 0..=11 {
                let x: Vec<i8> = (0..width * rows).map(|i| match i / width {
                    0 => 127,
                    1 => -127,
                    _ => ((i * 29 % 255) as i32 - 127) as i8,
                }).collect();
                let scales: Vec<_> = (0..rows).map(|i| (i + 1) as f32 / 73.).collect();
                let mut y = vec![42.; rows * STRIDE];
                // 模擬最後八個輸出。最後一列在這八個輸出之後就結束。
                let offset = y.len().min(STRIDE - LANES);
                simd::linear8_rows(&weights, &x, &mut y[offset..], &scales, STRIDE);
                for (r, row) in y.chunks_exact(STRIDE).enumerate() {
                    assert_eq!(&row[..STRIDE - LANES], &[42.; STRIDE - LANES]);
                    let mut fallback = [0.; LANES];
                    simd::linear8(&weights, &x[r * width..][..width], &mut fallback, scales[r]);
                    for lane in 0..LANES {
                        let dot: i32 = (0..width).map(|j| {
                            let w = weights[(j / 4 * LANES + lane) * 4 + j % 4] as i8;
                            i32::from(w) * i32::from(x[r * width + j])
                        }).sum();
                        let expected = dot as f32 * scales[r];
                        assert_eq!(row[STRIDE - LANES + lane], expected, "width={width} rows={rows} row={r} lane={lane}");
                        assert_eq!(fallback[lane], expected);
                    }
                }
            }
        }
    }

    #[test]
    fn batched_dot_matches_unpacked_weights_including_partial_batches() {
        if !simd::available() {
            return;
        }
        const WIDTH: usize = GROUP * 2;
        const STRIDE: usize = LANES * 2;
        static PACKED: [u8; GROUP_BYTES * 2] = {
            let mut data = [255; GROUP_BYTES * 2];
            let mut i = 0;
            while i < LANES {
                data[2 * i] = 0;
                data[2 * i + 1] = 0x3c; // 1
                data[GROUP_BYTES + 2 * i] = 0;
                data[GROUP_BYTES + 2 * i + 1] = 0x38; // 0.5
                i += 1;
            }
            i = GROUP_BYTES + 2 * LANES;
            while i < data.len() {
                data[i] = (i * 37) as u8;
                i += 1;
            }
            data
        };
        let matrix = Matrix { inputs: WIDTH, data: &PACKED };
        let bias = std::array::from_fn(|i| i as f32);
        for rows in 1..=8 {
            let x: Vec<f32> = (0..rows * WIDTH).map(|i| match i / WIDTH {
                0 => 127.,
                1 => -127.,
                r => ((i * 23 % 255) as f32 - 127.) * r as f32,
            }).collect();
            let mut input = Input::default();
            simd::quantize(&x, &mut input);
            let mut out = vec![42.; rows * STRIDE];
            simd::blocks(&PACKED, &input.values, &input.groups, &bias, &mut out, STRIDE);
            for (r, row) in out.chunks_exact(STRIDE).enumerate() {
                assert_eq!(&row[LANES..], &[42.; LANES]);
                for lane in 0..LANES {
                    let mut weights = [0.; WIDTH];
                    matrix.row(lane, &mut weights);
                    let mut expected = bias[lane];
                    for (j, w) in weights.chunks_exact(GROUP).enumerate() {
                        let g = r * (WIDTH / GROUP) + j;
                        let dot: f32 = w.iter().zip(&input.values[g * GROUP..]).map(|(a, &b)| a * b as f32).sum();
                        expected = dot.mul_add(input.groups[g].0, expected);
                    }
                    assert_eq!(row[lane], expected, "rows={rows} row={r} lane={lane}");
                }
            }
        }
    }

    #[test]
    fn log_sum_exp_includes_the_last_partial_vector() {
        if !simd::available() {
            return;
        }
        for len in [1, 7, 8, 9, 63, 8192] {
            for peak in [0, len - 1] {
                let mut x = vec![-103.; len];
                x[peak] = -100.;
                let expected = -100. + (1. + (len - 1) as f64 * (-3f64).exp()).ln();
                assert!((simd::log_sum_exp(&x) as f64 - expected).abs() < 1e-5);
            }
        }
    }
}
