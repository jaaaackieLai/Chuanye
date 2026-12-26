//! 詞格 Viterbi 解碼，內含「已顯示字不輕易變動」的穩定項。
use crate::{
    bpmf::Syl,
    model::Model,
    userdict::{UserDict, UserWord, no_words},
};
use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::{BinaryHeap, HashSet},
    ops::Range,
};

/// hold >= FROZEN 表示此位置的字禁止改變
pub const FROZEN: f32 = 1e6;
pub const NO_WORD: u32 = u32::MAX;
/// 用哪一個要看說的是誰，不能從一次改正推論到其他句子
pub(crate) const PRONOUNS: &str = "他她它牠祂你妳";

/// 每個 span 保留的詞典候選數
const MAX_PER_SPAN: usize = 48;
/// 詞典外使用者詞的 unigram log-prob
const USER_WORD_LP: f32 = -8.5;
const PHRASE_BOOST: f32 = 2.0;
const PHRASE_FLOOR: f32 = -7.5;
const CTX_BOOST: f32 = 2.5;
const STREAK_BOOST: f32 = 0.5;
/// 前一個字和改正時相同，後一個音不同
const PREV_BONUS: f32 = 2.5;
/// 錯字區：每改正一次的加分，與計算的次數上限
const FIX_BONUS: f32 = 1.5;
const MAX_FIXES: u32 = 4;
/// unigram 高於此值的字（在、再、的、做）本來就常用，換了前後文時改正紀錄不能代表什麼
const COMMON_CHAR: f32 = -7.0;
const WORST: f32 = -1e30;
/// 找前幾名時最多展開的步數；只用來避免極端的輸入佔用太多時間
const MAX_STEPS: usize = 20_000;

/// 緩衝區的一格：一個音節，或一個字面符號（標點、英文）
#[derive(Clone, Copy, Debug, Default)]
pub struct Cell {
    pub syl: Syl,
    pub lit: Option<char>,
    /// 目前顯示的字（None = 尚未轉換）
    pub shown: Option<char>,
    /// 把 shown 換成別的字要付出的 log-prob 代價
    pub hold: f32,
    /// 使用者改字之前，自動選的字
    pub wrong: Option<char>,
    /// 使用者改過其中一部分的詞；同一個詞的各格編號相同，0 = 沒有
    pub fixed: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub start: usize,
    pub len: usize,
    pub text: Vec<char>,
    /// 詞典 id；NO_WORD = 使用者詞或字面符號
    pub word: u32,
    /// 使用者親手選的，解碼器不得更動
    pub picked: bool,
}

impl Seg {
    pub fn end(&self) -> usize {
        self.start + self.len
    }

    pub fn range(&self) -> Range<usize> {
        self.start..self.end()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cand {
    pub text: Vec<char>,
    pub word: u32,
    pub start: usize,
    pub len: usize,
    pub score: f32,
    pub learned: bool,
}

/// 一種轉換結果
#[derive(Clone, Debug)]
pub struct Path {
    pub segs: Vec<Seg>,
    pub score: f32,
    /// 因為使用者以前選過而採用的範圍
    pub learned: Vec<Range<usize>>,
}

pub struct Decoder<'a> {
    pub model: &'a Model,
    pub user: Option<&'a UserDict>,
}

struct Node<'t> {
    start: usize,
    /// 最佳前驅在 nodes 內的索引；根節點為 0
    back: usize,
    /// 接在後面的詞所看到的前一詞；字面符號為 0（視同新句）
    word: u32,
    emis: f32,
    hold: f32,
    score: f32,
    text: Cow<'t, [char]>,
    picked: bool,
    /// (前一詞, 本詞) 的 trigram 歷史；用最佳前驅近似，不展開狀態
    tri: Option<u32>,
    /// 所有的前驅；只取第一名時不記錄
    edges: Vec<Edge>,
}

#[derive(Clone, Copy)]
struct Edge {
    from: usize,
    score: f32,
    learned: bool,
}

/// 找前幾名時，從句尾往前走到一半的路徑
struct Partial {
    /// 走完之後的總分；前面那一段取最佳
    total: f32,
    /// 已經走過的部分的分數
    tail: f32,
    node: usize,
    /// 後面的文字的雜湊值
    text: u64,
    /// 上一步在 `trail` 內的索引
    trail: usize,
}

impl Ord for Partial {
    fn cmp(&self, other: &Self) -> Ordering {
        // 同分時先走節點編號小的，結果才固定
        self.total.total_cmp(&other.total).then_with(|| other.node.cmp(&self.node))
    }
}
impl PartialOrd for Partial {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Partial {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Partial {}

impl<'t> Node<'t> {
    fn new(start: usize, word: u32, text: impl Into<Cow<'t, [char]>>) -> Self {
        let text = text.into();
        Node { start, back: 0, word, emis: 0.0, hold: 0.0, score: 0.0, text, picked: false, tri: None, edges: Vec::new() }
    }
}

/// 使用者最近一次的選擇才有加成；單字要有前文相符或連續選兩次以上，避免學過頭
fn boost_of(words: &[UserWord], k: usize, prev: Option<char>) -> f32 {
    let seq = |w: &UserWord| w.ctx.get(&prev).copied().unwrap_or(0);
    let w = &words[k];
    let mine = seq(w);
    let best = words.iter().map(seq).max().unwrap_or(0);
    if mine != 0 {
        return if mine == best { CTX_BOOST } else { 0.0 };
    }
    if best != 0 || k != 0 {
        return 0.0; // 這個前文學過別的字，或不是最近的選擇
    }
    if w.text.len() >= 2 {
        PHRASE_BOOST
    } else if w.streak >= 2 {
        STREAK_BOOST
    } else {
        0.0
    }
}

/// 單字的加分：(至少領先同音字多少, 直接加分)。前後都和改正時相同才算確定，否則只加分，由前後文決定
fn char_boost(words: &[UserWord], k: usize, prev: Option<char>, next: Syl, common: bool) -> (f32, f32) {
    let w = &words[k];
    let seq = |w: &UserWord| w.around.get(&(prev, next)).copied().unwrap_or(0);
    let best = words.iter().map(seq).max().unwrap_or(0);
    if best != 0 {
        return (if seq(w) == best { CTX_BOOST } else { 0.0 }, 0.0);
    }
    let boost = boost_of(words, k, prev);
    if w.around.is_empty() || PRONOUNS.contains(w.text[0]) {
        return (boost, 0.0); // 2.0.0 的紀錄沒有後一個音節
    }
    let fixes = if common { 0 } else { w.fixes.values().sum::<u32>().min(MAX_FIXES) };
    (0.0, FIX_BONUS * fixes as f32 + if boost > 0.0 { PREV_BONUS } else { 0.0 })
}

/// 把 cells 換成 text 的代價：每個與顯示不同的字各付一次；動到凍結的字則為 None
fn switch_cost(cells: &[Cell], text: &[char]) -> Option<f32> {
    let mut cost = 0.0;
    for (c, t) in cells.iter().zip(text) {
        if c.shown.is_some_and(|s| s != *t) {
            if c.hold >= FROZEN {
                return None;
            }
            cost += c.hold;
        }
    }
    Some(cost)
}

impl<'a> Decoder<'a> {
    /// log P(w | 歷史)；詞典外的詞為固定值，前一詞在詞典外時只看 w 本身
    pub fn lm(&self, prev: u32, w: u32, tri: Option<u32>) -> f32 {
        if w == NO_WORD {
            USER_WORD_LP
        } else if prev == NO_WORD {
            self.model.uni(w)
        } else {
            self.model.trigram(tri, prev, w)
        }
    }

    /// 一段音節的所有節點：詞典詞、使用者詞
    fn word_nodes(&self, cells: &[Cell], syls: &[Syl], start: usize, words: &[UserWord], out: &mut Vec<Node<'a>>) {
        let entries = self.model.lookup(syls);
        let text_of = |w| self.model.text(w);
        for e in entries.iter().filter(|e| text_of(e.word).len() == syls.len()) {
            let text = text_of(e.word);
            if out.len() >= MAX_PER_SPAN && !cells.iter().zip(text).all(|(c, t)| c.shown == Some(*t)) {
                continue;
            }
            if let Some(hold) = switch_cost(cells, text) {
                out.push(Node { emis: e.emis, hold, ..Node::new(start, e.word, text) });
            }
        }
        for w in words {
            let Some(hold) = switch_cost(cells, &w.text) else { continue };
            if out.iter().any(|n| n.word != NO_WORD && *n.text == *w.text) {
                continue;
            }
            let known = entries.iter().rfind(|e| text_of(e.word) == w.text);
            let (word, emis) = known.map_or((NO_WORD, 0.0), |e| (e.word, e.emis));
            out.push(Node { emis, hold, ..Node::new(start, word, w.text.clone()) });
        }
        if let ([Cell { shown: Some(c), .. }], true) = (cells, out.is_empty()) {
            // 顯示字已不在候選內（例如學習紀錄被刪）：保留原字
            out.push(Node::new(start, NO_WORD, vec![*c]));
        }
    }

    /// locks 依 start 排序且不重疊；ctx = 緩衝區之前的詞（0 = 句首）
    pub fn decode(&self, cells: &[Cell], locks: &[Seg], ctx: u32) -> Vec<Seg> {
        self.decode_n(cells, locks, ctx, 1).pop().map_or(Vec::new(), |p| p.segs)
    }

    /// 詞典和使用者詞典中最長的詞
    pub fn max_len(&self) -> usize {
        self.model.max_len().max(self.user.map_or(0, UserDict::max_len))
    }

    /// 文字不同的前 count 名，由高到低；第一名和 decode 相同
    pub fn decode_n(&self, cells: &[Cell], locks: &[Seg], ctx: u32, count: usize) -> Vec<Path> {
        self.decode_scored(cells, locks, ctx, count, |_, _, _| 0.0)
    }

    /// 在搜尋候選句之前，將注音模型的分數加入詞格。使用者選定的範圍仍然固定。
    pub fn decode_scored(&self, cells: &[Cell], locks: &[Seg], ctx: u32, count: usize, score: impl Fn(usize, &[char], u32) -> f32) -> Vec<Path> {
        let n = cells.len();
        if n == 0 {
            return Vec::new();
        }
        let mut lock_at = vec![None; n];
        for k in locks {
            lock_at[k.range()].fill(Some(k));
        }
        let syls: Vec<Syl> = cells.iter().map(|c| c.syl).collect();
        let max_len = self.max_len();

        let mut nodes = vec![Node::new(0, ctx, &[][..])];
        let mut ends = vec![Vec::new(); n + 1]; // ends[i] = 恰好結束在 i 的節點
        ends[0].push(0);
        let mut span: Vec<Node> = Vec::new();
        let mut learned: Vec<Option<usize>> = Vec::new();
        let mut lm: Vec<f32> = Vec::new();

        for s in 0..n {
            if ends[s].is_empty() {
                continue;
            }
            for len in 1..=max_len.min(n - s) {
                let e = s + len;
                let mut words = no_words();
                span.clear();
                if let Some(k) = lock_at[s] {
                    // 使用者選定的區段：唯一節點
                    if k.start != s || len > k.len {
                        break;
                    }
                    if len < k.len {
                        continue;
                    }
                    span.push(Node { picked: true, ..Node::new(s, k.word, k.text.clone()) });
                } else if let Some(c) = cells[s].lit {
                    if len > 1 {
                        break;
                    }
                    span.push(Node::new(s, 0, vec![c]));
                } else {
                    if lock_at[e - 1].is_some() || cells[e - 1].lit.is_some() {
                        break;
                    }
                    words = self.user.map_or_else(no_words, |u| u.lookup(&syls[s..e]));
                    self.word_nodes(&cells[s..e], &syls[s..e], s, &words, &mut span);
                    for node in &mut span {
                        node.emis += score(s, &node.text, node.word);
                    }
                }

                learned.clear();
                learned.extend(span.iter().map(|x| words.iter().rposition(|w| *w.text == *x.text)));
                for x in &mut span {
                    x.score = WORST;
                    x.back = ends[s][0];
                }
                for &b in &ends[s] {
                    let prev = &nodes[b];
                    lm.clear();
                    lm.extend(span.iter().map(|x| {
                        let fixed = x.picked && x.word == NO_WORD || cells[s].lit.is_some();
                        if fixed { 0.0 } else { self.lm(prev.word, x.word, prev.tri) + x.emis }
                    }));
                    let top = lm.iter().fold(WORST, |a, &b| a.max(b));
                    for (i, x) in span.iter_mut().enumerate() {
                        let mut score = lm[i];
                        let mut sure = false;
                        if let Some(k) = learned[i] {
                            // 使用者選過：分數至少為同 span 最佳 + 加成
                            let before = prev.text.last().copied();
                            let (boost, bonus) = if len == 1 {
                                let common = x.word != NO_WORD && self.model.uni(x.word) > COMMON_CHAR;
                                char_boost(&words, k, before, syls.get(e).copied().unwrap_or(0), common)
                            } else {
                                (boost_of(&words, k, before), 0.0)
                            };
                            score += bonus;
                            if boost > 0.0 {
                                sure = true;
                                score = score.max(top + boost);
                                if len >= 2 {
                                    score = score.max(PHRASE_FLOOR);
                                }
                            }
                        }
                        score -= x.hold;
                        if count > 1 {
                            x.edges.push(Edge { from: b, score, learned: sure });
                        }
                        score += prev.score;
                        if score > x.score {
                            x.score = score;
                            x.back = b;
                        }
                    }
                }
                for mut x in span.drain(..) {
                    // 句首 (0) 也是有效歷史；標點之後視同新句
                    let before = nodes[x.back].word;
                    if x.word != NO_WORD && x.word != 0 && before != NO_WORD {
                        x.tri = self.model.context(before, x.word);
                    }
                    ends[e].push(nodes.len());
                    nodes.push(x);
                }
            }
        }

        // 同分時取先加入的節點
        let Some(best) = ends[n].iter().copied().reduce(|a, b| if nodes[a].score < nodes[b].score { b } else { a }) else {
            return Vec::new();
        };
        let seg = |x: &Node| {
            let word = if cells[x.start].lit.is_some() { NO_WORD } else { x.word };
            Seg { start: x.start, len: x.text.len(), text: x.text.to_vec(), word, picked: x.picked }
        };
        if count > 1 {
            return best_paths(&nodes, &ends[n], count, seg);
        }
        let mut segs = Vec::new();
        let mut at = best;
        while at > 0 {
            segs.push(seg(&nodes[at]));
            at = nodes[at].back;
        }
        segs.reverse();
        vec![Path { segs, score: nodes[best].score, learned: Vec::new() }]
    }

    /// [start, start+len) 的所有候選，依分數排序
    pub fn candidates(
        &self,
        cells: &[Cell],
        start: usize,
        len: usize,
        prev_word: u32,
        prev_char: Option<char>,
    ) -> Vec<Cand> {
        let cells = &cells[start..start + len];
        if cells.iter().any(|c| c.lit.is_some()) {
            return Vec::new();
        }
        let syls: Vec<Syl> = cells.iter().map(|c| c.syl).collect();
        let cand = |text, word, score| Cand { text, word, start, len, score, learned: false };
        let mut out: Vec<Cand> = self
            .model
            .lookup(&syls)
            .iter()
            .map(|e| cand(self.model.text(e.word).to_vec(), e.word, self.lm(prev_word, e.word, None) + e.emis))
            .filter(|c| c.text.len() == len)
            .collect();
        let words = self.user.map_or_else(no_words, |u| u.lookup(&syls));
        for (k, w) in words.iter().enumerate() {
            let i = out.iter().position(|c| c.text == w.text).unwrap_or_else(|| {
                out.push(cand(w.text.clone(), NO_WORD, USER_WORD_LP));
                out.len() - 1
            });
            // 選過的排最前，前文相符者優先
            let ctx = if boost_of(&words, k, prev_char) >= CTX_BOOST { 100.0 } else { 0.0 };
            out[i].learned = true;
            out[i].score += 100.0 - k as f32 + ctx;
        }
        out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
        out
    }
}

/// 從句尾往前找（A*）。每個節點都已經知道前面那一段的最佳分數，所以走完的順序就是名次
fn best_paths(nodes: &[Node], last: &[usize], count: usize, seg: impl Fn(&Node) -> Seg) -> Vec<Path> {
    let mut out = Vec::new();
    // (節點, 上一步, 這個節點和前一個節點之間是不是使用者選過的)
    let mut trail: Vec<(usize, usize, bool)> = vec![(0, 0, false)];
    let mut seen = HashSet::new();
    let mut open: BinaryHeap<Partial> =
        last.iter().map(|&node| Partial { total: nodes[node].score, tail: 0.0, node, text: 0, trail: 0 }).collect();
    for _ in 0..MAX_STEPS {
        let Some(p) = open.pop() else { break };
        // 同一個節點、後面的文字也相同：先走到的分數比較高
        if !seen.insert((p.node, p.text)) {
            continue;
        }
        if p.node == 0 {
            let (mut segs, mut learned) = (Vec::new(), Vec::new());
            let mut at = p.trail;
            while at > 0 {
                let (node, next, sure) = trail[at];
                let s = seg(&nodes[node]);
                if sure {
                    learned.push(s.range());
                }
                segs.push(s);
                at = next;
            }
            out.push(Path { segs, score: p.total, learned });
            if out.len() == count {
                break;
            }
            continue;
        }
        let x = &nodes[p.node];
        let text = x.text.iter().rev().fold(p.text, |h, &c| (h ^ c as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23));
        for e in &x.edges {
            trail.push((p.node, p.trail, e.learned));
            let tail = p.tail + e.score;
            open.push(Partial { total: nodes[e.from].score + tail, tail, node: e.from, text, trail: trail.len() - 1 });
        }
    }
    out
}
