//! 逐鍵模擬打文章，找出選錯的字、正確的字在候選窗的位置，以及英文補字的對錯。
//! typing model.bin rerank.bin english.bin zh.tsv en.txt
//!
//! 輸出每行一筆，以 Tab 分隔：
//! - `plan 語言 篇 按鍵 結果`：`tests/test_notepad.cpp` 照著按鍵打，結果要相同。按鍵的寫法見 `ENTER` 以下的常數
//! - `wrong 篇 前面的字 正確 選錯 後面的字 注音 名次 種類`：名次是正確的字在候選窗的第幾個，0 表示沒有
//! - `hint 篇 字首 補字 正確的單字 對錯`
//! - `count 語言 字數 按鍵數 省下的按鍵數`
use engine::{CONTEXT, Cache, Composer, Decoder, Editor, EnglishModel, Key, Model, Predictor, RerankModel, vk};
use std::{cell::RefCell, env, fs, path::Path, process::ExitCode, rc::Rc};
use tools::{Kind, completes, kind, parallel, string};

/// 按鍵的寫法：其他字元就是美式鍵盤上的那個鍵
const ENTER: char = '~';
/// 下一個鍵加按 Ctrl、Ctrl + Shift
const CTRL: char = '^';
const CTRL_SHIFT: char = '&';
/// 錯的補字應該在這時顯示，不採用
const IGNORED: char = '|';
/// 對的補字：`_剩下的字母_`，按 Tab 採用
const TAB: char = '_';

fn before(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    string(&c[c.len().saturating_sub(CONTEXT)..])
}

fn punctuation(c: char) -> Option<String> {
    let (modifier, key) = match c {
        '，' => (CTRL, ','),
        '。' => (CTRL, '.'),
        '、' => (CTRL, '\''),
        '？' => (CTRL_SHIFT, '/'),
        '！' => (CTRL_SHIFT, '1'),
        _ => return None,
    };
    Some(String::from_iter([modifier, key]))
}

struct Chinese<'a> {
    e: Editor<'a>,
    dec: Decoder<'a>,
    rerank: &'a RerankModel,
    cache: Cache,
    /// 每篇的輸出；各執行緒分工，最後依篇號排列
    out: Vec<(usize, String)>,
}

impl Chinese<'_> {
    fn press(&mut self, keys: &str) {
        let (mut ctrl, mut shift) = (false, false);
        for c in keys.chars() {
            match c {
                CTRL => ctrl = true,
                CTRL_SHIFT => (ctrl, shift) = (true, true),
                _ => {
                    // 字元鍵的 vk 只用來和功能鍵區別
                    let (vk, ch) = match c {
                        ENTER => (vk::ENTER, None),
                        ' ' => (vk::SPACE, None),
                        _ => (0xFF, Some(c)),
                    };
                    self.e.press(&Key { vk, ch, ctrl, shift, ..Key::default() });
                    (ctrl, shift) = (false, false);
                    if let Some(r) = self.e.rerank_job().and_then(|j| j.run(&self.dec, self.rerank, &mut self.cache)) {
                        self.e.reranked(r);
                    }
                }
            }
        }
    }
    fn edit(&mut self, vk: u32, times: usize) {
        (0..times).for_each(|_| _ = self.e.press(&Key { vk, ..Key::default() }));
    }
    /// `at` 選錯時，正確的字在候選窗的名次。從 `at` 或它前面 3 個字以內打開候選窗，取最前面的
    fn rank(&mut self, want: &[char], at: usize) -> usize {
        let mut best = 0;
        for start in at.saturating_sub(3)..=at {
            self.edit(vk::END, 1);
            self.edit(vk::LEFT, want.len() - start);
            self.edit(vk::DOWN, 1);
            let found = self.e.cands().iter().position(|c| {
                let end = c.start + c.text.len();
                c.start == start && end > at && want.get(start..end) == Some(&c.text[..])
            });
            if let Some(i) = found.filter(|&i| best == 0 || i + 1 < best) {
                best = i + 1;
            }
            if self.e.cand_open() {
                self.edit(vk::ESC, 1);
            }
        }
        self.edit(vk::END, 1);
        best
    }

    fn article(&mut self, n: usize, text: &[char], syls: &[&str]) {
        let (mut doc, mut plan, mut out) = (String::new(), String::new(), String::new());
        let mut from = 0;
        for end in 1..=text.len() {
            if !"。？！".contains(text[end - 1]) && end != text.len() {
                continue;
            }
            let (want, syls) = (&text[from..end], &syls[from..end]);
            from = end;
            self.e.set_before(&before(&doc));
            self.rerank.warm(&mut self.cache, &before(&doc).chars().collect::<Vec<_>>());
            let keys: String = want.iter().zip(syls).map(|(&c, s)| punctuation(c).unwrap_or_else(|| Composer::keys(s))).collect();
            self.press(&keys);
            // 太長的句子，前面的字已經自動送出
            let sent: Vec<char> = self.e.take_commit().chars().collect();
            let got: Vec<char> = sent.iter().copied().chain(self.e.text()).collect();
            assert_eq!(got.len(), want.len(), "字數不同：{} {}", string(want), string(&got));
            let wrong = |i: &usize| want[*i] != got[*i];
            let mut i = 0;
            while let Some(a) = (i..want.len()).find(wrong) {
                let b = (a..want.len()).find(|i| !wrong(i)).unwrap_or(want.len());
                let rank = if a < sent.len() { 0 } else { self.rank(&want[sent.len()..], a - sent.len()) };
                let kinds: Vec<Kind> = (a..b).map(|i| kind(want[i], got[i])).collect();
                let label = if kinds.contains(&Kind::Real) { "錯字" } else if kinds.contains(&Kind::Pronoun) { "代名詞" } else { "異體字" };
                out += &format!(
                    "wrong\t{n}\t{}\t{}\t{}\t{}\t{}\t{rank}\t{label}\n",
                    string(&want[a.saturating_sub(6)..a]),
                    string(&want[a..b]),
                    string(&got[a..b]),
                    string(&want[b..want.len().min(b + 4)]),
                    syls[a..b].join(" ")
                );
                i = b;
            }
            self.press(&String::from(ENTER));
            self.e.take_commit();
            doc.extend(got);
            plan += &keys;
            plan.push(ENTER);
        }
        let count = (text.iter().filter(|&&c| punctuation(c).is_none()).count(), plan.chars().filter(|c| ![CTRL, CTRL_SHIFT].contains(c)).count());
        out += &format!("plan\tzh\t{n}\t{plan}\t{doc}\ncount\tzh\t{}\t{}\t0\n", count.0, count.1);
        self.out.push((n, out));
    }
}

/// 對的補字立刻採用，錯的不理會
fn english(model: &EnglishModel, n: usize, text: &str) {
    let (mut plan, mut saved) = (String::new(), 0);
    let mut at = 0;
    while at < text.len() {
        let c = text[at..].chars().next().unwrap_or_default();
        plan.push(c);
        at += c.len_utf8();
        if !c.is_ascii_alphabetic() && c != '\'' {
            continue;
        }
        let answer = Rc::new(RefCell::new(None));
        let slot = answer.clone();
        model.predict(0, &before(&text[..at]), Box::new(move |_, c| *slot.borrow_mut() = c));
        let Some(rest) = answer.take().map(|c| c.rest) else { continue };
        let inside = |c: char| c.is_ascii_alphabetic();
        let right = completes(&rest, &text[at..]);
        let start = text[..at].rfind(' ').map_or(0, |i| i + 1);
        let end = text[at..].find(|c: char| !inside(c) && c != '\'').map_or(text.len(), |i| at + i);
        println!("hint\t{n}\t{}\t{rest}\t{}\t{}", &text[start..at], &text[start..end], if right { "對" } else { "錯" });
        if right {
            plan.extend([String::from(TAB), rest.clone(), String::from(TAB)]);
            at += rest.len();
            saved += rest.len() - 1;                         // 按 Tab 也算一次
        } else {
            plan.push(IGNORED);
        }
    }
    println!("plan\ten\t{n}\t{plan}\t{text}");
    println!("count\ten\t{}\t{}\t{saved}", text.split(' ').count(), text.len());
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, model, rerank, words, zh, en] = &args[..] else {
        println!("usage: typing model.bin rerank.bin english.bin zh.tsv en.txt");
        return ExitCode::FAILURE;
    };
    let (Some(model), Some(rerank), Some(words)) = (Model::load(Path::new(model)), RerankModel::load_legacy(Path::new(rerank)), EnglishModel::load(Path::new(words))) else {
        println!("model load failed");
        return ExitCode::FAILURE;
    };
    let init = || Chinese { e: Editor::new(&model, None), dec: Decoder { model: &model, user: None }, rerank: &rerank, cache: Cache::default(), out: Vec::new() };
    let text = fs::read_to_string(zh).unwrap_or_default();
    let articles: Vec<_> = text.lines().filter_map(|l| l.split_once('\t')).enumerate().collect();
    let mut out: Vec<_> = parallel(&articles, init, |c, (i, (text, syls))| c.article(i + 1, &text.chars().collect::<Vec<_>>(), &syls.split(' ').collect::<Vec<_>>())).into_iter().flat_map(|c| c.out).collect();
    out.sort();
    out.iter().for_each(|x| print!("{}", x.1));
    for (i, l) in fs::read_to_string(en).unwrap_or_default().lines().enumerate() {
        english(&words, i + 1, l);
    }
    ExitCode::SUCCESS
}
