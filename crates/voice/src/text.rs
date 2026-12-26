//! 後處理：把語音模型的輸出（簡體、半形標點）改成台灣繁體，並套用學習紀錄和自訂詞。
use engine::{Composer, Model, Syl, UserDict};
use ferrous_opencc::{OpenCC, config::BuiltinConfig};
use std::{collections::HashMap, ops::Range, sync::LazyLock};

pub fn polish(raw: &str, model: &Model, user: &UserDict) -> String {
    let mut text = spacing(brackets(punctuation(&taiwanese(raw).chars().collect::<Vec<_>>())));
    apply_learned(&mut text, model, user);
    text.into_iter().collect()
}

/// 簡體轉台灣繁體；換行與連續的空白合成一個空白，因為換行在很多應用程式會送出訊息
fn taiwanese(raw: &str) -> String {
    static S2TW: LazyLock<Option<OpenCC>> = LazyLock::new(|| OpenCC::from_config(BuiltinConfig::S2tw).ok());
    let raw = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = S2TW.as_ref().map_or_else(|| raw.clone(), |cc| cc.convert(&raw));
    text.replace('臺', "台")                                 // 台灣日常的寫法
}

fn is_hanzi(c: char) -> bool {
    matches!(c, '〇' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

/// 漢字旁邊的半形標點改成全形。前面是英文、後面是漢字時也要改（「跑 unit test,然後」）；英文句子裡的不變
fn punctuation(text: &[char]) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut i = 0;
    while let Some(&c) = text.get(i) {
        i += 1;
        let full = match c {
            ',' => '，',
            '?' => '？',
            '!' => '！',
            ':' => '：',
            ';' => '；',
            _ => {
                out.push(c);
                continue;
            }
        };
        let next = text[i..].iter().find(|&&c| c != ' ');
        // 「3:中」這類數字後面的冒號不是句子的標點
        let before = out.last().is_some_and(|&c| is_hanzi(c) || is_full(c)) || next.is_some_and(|&n| is_hanzi(n)) && out.last().is_some_and(|c| c.is_ascii_alphabetic());
        if before {
            out.push(full);
            i += text[i..].iter().take_while(|&&c| c == ' ').count();
        } else {
            out.push(c);
        }
    }
    out
}

/// 括號與標點的全形寫法；這些字的旁邊不需要空白
fn is_full(c: char) -> bool {
    matches!(c, '，' | '？' | '！' | '：' | '；' | '（' | '）' | '。' | '、' | '「' | '」')
}

/// 成對的半形括號，內外任一側是漢字時，兩個都改成全形，並移除括號旁邊的空白
fn brackets(mut text: Vec<char>) -> Vec<char> {
    let mut open = Vec::new();
    for i in 0..text.len() {
        match text[i] {
            '(' => open.push(i),
            ')' => {
                let Some(start) = open.pop() else { continue };
                let before = text[..start].iter().rev().find(|&&c| c != ' ');
                let after = text[i + 1..].iter().find(|&&c| c != ' ');
                let inside = [text[start + 1], text[i - 1]];
                if before.into_iter().chain(after).chain(&inside).any(|&c| is_hanzi(c)) {
                    (text[start], text[i]) = ('（', '）');
                }
            }
            _ => {}
        }
    }
    let bracket = |c: Option<&char>| matches!(c, Some('（' | '）'));
    let keep = |i: usize| text[i] != ' ' || !(bracket(text.get(i + 1)) || i > 0 && bracket(text.get(i - 1)));
    (0..text.len()).filter(|&i| keep(i)).map(|i| text[i]).collect()
}

/// 漢字和英文字母之間固定放一個空白；數字不處理
fn spacing(text: Vec<char>) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len() + 16);
    let borders = |a: char, b: char| is_hanzi(a) && b.is_ascii_alphabetic() || a.is_ascii_alphabetic() && is_hanzi(b);
    for c in text {
        if out.last().is_some_and(|&last| borders(last, c)) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// 只處理這個長度的詞：單字不處理，因為「他／她」這類字要看說的是誰
const WORD_LEN: Range<usize> = 2..5;
/// 每個片段最多查這麼多種讀音組合（多音字）
const MAX_READINGS: usize = 64;

/// 語音模型常選到同音的別的字。找出讀音和學過的詞相同、寫法不同的片段，改成學過的詞。
/// 由左到右，長的詞優先，不重疊
fn apply_learned(text: &mut [char], model: &Model, user: &UserDict) {
    if user.max_len() < WORD_LEN.start {
        return;
    }
    let speech = Pronunciation::new(model);
    let mut i = 0;
    while i < text.len() {
        let found = WORD_LEN.rev().filter(|n| i + n <= text.len()).find_map(|n| speech.correction(text, i..i + n, user));
        match found {
            Some(word) => {
                text[i..i + word.len()].copy_from_slice(&word);
                i += word.len();
            }
            None => i += 1,
        }
    }
}

/// 中文模型的反查表：字 → 讀音
struct Pronunciation<'a> {
    model: &'a Model,
    readings: HashMap<char, Vec<Syl>>,
}

impl Pronunciation<'_> {
    fn new(model: &Model) -> Pronunciation<'_> {
        let mut readings: HashMap<char, Vec<Syl>> = HashMap::new();
        for s in Composer::all() {
            for e in model.lookup(&[s]) {
                if let [c] = model.text(e.word) {
                    readings.entry(*c).or_default().push(s);
                }
            }
        }
        Pronunciation { model, readings }
    }

    /// 片段的讀音組合；有不認識的字時為空
    fn combinations(&self, text: &[char]) -> Vec<Vec<Syl>> {
        let mut all = vec![Vec::new()];
        for c in text {
            let Some(readings) = self.readings.get(c) else { return Vec::new() };
            all = all.iter().flat_map(|head| readings.iter().map(move |&s| [&head[..], &[s]].concat())).take(MAX_READINGS).collect();
        }
        all
    }

    /// 是不是詞典裡的詞
    fn is_word(&self, text: &[char]) -> bool {
        self.combinations(text).iter().any(|s| self.model.find(s, text).is_some())
    }

    /// 片段的頭或尾和相鄰的字能組成詞典的詞。例如「大小文件」裡的「小文」
    fn overlaps_word(&self, text: &[char], at: &Range<usize>) -> bool {
        let first = at.start.saturating_sub(WORD_LEN.end - 2);
        (first..at.end).any(|start| {
            WORD_LEN.map(|n| start + n).filter(|&end| end <= text.len() && end > at.start && (start < at.start || end > at.end)).any(|end| self.is_word(&text[start..end]))
        })
    }

    /// 這個片段應該改成哪個學過的詞；片段本身就是學過的詞時回傳它自己，表示不用再看裡面的字
    fn correction(&self, text: &[char], at: Range<usize>, user: &UserDict) -> Option<Vec<char>> {
        let heard = &text[at.clone()];
        let found: Vec<_> = self.combinations(heard).iter().map(|s| user.lookup(s)).collect();
        let learned: Vec<_> = found.iter().flat_map(|words| words.iter()).filter(|w| w.text.len() == heard.len()).collect();
        if learned.is_empty() {
            return None;
        }
        // 前後都和改正時相同：以最後一次改正為準
        let same_context = |w: &engine::UserWord| self.contexts(text, &at).iter().filter_map(|c| w.around.get(c)).max().copied();
        if let Some(w) = learned.iter().filter(|w| same_context(w).is_some()).max_by_key(|w| same_context(w)) {
            return Some(w.text.clone());
        }
        if learned.iter().any(|w| w.text == heard) {
            return Some(heard.to_vec());
        }
        if self.is_word(heard) || self.overlaps_word(text, &at) {
            return None;
        }
        learned.into_iter().max_by_key(|w| w.last).map(|w| w.text.clone())
    }

    /// 片段的（前一個字, 後一個音節），和 `UserWord::around` 的鍵相同
    fn contexts(&self, text: &[char], at: &Range<usize>) -> Vec<(Option<char>, Syl)> {
        let prev = text[..at.start].last().copied();
        // 標點可能和這個詞一起改正，也可能先送出了，所以兩種都算
        let prevs = [prev, None].into_iter().take(if prev.is_some_and(|c| !is_hanzi(c)) { 2 } else { 1 });
        let nexts = text.get(at.end).and_then(|c| self.readings.get(c)).map_or(&[0][..], |r| r);
        prevs.flat_map(|p| nexts.iter().map(move |&n| (p, n))).collect()
    }
}
