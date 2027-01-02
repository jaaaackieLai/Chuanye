//! 編輯狀態機：按鍵 -> 緩衝區 / 候選窗 / 送出文字。與 TSF 無關，可單獨測試。
use crate::{
    bpmf::{Composer, Syl},
    decoder::{Cand, Cell, Decoder, FROZEN, NO_WORD, PRONOUNS, Seg},
    model::Model,
    rerank::{Job, Reranked},
    userdict::{Context, UserDict},
};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// 離輸入點 freeze 個字以上的字不再改變
    pub freeze: usize,
    /// 改掉距離 d 的字要付 hold·(d-0.5) nats；參數由 dev 集掃描決定。
    /// 評測工具設成 freeze = usize::MAX、hold = 0，就是整句都依後文修正
    pub hold: f32,
    pub page_size: usize,
    /// 打出 ，。！？ 就整段送出
    pub commit_on_punct: bool,
    pub learn: bool,
    /// 用重排模型比較前幾名候選句
    pub rerank: bool,
    /// 緩衝區上限，超過時逐詞送出
    pub max_len: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            freeze: 4,
            hold: 1.0,
            page_size: 9,
            commit_on_punct: false,
            learn: true,
            rerank: true,
            max_len: 40,
        }
    }
}

/// Windows 虛擬鍵碼
pub mod vk {
    pub const BACK: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const ENTER: u32 = 0x0D;
    pub const ESC: u32 = 0x1B;
    pub const SPACE: u32 = 0x20;
    pub const PG_UP: u32 = 0x21;
    pub const PG_DN: u32 = 0x22;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const DEL: u32 = 0x2E;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Key {
    pub vk: u32,
    /// 美式鍵盤上未按 Shift 的字元；非字元鍵為 None
    pub ch: Option<char>,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub caps: bool,
    pub numpad: bool,
}

/// UTF-16 區段；active = 正在選字的範圍
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub start: usize,
    pub len: usize,
    pub active: bool,
}

pub struct Editor<'a> {
    pub cfg: Config,
    dec: Decoder<'a>,
    comp: Composer,
    /// 剛打了 `，等下一個鍵決定是哪個全形符號；此時必無未完成注音
    prefix: bool,
    cells: Vec<Cell>,
    /// 目前顯示的切分，涵蓋整個 cells
    segs: Vec<Seg>,
    cur: usize,
    /// 已自動送出部分的最後一個詞
    ctx: u32,
    /// 緩衝區之前的文字：應用程式中的前文，加上已自動送出的部分
    before: Vec<char>,
    /// 緩衝區每次改變就加一，用來辨認過期的重排結果
    seq: u64,
    /// 剛打完一個音節：重排要從解碼前的緩衝區開始
    typed: Option<Typed>,
    /// 最近一次使用的 Cell::fixed 編號
    fixes: u32,
    menu: Option<Menu>,
    beep: bool,
    commit: String,
}

/// 解碼前的緩衝區、使用者選定的區段，和剛打的音節的位置
struct Typed {
    cells: Vec<Cell>,
    locks: Vec<Seg>,
    at: usize,
}

/// 開啟中的候選窗；cands 不為空
struct Menu {
    cands: Vec<Cand>,
    index: usize,
    /// 符號表，不對應緩衝區內的任何字
    symbols: bool,
    /// 全部展開，每頁一欄；離開第一頁後就一直展開
    expanded: bool,
}
impl Menu {
    fn select(&mut self, index: usize, page_size: usize) {
        self.index = index;
        self.expanded |= index >= page_size;
    }
}

// ---------------------------------------------------------------- 標點
// 按鍵和微軟注音相同：直接按或加 Shift 是半形，Ctrl 組合是中文標點，` 再按一個鍵是全形。
const PLAIN_SYMBOLS: &str = "[]'\\=";
const SHIFT_SYMBOLS: (&str, &str) = ("`1234567890-=[]\\;',./", "~!@#$%^&*()_+{}|:\"<>?");
const CTRL_PUNCT: (&str, &str) = (",.;'[]", "，。；、【】");
const CTRL_SHIFT_PUNCT: (&str, &str) = ("1;/90[]", "！：？｢｣｛｝");
/// ` 之後的鍵，打出全形
const FULL_WIDTH: (&str, &str) = (SHIFT_SYMBOLS.0, "‵１２３４５６７８９０－＝［］＼；、，。／");
const SHIFT_FULL_WIDTH: (&str, &str) = (SHIFT_SYMBOLS.0, "～！＠＃＄％︿＆＊（）＿＋｛｝｜：＂＜＞？");

/// 候選：每個 ASCII 符號的全形與半形都找得到（由測試 all_symbols 檢查）
const ALTERNATES: &[&str] = &[
    "，、；﹐,", "。…．‧﹒.", "、，‧＇‘’'", "？﹖¿?", "！﹗¡!", "：︰﹕:", "；﹔;", "「『〈《【〔［（[",
    "」』〉》】〕］）]", "『「〈《【〔｛{", "』」〉》】〕｝}", "（〔［｛〈《(", "）〕］｝〉》)", "—－＿─–-_",
    "…⋯‥︿＾^", "～∼〜~｀`", "％‰℃℉%", "＄€￡￥$", "＋±+", "＝≠≒≡≦≧=", "＊×※★☆*", "＆§&",
    "＃№#", "＠㊣◎@", "＼／｜\\", "｜│║／|", "＂“”〝〞\"", "＜〈《≦，<", "＞〉》≧。>", "／÷＼/",
    "－—–＿-", "【「『〈《〔〖［（[", "】」』〉》〕〗］）]", "［「『【〔〖（[", "］」』】〕〗）]",
    "｛「『【〔（{", "｝」』】〕）}", "｢「『【〔［（[", "｣」』】〕］）]", "︿…⋯‥＾^", "＿—－─–_", "‵′｀`",
];
const SYMBOL_MENU: &str = concat!(
    "，。、？！：；…—「」『』（）《》〈〉【】〔〕．‧＂＇／＼－＿＜＞＝＋＊＆＃＠＄｜＾｀｛｝［］～",
    "→←↑↓⇒⇔×÷±≠≒≡≦≧∞√∑∫∂∇∈∉⊂∪∩∀∃αβγδεζηθικλμνξπρστυφχ",
    "ψωΓΔΘΛΣΦΨΩ°℃％‰№※★☆●○◎■□▲△▼▽◆◇♀♂①②③④⑤⑥⑦⑧⑨⑩ⅠⅡⅢⅣⅤ￥€",
    "￡",
);

/// 相鄰兩個單字一起出現的 log-prob 高於此值，就是常見的組合
const COMMON_PAIR: f32 = -14.0;

fn translate((from, to): (&str, &str), c: char) -> Option<char> {
    from.chars().zip(to.chars()).find(|&(k, _)| k == c).map(|(_, v)| v)
}

/// 半形符號；沒有按 Shift 時，只有不是注音的鍵才是符號
fn half_width(c: char, shift: bool) -> Option<char> {
    if shift { translate(SHIFT_SYMBOLS, c) } else { Some(c).filter(|&c| PLAIN_SYMBOLS.contains(c)) }
}

fn ctrl_punct_for(c: char, shift: bool) -> Option<char> {
    translate(if shift { CTRL_SHIFT_PUNCT } else { CTRL_PUNCT }, c)
}

impl Key {
    /// 英文模式只接受主鍵盤的六組 Ctrl 中文標點。
    pub fn english_punctuation(&self) -> Option<char> {
        if !self.ctrl || self.shift || self.alt || self.numpad {
            return None;
        }
        ctrl_punct_for(self.ch?, false)
    }
}

fn full_width(c: char, shift: bool) -> Option<char> {
    translate(if shift { SHIFT_FULL_WIDTH } else { FULL_WIDTH }, c)
}

/// 刪節號與破折號佔兩格
fn symbol_cand(c: char, start: usize) -> Cand {
    let text = vec![c; if matches!(c, '…' | '—') { 2 } else { 1 }];
    Cand { text, word: NO_WORD, start, len: 1, score: 0.0, learned: false }
}

/// 把切分的文字寫進緩衝區
fn show(cells: &mut [Cell], segs: &[Seg]) {
    for s in segs {
        for (c, &t) in cells[s.start..].iter_mut().zip(&s.text) {
            c.shown = Some(t);
        }
    }
}

fn utf16_len(text: &[char]) -> usize {
    text.iter().map(|c| c.len_utf16()).sum()
}

/// 編輯緩衝區以外的功能鍵：方向、翻頁、Backspace 等
fn is_edit_key(vk: u32) -> bool {
    matches!(vk, vk::BACK | vk::TAB | vk::ENTER | vk::ESC..=vk::DOWN | vk::DEL)
}

impl<'a> Editor<'a> {
    pub fn new(model: &'a Model, user: Option<&'a UserDict>) -> Self {
        Editor {
            cfg: Config::default(),
            dec: Decoder { model, user },
            comp: Composer::default(),
            prefix: false,
            cells: Vec::new(),
            segs: Vec::new(),
            cur: 0,
            ctx: 0,
            before: Vec::new(),
            seq: 0,
            typed: None,
            fixes: 0,
            menu: None,
            beep: false,
            commit: String::new(),
        }
    }

    pub fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.commit)
    }

    pub fn take_beep(&mut self) -> bool {
        std::mem::take(&mut self.beep)
    }

    pub fn is_empty(&self) -> bool {
        !self.composing() && self.menu.is_none()
    }

    fn composing(&self) -> bool {
        !self.cells.is_empty() || !self.comp.is_empty() || self.prefix
    }

    // ------------------------------------------------------------ 緩衝區
    /// 丟棄全部
    pub fn reset(&mut self) {
        self.menu = None;
        self.comp.clear();
        self.prefix = false;
        self.clear_buffer();
    }

    fn clear_buffer(&mut self) {
        self.cells.clear();
        self.segs.clear();
        self.cur = 0;
        self.ctx = 0;
        self.before.clear();
        self.typed = None;
        self.seq += 1;
    }

    /// 在位置 i 編輯會破壞涵蓋 i 的選定詞；拆成單字鎖定，使用者選過的字仍保持不變
    fn split_locks_at(&mut self, i: usize) {
        let inside = |s: &Seg| s.picked && s.start < i && i < s.end();
        if let Some(k) = self.segs.iter().position(inside) {
            let s = self.segs[k].clone();
            let single = |(j, &c)| Seg { start: s.start + j, len: 1, text: vec![c], word: NO_WORD, picked: true };
            self.segs.splice(k..=k, s.text.iter().enumerate().map(single));
        }
    }

    fn insert_cell(&mut self, c: Cell) {
        let at = self.cur;
        self.split_locks_at(at);
        if at > 0 && self.cells.get(at).is_some_and(|c| c.fixed == self.cells[at - 1].fixed) {
            self.unmark_fixed(at);
        }
        self.cells.insert(at, c);
        self.segs.retain(|s| s.picked);
        for s in self.segs.iter_mut().filter(|s| s.start >= at) {
            s.start += 1;
        }
        self.cur += 1;
        self.redecode(at, false);
        while self.cells.len() > self.cfg.max_len && self.segs.len() > 1 {
            self.commit_segs(1);
        }
    }

    fn erase_cell(&mut self, i: usize) {
        self.split_locks_at(i);
        self.split_locks_at(i + 1);
        self.unmark_fixed(i);
        self.cells.remove(i);
        self.segs.retain(|s| s.picked && s.start != i);
        for s in self.segs.iter_mut().filter(|s| s.start > i) {
            s.start -= 1;
        }
        if self.cur > i {
            self.cur -= 1;
        }
        self.redecode(i, true); // 刪字不應改動其他字
    }

    /// 涵蓋 i 的詞被插字或刪字，已經不是原本的詞
    fn unmark_fixed(&mut self, i: usize) {
        let id = self.cells[i].fixed;
        for c in self.cells.iter_mut().filter(|c| c.fixed == id) {
            c.fixed = 0;
        }
    }

    fn insert_literal(&mut self, c: char) {
        self.insert_cell(Cell { lit: Some(c), shown: Some(c), ..Cell::default() });
    }

    /// edit = 本次變動的位置；pick = 使用者選字或刪字，其餘位置一律不動
    fn redecode(&mut self, edit: usize, pick: bool) {
        // 輸入標點或下一段時，保留上一段的重排結果。
        let boundary = if pick { None } else { self.cells[..=edit].iter().rposition(|c| c.lit.is_some()) };
        for (i, c) in self.cells.iter_mut().enumerate() {
            let d = i.abs_diff(edit);
            c.hold = if pick || boundary.is_some_and(|end| i < end) {
                FROZEN
            } else if d >= self.cfg.freeze {
                FROZEN
            } else {
                self.cfg.hold * (d as f32 - 0.5)
            };
        }
        self.segs.retain(|s| s.picked);
        self.seq += 1;
        let rerank = self.cfg.rerank && !pick && self.cells[edit].lit.is_none();
        self.typed = rerank.then(|| Typed { cells: self.cells.clone(), locks: self.segs.clone(), at: edit });
        self.segs = self.dec.decode(&self.cells, &self.segs, self.ctx);
        show(&mut self.cells, &self.segs);
    }

    // ------------------------------------------------------------ 學習與送出
    fn prev_char(&self, pos: usize) -> Option<char> {
        self.cells[pos.checked_sub(1)?].shown
    }

    fn syls(&self, r: Range<usize>) -> Vec<Syl> {
        self.cells[r].iter().map(|c| c.syl).collect()
    }

    fn context(&self, start: usize, len: usize) -> Context<'_> {
        let next = self.cells.get(start + len).map_or(0, |c| c.syl);
        Context { prev: self.prev_char(start), next: Some(next), wrong: None }
    }

    /// 改正一個單字後，是否把它和相鄰的單字合起來學成一個詞。
    /// 瘦了、你再這類常見的組合要看前後文決定，不能當成一個詞
    fn is_new_word(&self, at: usize, pair: &[char; 2]) -> bool {
        let (model, syls) = (self.dec.model, self.syls(at..at + 2));
        let common = model
            .find(&syls[..1], &pair[..1])
            .zip(model.find(&syls[1..], &pair[1..]))
            .is_some_and(|(a, b)| model.uni(a) + model.bigram(a, b) >= COMMON_PAIR);
        !common || model.find(&syls, pair).is_some()
    }

    fn learn_from(&self, segs: &[Seg]) {
        let Some(user) = self.dec.user.filter(|_| self.cfg.learn) else { return };
        let picked = |s: &Seg| s.picked && self.cells[s.start].lit.is_none();
        // 連續親手選的單字是一個新詞（例如人名），錯的不是其中的單字
        let in_name = |i: usize| segs.iter().any(|s| s.len == 1 && picked(s) && (s.start + 1 == i || s.start == i + 1));
        let learn = |start: usize, text: &[char]| {
            let range = start..start + text.len();
            let wrong: Vec<char> = self.cells[range.clone()].iter().zip(text).map(|(c, &t)| c.wrong.unwrap_or(t)).collect();
            let wrong = Some(&wrong[..]).filter(|w| *w != text && !(text.len() == 1 && in_name(start)));
            user.learn(&self.syls(range), text, Context { wrong, ..self.context(start, text.len()) });
        };
        let n = segs.last().map_or(0, Seg::end);
        // 詞的後半還沒送出時，整個詞不算改完
        let cut = self.cells.get(n).map_or(0, |c| c.fixed);
        let fixed = |i: usize| Some(self.cells[i].fixed).filter(|&f| f != 0 && f != cut);
        // 詞裡改過的單字不單獨學：那個字要和整個詞一起看才對，單獨學會影響其他同音字
        for s in segs.iter().filter(|s| picked(s) && (s.len > 1 || fixed(s.start).is_none())) {
            learn(s.start, &s.text);
        }
        // 連續親手選的單字（例如人名）合起來學成一個新詞
        for run in segs.split(|s| !(picked(s) && s.len == 1)) {
            if (2..=4).contains(&run.len()) && run.iter().any(|s| fixed(s.start).is_none()) {
                learn(run[0].start, &run.iter().flat_map(|s| &s.text).copied().collect::<Vec<_>>());
            }
        }
        // 詞典沒有的詞（例如人名）常只錯一個字：和相鄰的單字合起來學，換了句子也認得
        let single = |s: &Seg| {
            s.len == 1 && self.cells[s.start].lit.is_none() && fixed(s.start).is_none() && !PRONOUNS.contains(s.text[0])
        };
        for pair in segs.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let text = [a.text[0], b.text[0]];
            if single(a) && single(b) && picked(a) != picked(b) && self.is_new_word(a.start, &text) {
                learn(a.start, &text);
            }
        }
        // 只改了詞的一部分：學改正後的整個詞
        let mut start = 0;
        for word in self.cells[..n].chunk_by(|a, b| a.fixed == b.fixed) {
            if fixed(start).is_some() {
                learn(start, &word.iter().filter_map(|c| c.shown).collect::<Vec<_>>());
            }
            start += word.len();
        }
    }

    /// 送出前 n 個詞；n >= 1
    fn commit_segs(&mut self, n: usize) {
        self.learn_from(&self.segs[..n]);
        let last = &self.segs[n - 1];
        let literal = self.cells[last.start].lit.is_some();
        self.ctx = if literal || last.word == NO_WORD { 0 } else { last.word };
        let len = last.end();
        let text: Vec<char> = self.segs.drain(..n).flat_map(|s| s.text).collect();
        self.commit.extend(&text);
        self.before.extend(text);
        self.cells.drain(..len);
        for s in &mut self.segs {
            s.start -= len;
        }
        self.seq += 1;
        self.typed = self.typed.take().filter(|t| t.at >= len && t.locks.iter().all(|s| s.start >= len || s.end() <= len));
        if let Some(t) = &mut self.typed {
            t.cells.drain(..len);
            t.locks.retain(|s| s.start >= len);
            t.locks.iter_mut().for_each(|s| s.start -= len);
            t.at -= len;
        }
        self.cur = self.cur.saturating_sub(len);
    }

    /// 送出全部（未完成的注音丟棄）
    pub fn commit_all(&mut self) {
        self.menu = None;
        self.keep_prefix();
        self.comp.clear();
        if !self.segs.is_empty() {
            self.commit_segs(self.segs.len());
        }
        self.clear_buffer();
    }

    /// 後面沒有接符號的 ` 就是字面的 `
    fn keep_prefix(&mut self) {
        if std::mem::take(&mut self.prefix) {
            self.insert_literal('`');
        }
    }

    /// 把游標前 len 個字存成使用者詞
    fn add_phrase(&mut self, len: usize) {
        let start = self.cur.checked_sub(len).filter(|&s| self.cells[s..self.cur].iter().all(|c| c.lit.is_none()));
        let (Some(user), Some(start)) = (self.dec.user, start) else {
            self.beep = true;
            return;
        };
        let text: Vec<char> = self.cells[start..self.cur].iter().filter_map(|c| c.shown).collect();
        user.learn(&self.syls(start..self.cur), &text, self.context(start, len));
    }

    // ------------------------------------------------------------ 重排
    /// 應用程式中游標前的文字；開始打一段字時設定，送出後清除
    pub fn set_before(&mut self, text: &str) {
        self.before = text.chars().collect();
    }

    /// 剛打完一個音節時，回傳要重排的內容；其他時候為 None
    pub fn rerank_job(&mut self) -> Option<Job> {
        let t = self.typed.take()?;
        Some(Job::new(self.seq, &t.cells, &t.locks, t.at, self.ctx, &self.before))
    }

    /// 套用重排的結果，回傳顯示的字有沒有改變。結果過期，或正在選字時不套用
    pub fn reranked(&mut self, r: Reranked) -> bool {
        let (Some(first), Some(last)) = (r.segs.first(), r.segs.last()) else { return false };
        if r.seq != self.seq || self.menu.is_some() {
            return false;
        }
        let range = first.start..last.end();
        let old = self.text();
        show(&mut self.cells, &r.segs);
        self.segs.retain(|s| !range.contains(&s.start));
        let at = self.segs.partition_point(|s| s.start < range.start);
        self.segs.splice(at..at, r.segs);
        old != self.text()
    }

    // ------------------------------------------------------------ 候選
    /// 目前切分中恰好結束在 pos 的詞
    fn word_before(&self, pos: usize) -> u32 {
        if pos == 0 {
            return self.ctx;
        }
        match self.segs.iter().find(|s| s.end() == pos) {
            Some(s) if self.cells[s.start].lit.is_some() => 0,
            Some(s) => s.word,
            None => NO_WORD,
        }
    }

    fn open_cands(&mut self) {
        self.menu = None;
        let n = self.cells.len();
        if n == 0 {
            return;
        }
        // 游標在字中間時，選游標右邊的字，和微軟注音相同
        let after = self.cur < n;
        let p = if after { self.cur } else { self.cur - 1 };
        let mut cands = Vec::new();
        if let Some(lit) = self.cells[p].lit {
            if let Some(a) = ALTERNATES.iter().find(|a| a.starts_with(lit)) {
                cands.extend(a.chars().map(|c| symbol_cand(c, p)));
                cands[0].text.truncate(1); // 緩衝區裡的這一格
            }
        } else {
            let max_len = self.dec.max_len();
            for len in (1..=max_len).rev() {
                let Some(start) = (if after { Some(p) } else { (p + 1).checked_sub(len) }) else { continue };
                if start + len <= n {
                    let (word, char) = (self.word_before(start), self.prev_char(start));
                    cands.extend(self.dec.candidates(&self.cells, start, len, word, char));
                }
            }
        }
        self.open_menu(cands, false);
    }

    fn open_menu(&mut self, cands: Vec<Cand>, symbols: bool) {
        if cands.is_empty() {
            self.beep = true;
        } else {
            self.menu = Some(Menu { cands, index: 0, symbols, expanded: false });
        }
    }

    /// 滑鼠或數字鍵；index 是全部候選中的索引
    pub fn pick_cand(&mut self, index: usize) {
        let Some(menu) = self.menu.take_if(|m| index < m.cands.len()) else { return };
        let c = &menu.cands[index];
        if menu.symbols {
            if self.cells.is_empty() {
                self.commit.extend(&c.text);
            } else {
                c.text.iter().for_each(|&s| self.insert_literal(s));
            }
            return;
        }
        let end = c.start + c.len;
        if self.cells[c.start].lit.is_some() {
            let symbol = Some(c.text[0]);
            (self.cells[c.start].lit, self.cells[c.start].shown) = (symbol, symbol);
            for s in self.segs.iter_mut().filter(|s| s.start == c.start) {
                s.text = vec![c.text[0]];
            }
            if let Some(&second) = c.text.get(1) {
                // 插入可能會先送出前面的字，所以從後面算游標的位置
                let tail = self.cells.len() - self.cur + usize::from(self.cur <= c.start);
                self.cur = c.start + 1;
                self.insert_literal(second);
                self.cur = self.cells.len().saturating_sub(tail);
            }
            return;
        }
        let around = |s: &&Seg| !s.picked && s.len > c.len && s.start <= c.start && end <= s.end();
        if let Some(s) = self.segs.iter().find(around) {
            let word = &mut self.cells[s.range()];
            if word.iter().all(|c| c.fixed == 0) {
                self.fixes += 1;
                word.iter_mut().for_each(|c| c.fixed = self.fixes);
            }
        }
        self.split_locks_at(c.start);
        self.split_locks_at(end);
        self.segs.retain(|s| s.picked && (s.end() <= c.start || s.start >= end));
        let at = self.segs.partition_point(|s| s.start <= c.start);
        self.segs.insert(at, Seg { start: c.start, len: c.len, text: c.text.clone(), word: c.word, picked: true });
        for (cell, &t) in self.cells[c.start..end].iter_mut().zip(&c.text) {
            cell.wrong = cell.wrong.or(cell.shown);
            cell.shown = Some(t);
        }
        self.redecode(c.start, true);
        if self.cur == c.start {
            self.cur = end; // 選完自動跳到下一個詞
        }
    }

    pub fn hover_cand(&mut self, index: usize) {
        if let Some(m) = self.menu.as_mut().filter(|m| index < m.cands.len()) {
            m.select(index, self.cfg.page_size);
        }
    }

    /// 忘記目前反白的學習紀錄
    fn forget_cand(&mut self) {
        let Some(m) = self.menu.as_ref().filter(|m| !m.symbols) else { return };
        let (index, expanded, c) = (m.index, m.expanded, &m.cands[m.index]);
        let Some(user) = self.dec.user.filter(|_| c.learned) else {
            self.beep = true;
            return;
        };
        user.forget(&self.syls(c.start..c.start + c.len), &c.text);
        self.open_cands();
        if let Some(m) = &mut self.menu {
            m.index = index.min(m.cands.len() - 1);
            m.expanded = expanded;
        }
    }

    /// 換到旁邊的一頁，留在同一列；dir 為 -1 或 +1。只有一頁時回傳 false
    pub fn page_by(&mut self, dir: i32) -> bool {
        let size = self.cfg.page_size;
        let Some(m) = &mut self.menu else { return false };
        let pages = m.cands.len().div_ceil(size);
        if pages < 2 {
            return false;
        }
        let page = (m.index / size).wrapping_add_signed(dir as isize).wrapping_add(pages) % pages;
        m.index = (page * size + m.index % size).min(m.cands.len() - 1);
        m.expanded = true;
        true
    }

    // ------------------------------------------------------------ 按鍵
    /// 無副作用，供 OnTestKeyDown 使用
    pub fn would_handle(&self, k: &Key) -> bool {
        if k.alt && !(k.ctrl && k.shift) {
            return false;                                    // Ctrl + Shift 的符號可以加按 Alt，例如 Ctrl + Alt + !
        }
        if k.ctrl {
            let Some(c) = k.ch.filter(|_| !k.numpad) else { return false };
            if ctrl_punct_for(c, k.shift).is_some() {
                return true;
            }
            let editing = !self.cells.is_empty() && self.comp.is_empty() && !self.prefix && self.menu.is_none();
            return editing && !k.shift && matches!(c, '2'..='6');
        }
        if self.menu.is_some() {
            return k.ch.is_some() || is_edit_key(k.vk);
        }
        if self.prefix {
            return k.ch.is_some() || k.vk == vk::SPACE || is_edit_key(k.vk);
        }
        if k.vk == vk::SPACE {
            return self.composing();
        }
        let Some(c) = k.ch else { return self.composing() && is_edit_key(k.vk) };
        if k.numpad {
            return self.composing();
        }
        if k.shift && c.is_ascii_lowercase() {
            // 開著 Caps Lock 時，應用程式會把 Shift 加字母打成小寫，改由川頁送出大寫。
            return k.caps || self.composing();
        }
        if k.shift {
            return half_width(c, true).is_some();
        }
        Composer::is_phone(c) || Composer::tone(c).is_some_and(|t| t > 0) || half_width(c, false).is_some() || c == '`'
    }

    /// 半形符號、英數和全形數字：沒有組字時直接送出
    fn type_symbol(&mut self, s: char) {
        if self.cells.is_empty() {
            self.commit.push(s);
        } else {
            self.insert_literal(s);
        }
    }

    /// 中文標點留在組字區，還可以按 ↓ 換成別的符號
    fn type_punct(&mut self, p: char) {
        self.insert_literal(p);
        if self.cfg.commit_on_punct && "，。！？；：".contains(p) {
            self.commit_all();
        }
    }

    /// 回傳是否吃掉此鍵
    pub fn press(&mut self, k: &Key) -> bool {
        if !self.would_handle(k) {
            return false;
        }
        if k.ctrl {
            self.press_ctrl(k);
        } else if self.menu.is_some() {
            self.press_in_menu(k);
        } else if self.prefix {
            self.press_after_prefix(k);
        } else if !self.comp.is_empty() {
            self.press_in_syllable(k);
        } else {
            match k.ch {
                Some(c) if k.vk != vk::SPACE => self.press_char(k, c),
                _ => self.press_edit(k.vk),
            }
        }
        true
    }

    fn press_ctrl(&mut self, k: &Key) {
        let Some(c) = k.ch else { return };
        let Some(p) = ctrl_punct_for(c, k.shift) else {
            return self.add_phrase(c as usize - '0' as usize);
        };
        self.leave_menu();
        self.comp.clear();
        self.prefix = false;
        self.type_punct(p);
    }

    /// 候選窗開著時打其他字：關閉候選窗
    fn leave_menu(&mut self) {
        self.menu = None;
    }

    fn press_in_menu(&mut self, k: &Key) {
        let Some(m) = &mut self.menu else { return };
        let (at, total, size) = (m.index, m.cands.len(), self.cfg.page_size);
        if let Some(c @ '1'..='9') = k.ch.filter(|_| !k.shift) {
            let i = c as usize - '1' as usize;
            let index = at / size * size + i;
            if i < size && index < total {
                self.pick_cand(index);
            } else {
                self.beep = true;
            }
            return;
        }
        match k.vk {
            vk::ENTER => self.pick_cand(at),
            vk::ESC | vk::BACK => self.menu = None,
            vk::UP => m.select((at + total - 1) % total, size),
            vk::DOWN => m.select((at + 1) % total, size),
            vk::HOME => m.select(0, size),
            vk::END => m.select(total - 1, size),
            vk::SPACE | vk::PG_DN | vk::RIGHT => _ = self.page_by(1),
            vk::PG_UP | vk::LEFT => _ = self.page_by(-1),
            vk::DEL => self.forget_cand(),
            vk::TAB => {}
            _ => {
                self.leave_menu();
                self.press(k);
            }
        }
    }

    /// 剛打了 `
    fn press_after_prefix(&mut self, k: &Key) {
        if let Some(s) = k.ch.filter(|_| !k.numpad).and_then(|c| full_width(c, k.shift)) {
            self.prefix = false;
            if s.is_numeric() {
                self.type_symbol(s);
            } else {
                self.type_punct(s);
            }
            return;
        }
        match k.vk {
            vk::ENTER if self.cells.is_empty() => self.commit_all(),
            vk::ENTER => self.keep_prefix(),
            vk::BACK | vk::ESC => self.prefix = false,
            vk::DOWN => {
                self.prefix = false;
                self.open_menu(SYMBOL_MENU.chars().map(|c| symbol_cand(c, 0)).collect(), true);
            }
            _ => self.beep = true,
        }
    }

    /// 注音尚未完成。符號、大寫字母和數字鍵台會取代它，和微軟注音相同
    fn press_in_syllable(&mut self, k: &Key) {
        let plain = k.ch.filter(|_| !k.numpad && !k.shift);
        let tone = if k.vk == vk::SPACE && !k.numpad && !k.shift {
            Some(0)
        } else {
            plain.and_then(Composer::tone)
        };
        if let Some(t) = tone {
            if !self.type_syllable(self.comp.get(t)) {
                self.beep = true; // 沒有這個音：保留注音讓使用者修改
                return;
            }
            self.comp.clear();
            return;
        }
        if plain.is_some_and(|c| self.comp.put(c)) {
            return;
        }
        match k.vk {
            vk::BACK => self.comp.backspace(),
            vk::ESC => self.comp.clear(),
            _ => match k.ch {
                Some(c) if k.vk != vk::SPACE => {
                    self.comp.clear();
                    self.press_char(k, c);
                }
                _ => self.beep = true, // 方向鍵等不動作，避免誤送
            },
        }
    }

    fn press_char(&mut self, k: &Key, c: char) {
        let letter = c.is_ascii_lowercase();
        if k.numpad || letter && k.shift {
            self.type_symbol(c.to_ascii_uppercase());
        } else if !k.shift && self.comp.put(c) {
        } else if !k.shift && c == '`' {
            self.prefix = true;
        } else if let Some(s) = half_width(c, k.shift) {
            self.type_symbol(s);
        } else if let Some(mark) = Composer::tone_mark(c) {
            self.insert_literal(mark); // 前面沒有注音：留在組字區，和微軟注音相同
        } else {
            self.beep = true;
        }
    }

    fn press_edit(&mut self, key: u32) {
        let n = self.cells.len();
        match key {
            vk::SPACE | vk::DOWN | vk::UP => self.open_cands(),
            vk::ENTER => self.commit_all(),
            vk::ESC => self.reset(),
            vk::BACK if self.cur > 0 => self.erase_cell(self.cur - 1),
            vk::DEL if self.cur < n => self.erase_cell(self.cur),
            vk::BACK | vk::DEL => self.beep = true,
            vk::LEFT => self.cur = self.cur.saturating_sub(1),
            vk::RIGHT => self.cur = (self.cur + 1).min(n),
            vk::HOME => self.cur = 0,
            vk::END => self.cur = n,
            _ => {}
        }
    }

    // ------------------------------------------------------------ 顯示
    /// 游標處還沒打完的部分：注音，或等待下一個鍵的 `
    fn unfinished(&self) -> String {
        if self.prefix { "`".into() } else { self.comp.text() }
    }

    /// 緩衝區 + 未打完的部分
    pub fn preedit(&self) -> String {
        let text = self.text();
        let (before, after) = text.split_at(self.cur);
        String::from_iter(before) + &self.unfinished() + &String::from_iter(after)
    }

    pub fn caret_utf16(&self) -> usize {
        utf16_len(&self.text()[..self.cur]) + self.unfinished().encode_utf16().count()
    }

    pub fn parts(&self) -> Vec<Part> {
        let total = self.preedit().encode_utf16().count();
        // 候選窗開啟時必無未打完的部分
        let (a, b) = match self.menu.as_ref().filter(|m| !m.symbols) {
            Some(m) => {
                let (c, text) = (&m.cands[m.index], self.text());
                (utf16_len(&text[..c.start]), utf16_len(&text[..c.start + c.len]))
            }
            None => (total, total),
        };
        [(0, a, false), (a, b, true), (b, total, false)]
            .into_iter()
            .filter(|(start, end, _)| start < end)
            .map(|(start, end, active)| Part { start, len: end - start, active })
            .collect()
    }

    pub fn cand_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn cands(&self) -> &[Cand] {
        self.menu.as_ref().map_or(&[], |m| &m.cands)
    }

    /// 反白候選所涵蓋的注音；標點與符號表為空
    pub fn cand_reading(&self) -> String {
        let Some(m) = self.menu.as_ref().filter(|m| !m.symbols) else { return String::new() };
        let c = &m.cands[m.index];
        let cells = &self.cells[c.start..c.start + c.len];
        if cells.iter().any(|c| c.lit.is_some()) {
            return String::new();
        }
        cells.iter().map(|c| Composer::to_text(c.syl)).collect::<Vec<_>>().join(" ")
    }

    pub fn cand_index(&self) -> usize {
        self.menu.as_ref().map_or(0, |m| m.index)
    }

    /// 候選窗要不要一次顯示全部候選
    pub fn cand_expanded(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| m.expanded)
    }

    // ------------------------------------------------------------ 測試與評測用
    pub fn type_syllable(&mut self, s: Syl) -> bool {
        let valid = self.dec.model.valid_syllable(s);
        if valid {
            self.insert_cell(Cell { syl: s, ..Cell::default() });
        }
        valid
    }

    pub fn text(&self) -> Vec<char> {
        self.cells.iter().map(|c| c.shown.unwrap_or_default()).collect()
    }

    pub fn segs(&self) -> &[Seg] {
        &self.segs
    }

    pub fn cursor(&self) -> usize {
        self.cur
    }
}
