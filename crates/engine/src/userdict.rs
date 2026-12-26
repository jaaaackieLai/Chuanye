//! 使用者學習：只記錄使用者「親手選過」的字詞，不學自動轉換結果。
//! 儲存為 append-only 文字檔，多個行程可同時附加；各行程以檔案大小判斷是否有新紀錄。
use crate::{
    bpmf::{Composer, Syl},
    model::hash_syllables,
};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};
use windows::Win32::Storage::FileSystem::FILE_APPEND_DATA;

const MAX_FILE: u64 = 64 << 20;
const MAX_WORD: usize = 16;

/// 一次改正的前後文
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// 前一個字（None = 句首）
    pub prev: Option<char>,
    /// 後一個音節（0 = 句尾或標點；None = 不知道）
    pub next: Option<Syl>,
    /// 改正之前自動選的字
    pub wrong: Option<&'a [char]>,
}

#[derive(Clone, Debug, Default)]
pub struct UserWord {
    pub text: Vec<char>,
    /// 最近一次選用的序號
    pub last: u32,
    /// 此讀音連續選用此詞的次數
    pub streak: u32,
    /// 前一個字 -> 最近序號（None = 句首）
    pub ctx: HashMap<Option<char>, u32>,
    /// (前一個字, 後一個音節) -> 最近序號
    pub around: HashMap<(Option<char>, Syl), u32>,
    /// 錯字區：自動選的錯字 -> 使用者把它改成此詞的次數
    pub fixes: HashMap<Vec<char>, u32>,
}

/// 內部自行上鎖，可由多個執行緒共用
#[derive(Default)]
pub struct UserDict(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    dir: Option<PathBuf>,
    /// 各檔案（見 FILES）已讀到的位置
    pos: [u64; 2],
    words: Words,
}

#[derive(Default)]
struct Words {
    seq: u32,
    max_len: usize,
    /// `lookup` 每次按鍵都會呼叫很多次，用 Arc 就不必複製內容
    by_reading: HashMap<u64, Arc<Vec<UserWord>>>,
}

/// 學習紀錄
pub const LEARNED_FILE: &str = "learned.txt";
/// 使用者自己編輯的自訂詞
pub const PHRASES_FILE: &str = "phrases.txt";
const FILES: [&str; 2] = [LEARNED_FILE, PHRASES_FILE];
const LOG: usize = 0;
const PHRASES: usize = 1;

/// 沒有學過的詞。查不到時共用這一份，不必每次配置記憶體
pub(crate) fn no_words() -> Arc<Vec<UserWord>> {
    static EMPTY: LazyLock<Arc<Vec<UserWord>>> = LazyLock::new(Arc::default);
    EMPTY.clone()
}

impl UserDict {
    /// dir = None 表示只存在記憶體
    pub fn new(dir: Option<&Path>) -> UserDict {
        UserDict(Mutex::new(Inner { dir: dir.map(Path::to_path_buf), ..Default::default() }))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 讀入其他行程新增的紀錄
    pub fn refresh(&self) {
        self.inner().refresh();
    }

    pub fn learn(&self, s: &[Syl], text: &[char], at: Context) {
        let mut d = self.inner();
        // 有檔案時先寫再讀回，讓所有行程看到相同順序；無法寫入時退回記憶體
        d.refresh();
        let wrong = String::from_iter(at.wrong.unwrap_or(&['^']));
        let next = at.next.map_or("?".into(), |n| if n == 0 { "$".into() } else { Composer::to_text(n) });
        if !d.append(&format!("{}\t{}\t{wrong}\t{next}\n", line('+', s, text), at.prev.unwrap_or('^'))) {
            d.words.add(s, text, at);
        }
    }

    pub fn forget(&self, s: &[Syl], text: &[char]) {
        let mut d = self.inner();
        d.tail(LOG);
        if !d.append(&format!("{}\n", line('-', s, text))) {
            d.words.remove(s, text);
        }
    }

    /// 此讀音學過的詞，依最近使用排序
    pub fn lookup(&self, s: &[Syl]) -> Arc<Vec<UserWord>> {
        let d = self.inner();
        if s.len() > d.words.max_len {
            return no_words();
        }
        d.words.by_reading.get(&hash_syllables(s)).cloned().unwrap_or_else(no_words)
    }

    pub fn max_len(&self) -> usize {
        self.inner().words.max_len
    }
}

fn line(op: char, s: &[Syl], text: &[char]) -> String {
    let reading: Vec<_> = s.iter().map(|&x| Composer::to_text(x)).collect();
    format!("{op}\t{}\t{}", String::from_iter(text), reading.join("-"))
}

impl Inner {
    fn refresh(&mut self) {
        self.tail(PHRASES);
        self.tail(LOG);
    }

    /// 讀入檔案新增的部分
    fn tail(&mut self, which: usize) {
        let Some(dir) = &self.dir else { return };
        let path = dir.join(FILES[which]);
        let Ok(size) = fs::metadata(&path).map(|m| m.len()) else { return };
        if size == self.pos[which] {
            return;
        }
        if size < self.pos[which] {
            // 檔案被使用者清空或編輯過：全部重讀
            self.words = Words::default();
            self.pos = [0; 2];
        }
        if size > MAX_FILE {
            return;
        }
        let pos = &mut self.pos[which];
        let Ok(buf) = read_range(&path, *pos, size - *pos) else { return };
        // 不完整的尾行留待下次
        let complete = buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        for l in buf[..complete].split_inclusive(|&b| b == b'\n') {
            self.words.apply_line(&String::from_utf8_lossy(&l[..l.len() - 1]));
        }
        *pos += complete as u64;
    }

    /// 寫入一行再讀回；回傳是否讀到新紀錄
    fn append(&mut self, line: &str) -> bool {
        let Some(dir) = &self.dir else { return false };
        let _ = fs::create_dir(dir);
        // FILE_APPEND_DATA：單次寫入的附加具原子性，跨行程不會互相覆蓋
        let f = OpenOptions::new().append(true).access_mode(FILE_APPEND_DATA.0).create(true).open(dir.join(FILES[LOG]));
        if let Ok(mut f) = f {
            let _ = f.write(line.as_bytes());
        }
        let before = self.pos[LOG];
        self.tail(LOG);
        self.pos[LOG] != before
    }
}

fn read_range(path: &Path, pos: u64, len: u64) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(pos))?;
    let mut buf = Vec::new();
    f.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

impl Words {
    /// 格式：[+|-] 詞 音節-音節 [前字 [被改掉的錯字 [後一個音節]]]；自訂詞檔可省略 +，音節也可用空白分隔。格式不符的行略過
    fn apply_line(&mut self, raw: &str) {
        let l = raw.strip_prefix('\u{FEFF}').unwrap_or(raw).replace('\r', "");
        let mut fields = l.split(['\t', ' ']).filter(|f| !f.is_empty()).peekable();
        if fields.peek().is_none_or(|f| f.starts_with('#')) {
            return;
        }
        let op = fields.next_if(|&f| f == "+" || f == "-");
        let Some(text) = fields.next().map(|t| t.chars().collect::<Vec<_>>()) else { return };
        let mut syls = Vec::new();
        while syls.len() < text.len() {
            let Some(f) = fields.next() else { return };
            for s in f.split('-') {
                let Some(s) = Composer::parse(s) else { return };
                syls.push(s);
            }
        }
        if syls.len() != text.len() || text.len() > MAX_WORD {
            return;
        }
        if op == Some("-") {
            self.remove(&syls, &text);
        } else {
            let prev = fields.next().and_then(|f| f.chars().next()).filter(|&c| c != '^' && c != '\0');
            let wrong = fields.next().filter(|&f| f != "^").map(|f| f.chars().collect::<Vec<_>>()).filter(|w| w.len() == text.len() && *w != text);
            let next = fields.next().and_then(|f| if f == "$" { Some(0) } else { Composer::parse(f) });
            self.add(&syls, &text, Context { prev, next, wrong: wrong.as_deref() });
        }
    }

    fn add(&mut self, s: &[Syl], text: &[char], at: Context) {
        let v = Arc::make_mut(self.by_reading.entry(hash_syllables(s)).or_default());
        let mut w = match v.iter().position(|w| w.text == text) {
            Some(i) => v.remove(i),
            None => UserWord { text: text.to_vec(), ..Default::default() },
        };
        self.seq += 1;
        w.last = self.seq;
        w.streak += 1;
        w.ctx.insert(at.prev, self.seq);
        if let Some(next) = at.next {
            w.around.insert((at.prev, next), self.seq);
        }
        for other in v.iter_mut() {
            other.streak = 0;
        }
        if let Some(wrong) = at.wrong {
            // 改回來時抵銷先前的紀錄，不會兩邊都加分
            let undo = v.iter_mut().find(|o| o.text == wrong).and_then(|o| o.fixes.get_mut(text)).filter(|n| **n > 0);
            match undo {
                Some(n) => *n -= 1,
                None => *w.fixes.entry(wrong.to_vec()).or_default() += 1,
            }
        }
        v.insert(0, w); // 最近使用者排最前
        self.max_len = self.max_len.max(s.len());
    }

    fn remove(&mut self, s: &[Syl], text: &[char]) {
        if let Some(v) = self.by_reading.get_mut(&hash_syllables(s)) {
            Arc::make_mut(v).retain(|w| w.text != text);
        }
    }
}
