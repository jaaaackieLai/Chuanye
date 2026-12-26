//! 英文補字：依前文預測目前單字剩下的字母。檔案格式見 scripts/06_english_model.py。
use crate::model::{Mapping, Pod};
use std::{array, ops::Range, path::Path};

const MAGIC: u32 = 0x4E45_5A44;
const VERSION: u32 = 1;
const HEADER: usize = 32 + 16 * 8;
/// 句首（也是句尾的標點）與詞表以外的詞；之後的詞依字母排序
const START: usize = 0;
const UNKNOWN: usize = 1;
const FIRST: usize = 2;
/// 較長的字首沿用原來的門檻。短字首仍有多種可能，保留更多選項。
const MIN_CONFIDENCE: f32 = 0.55;
const SHORT_PREFIX_CONFIDENCE: f32 = 0.90;
const SHORT_PREFIX: usize = 3;
const RECENT_WEIGHT: f32 = 8.0;
/// 應用程式最多讀這麼多前文
pub const CONTEXT: usize = 200;
/// 只剩 1 個字母時，按 Tab 不會比較省
const MIN_REST: usize = 2;
const MAX_CHOICES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Completion {
    pub prefix: String,
    /// Tab 採用的補字。每一列只插入剩下的字母，大小寫已配合字首。
    pub rest: String,
    pub alternatives: Vec<String>,
}

impl Completion {
    pub fn suffixes(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.rest.as_str()).chain(self.alternatives.iter().map(String::as_str))
    }
}

pub type Reply = Box<dyn FnOnce(u64, Option<Completion>)>;

/// 預測目前單字的方法。日後可以換成在背景程式執行的神經模型
pub trait Predictor {
    /// 可以立刻或稍後呼叫 `reply`，但一定要在同一個執行緒，並帶回同一個 `seq`。
    /// 沒有值得顯示的補字時回覆 None；門檻由各個實作決定，因為不同模型的信心不能直接比較
    fn predict(&self, seq: u64, before: &str, reply: Reply);
}

/// 內插三連詞模型：P(w|u,v) = c3 + λ3·(c2 + λ2·p1)
pub struct EnglishModel {
    text_offsets: &'static [u32],
    text: &'static [u8],
    uni: &'static [u16],
    bi_index: &'static [u32],
    bi_rest: &'static [u8],
    bi: Successors,
    /// 有三連詞的前文：它是第幾個二連詞（遞增）
    contexts: &'static [u32],
    tri_index: &'static [u32],
    tri_rest: &'static [u8],
    tri: Successors,
    /// 量化值 -> 機率
    prob: [f32; 256],
    _map: Mapping,
}

/// 後接詞（各前文內依編號排序）與量化後的機率
struct Successors {
    words: &'static [u16],
    probs: &'static [u8],
}

impl Successors {
    /// 前文範圍 `r` 裡，編號在 `span` 內的（編號, 機率）；內容損壞導致範圍無效時視為沒有
    fn within(&self, r: Range<usize>, span: &Range<usize>) -> impl Iterator<Item = (usize, u8)> {
        let words = self.words.get(r.clone()).unwrap_or(&[]);
        let from = words.partition_point(|&w| (w as usize) < span.start);
        let end = span.end;
        words[from..].iter().zip(self.probs.get(r).unwrap_or(&[]).iter().skip(from)).map(|(&w, &p)| (w as usize, p)).take_while(move |x| x.0 < end)
    }
}

impl EnglishModel {
    /// 格式不符或檔案被截斷時回傳 None
    pub fn load(path: &Path) -> Option<EnglishModel> {
        let map = Mapping::open(path)?;
        let head = map.slice::<u32>(0, 8)?;
        if head[0] != MAGIC || head[1] != VERSION || head[2] as usize <= FIRST || head[2] > 1 << 16 {
            return None;
        }
        let [v, n_bi, n_ctx, n_tri, n_text] = [2, 3, 4, 5, 6].map(|i| head[i] as usize);
        let (v_ends, ctx_ends) = (v + 1, n_ctx.checked_add(1)?);
        let mut layout = Layout { offsets: map.slice(32, 16)?.iter(), at: HEADER, map: &map };
        let model = EnglishModel {
            text_offsets: layout.next(v_ends)?,
            text: layout.next(n_text)?,
            uni: layout.next(v)?,
            bi_index: layout.next(v_ends)?,
            bi_rest: layout.next(v)?,
            bi: Successors { words: layout.next(n_bi)?, probs: layout.next(n_bi)? },
            contexts: layout.next(n_ctx)?,
            tri_index: layout.next(ctx_ends)?,
            tri_rest: layout.next(n_ctx)?,
            tri: Successors { words: layout.next(n_tri)?, probs: layout.next(n_tri)? },
            prob: array::from_fn(|q| (q as f32 / -16.0).exp()),
            _map: { layout.finish()?; map },
        };
        // 大的表在使用時檢查範圍，避免載入時就讀進全部頁面
        (model.text.is_ascii() && model.text_offsets.is_sorted() && model.text_offsets[v] as usize == n_text).then_some(model)
    }

    fn word(&self, w: usize) -> &str {
        let text = &self.text[self.text_offsets[w] as usize..self.text_offsets[w + 1] as usize];
        str::from_utf8(text).unwrap_or_default()             // 載入時已確認都是 ASCII
    }
    /// 以 `prefix` 開頭的詞
    fn span(&self, prefix: &str) -> Range<usize> {
        let find = |stop: &dyn Fn(&str) -> bool| {
            let (mut lo, mut hi) = (FIRST, self.uni.len());
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if stop(self.word(mid)) { hi = mid } else { lo = mid + 1 }
            }
            lo
        };
        let start = find(&|w| w >= prefix);
        start..find(&|w| w > prefix && !w.starts_with(prefix)).max(start)
    }
    fn id(&self, token: &str) -> usize {
        if matches!(token, "." | "!" | "?" | "\n") {
            return START;
        }
        let w = self.span(token).start;
        if w < self.uni.len() && self.word(w) == token { w } else { UNKNOWN }
    }
    /// 三連詞前文 (u, v) 的編號；沒有資料時為 None
    fn context(&self, u: usize, v: usize) -> Option<usize> {
        let r = self.bi_index[u] as usize..self.bi_index[u + 1] as usize;
        let k = r.start + self.bi.words.get(r)?.binary_search(&(v as u16)).ok()?;
        self.contexts.binary_search(&(k as u32)).ok()
    }

    /// 第一名與信心，不論信心高低。`before` 是游標前的文字；游標不在單字結尾時為 None
    pub fn best(&self, before: &str) -> Option<(Completion, f32)> {
        self.rank(before, false)
    }

    /// 補字窗使用的結果，包含省鍵規則。
    pub fn suggest(&self, before: &str) -> Option<Completion> {
        self.rank(before, true).map(|(c, _)| c)
    }

    fn rank(&self, before: &str, display: bool) -> Option<(Completion, f32)> {
        let before = before.replace('’', "'").replace('\r', "\n");
        let (context, prefix) = split(&before)?;
        let lower = prefix.to_ascii_lowercase();
        let span = self.span(&lower);
        let context = context.to_lowercase();
        let [u, v] = last_two(&context).map(|t| t.map_or(START, |t| self.id(&t)));

        let prob = |q: u8| self.prob[q as usize];
        let mut scale = prob(self.bi_rest[v]);
        let tri = self.context(u, v);
        let lambda = tri.map_or(1.0, |c| prob(self.tri_rest[c]));
        scale *= lambda;
        let mut p: Vec<f32> = self.uni[span.clone()].iter().map(|&q| (q as f32 / -2048.0).exp() * scale).collect();
        let pair = |index: &[u32], i: usize| index[i] as usize..index[i + 1] as usize;
        for (w, q) in self.bi.within(pair(self.bi_index, v), &span) {
            p[w - span.start] += prob(q) * lambda;
        }
        if let Some(c) = tri {
            for (w, q) in self.tri.within(pair(self.tri_index, c), &span) {
                p[w - span.start] += prob(q);
            }
        }
        let total = p.iter().sum::<f32>();
        let short = lower.len() <= SHORT_PREFIX;
        let threshold = if short { SHORT_PREFIX_CONFIDENCE } else { MIN_CONFIDENCE };
        let remaining = |i: usize| {
            let w = span.start + i;
            ((self.text_offsets[w + 1] - self.text_offsets[w]) as usize).saturating_sub(lower.len())
        };
        // Tab 固定採用機率最高的可補單字。同分時保留詞表的字母順序。
        let mut first: Option<usize> = None;
        for (i, &q) in p.iter().enumerate() {
            if remaining(i) < MIN_REST {
                // 第一個字母就提示。之後若明顯已打完或只差一個字母，不用罕見的長詞取代它。
                if display && lower.len() > 1 && q >= threshold * total {
                    return None;
                }
                continue;
            }
            if first.is_none_or(|j| q > p[j]) {
                first = Some(i);
            }
        }
        let first = first?;
        let confidence = p[first] / total;
        let shout = prefix.bytes().filter(u8::is_ascii_alphabetic).count() > 1 && !prefix.bytes().any(|b| b.is_ascii_lowercase());
        let suffix = |i: usize| {
            let rest = &self.word(span.start + i)[lower.len()..];
            if shout { rest.to_ascii_uppercase() } else { rest.into() }
        };
        let alternatives = if display && confidence < threshold {
            // 只調整其他選項。前文裡的長單字只加權一次，避免重複輸入累積權重。
            if short {
                let mut recent = Vec::new();
                for word in context.split(|c: char| !c.is_ascii_alphabetic() && c != '\'') {
                    if word.len() < 5 || !word.starts_with(&lower) || recent.contains(&word) {
                        continue;
                    }
                    recent.push(word);
                    let id = self.id(word);
                    if span.contains(&id) {
                        p[id - span.start] *= RECENT_WEIGHT;
                    }
                }
            }
            // 滑鼠選字要移動游標。能多省一鍵時權重加倍，最多四倍，避免罕見長詞佔滿補字窗。
            let mut others = Vec::with_capacity(MAX_CHOICES - 1);
            for (i, &q) in p.iter().enumerate() {
                let rest = remaining(i);
                if i == first || rest < MIN_REST { continue; }
                let weight = if short { [1.0, 2.0, 4.0][(rest - MIN_REST).min(2)] } else { 1.0 };
                let score = q * weight;
                let at = others.partition_point(|&(_, s)| s >= score);
                if at < MAX_CHOICES - 1 {
                    others.truncate(MAX_CHOICES - 2);
                    others.insert(at, (i, score));
                }
            }
            others.into_iter().map(|(i, _)| suffix(i)).collect()
        } else {
            Vec::new()
        };
        Some((Completion { prefix: prefix.into(), rest: suffix(first), alternatives }, confidence))
    }
}

impl Predictor for EnglishModel {
    fn predict(&self, seq: u64, before: &str, reply: Reply) {
        reply(seq, self.suggest(before));
    }
}

impl<P: Predictor + ?Sized> Predictor for &P {
    fn predict(&self, seq: u64, before: &str, reply: Reply) {
        (**self).predict(seq, before, reply);
    }
}

/// 依序取出各區段；位移必須和個數算出來的完全相同
struct Layout<'a> {
    offsets: std::slice::Iter<'a, u64>,
    at: usize,
    map: &'a Mapping,
}
impl Layout<'_> {
    fn next<T: Pod>(&mut self, n: usize) -> Option<&'static [T]> {
        let at = self.at.checked_next_multiple_of(8)?;
        self.at = n.checked_mul(size_of::<T>())?.checked_add(at)?;
        if *self.offsets.next()? != at as u64 {
            return None;
        }
        self.map.slice(at as u64, n)
    }
    /// 最後一個位移是檔案總長，擋掉截斷檔
    fn finish(&mut self) -> Option<()> {
        (*self.offsets.next()? == self.at as u64 && self.at == self.map.len()).then_some(())
    }
}

// ---------------------------------------------------------------- 切出前文與字首
/// 前文與字首；游標不在英文單字的結尾時為 None
fn split(before: &str) -> Option<(&str, &str)> {
    let start = before.rfind(|c: char| !c.is_ascii_alphabetic() && c != '\'').map_or(0, |i| i + before[i..].chars().next().map_or(0, char::len_utf8));
    let quoted = before[start..].len() - before[start..].trim_start_matches('\'').len();
    let (context, prefix) = before.split_at(start + quoted);
    // 網址、路徑、電子郵件、程式裡的名稱都不是一般的英文單字
    let chunk = &context[context.rfind(char::is_whitespace).map_or(0, |i| i + 1)..];
    let starts_word = context.chars().next_back().is_none_or(|c| c.is_whitespace() || !c.is_ascii() || "\"'([{,;:!?-".contains(c));
    (!prefix.is_empty() && starts_word && !chunk.contains(['/', '\\', '@', '_'])).then_some((context, prefix))
}
/// 最後兩個詞，和訓練時用同樣的方法切開；不夠時為 None（句首）
fn last_two(text: &str) -> [Option<String>; 2] {
    let mut last = [None, None];
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let skip = |c: char| c.is_whitespace() && c != '\n' || ",;:\"()-".contains(c);
        let n = match c {
            _ if skip(c) => {
                rest = &rest[c.len_utf8()..];
                continue;
            }
            'a'..='z' => word_len(rest),
            '.' | '!' | '?' | '\n' => 1,
            _ => rest.find(|c| skip(c) || c == '\n').unwrap_or(rest.len()),
        };
        last = [last[1].take(), Some(rest[..n].into())];
        rest = &rest[n..];
    }
    last
}
/// 開頭的英文單字長度，含中間的撇號（don't）
fn word_len(s: &str) -> usize {
    let letters = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_lowercase()).len();
    let mut n = letters(s);
    while let Some(k) = s[n..].strip_prefix('\'').map(letters).filter(|&k| k > 0) {
        n += 1 + k;
    }
    n
}
