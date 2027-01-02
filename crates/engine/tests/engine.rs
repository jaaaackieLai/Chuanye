//! 引擎測試。需要 build/model.bin，可用環境變數 CY_MODEL 指定其他模型。
use engine::*;
use std::{fs, path::Path, path::PathBuf, sync::LazyLock};

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let default = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/model.bin");
    let path = std::env::var_os("CY_MODEL").map_or(PathBuf::from(default), PathBuf::from);
    Model::load(&path).unwrap_or_else(|| panic!("無法載入模型 {}", path.display()))
});

const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
const UNSHIFTED: &str = "`1234567890-=[]\\;',./";

/// 模擬鍵盤輸入，並收集送出的文字
struct Typist<'a> {
    user: &'a UserDict,
    e: Editor<'a>,
    out: String,
}

impl<'a> Typist<'a> {
    fn new(user: &'a UserDict) -> Self {
        user.refresh();
        Typist { user, e: Editor::new(&MODEL, Some(user)), out: String::new() }
    }

    fn key(&mut self, k: Key) -> bool {
        let would = self.e.would_handle(&k);
        let handled = self.e.press(&k);
        assert_eq!(would, handled, "{k:?}");
        self.out += &self.e.take_commit();
        handled
    }

    fn vk(&mut self, vk: u32) -> bool {
        self.key(Key { vk, ..Key::default() })
    }

    /// 美式鍵盤上打出 c 的按鍵
    fn ch(&mut self, c: char) -> bool {
        let base = SHIFTED.find(c).map_or(c.to_ascii_lowercase(), |i| UNSHIFTED.as_bytes()[i] as char);
        self.key(Key { vk: base.to_ascii_uppercase() as u32, ch: Some(base), shift: base != c, ..Key::default() })
    }

    fn type_keys(&mut self, s: &str) -> &mut Self {
        for c in s.chars() {
            self.ch(c);
        }
        self
    }

    fn pick(&mut self, text: &str) -> bool {
        let Some(i) = self.e.cands().iter().position(|c| string(&c.text) == text) else { return false };
        self.e.pick_cand(i);
        self.out += &self.e.take_commit();
        true
    }

    fn p(&self) -> String {
        self.e.preedit()
    }
}

/// 只存在記憶體的學習紀錄，每次呼叫都是新的
fn memory() -> &'static UserDict {
    Box::leak(Box::new(UserDict::new(None)))
}

fn typist() -> Typist<'static> {
    Typist::new(memory())
}

fn string(s: &[char]) -> String {
    s.iter().collect()
}

fn ctrl(ch: char, shift: bool) -> Key {
    Key { vk: 0xBA, ch: Some(ch), shift, ctrl: true, ..Key::default() }
}

/// 與 C 的 rand 相同的線性同餘亂數，讓失敗可以重現
struct Rng(u32);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(1103515245).wrapping_add(12345);
        (self.0 >> 16) as usize % n
    }
}

#[test]
fn basic() {
    let mut t = typist();
    assert_eq!(t.type_keys("ji3").p(), "我");

    let mut t = typist();
    assert_eq!(t.type_keys("su3cl3").p(), "你好");
    assert_eq!(t.type_keys("g4ru,4").p(), "你好世界");
    t.vk(vk::ENTER);
    assert_eq!(t.out, "你好世界");
    assert!(t.e.is_empty());

    let mut t = typist();
    assert_eq!(t.type_keys("5j").p(), "ㄓㄨ");
    t.vk(vk::BACK);
    assert_eq!(t.p(), "ㄓ");
    t.vk(vk::BACK);
    assert!(t.e.is_empty());
    assert!(!t.vk(vk::BACK));
    assert!(!t.vk(vk::ENTER));
    assert!(!t.ch(' '));

    // 順序打反：同類覆蓋、不同類可任意順序
    assert_eq!(typist().type_keys("j5 ").p(), "朱");

    // 無此音不清空
    let mut t = typist();
    t.type_keys("5jup;6");
    assert!(t.e.take_beep());
    assert!(!t.e.is_empty());
    t.vk(vk::ESC);
    assert!(t.e.is_empty());
}

#[test]
fn pick_locked() {
    let mut t = typist();
    t.type_keys("w8 ");
    t.vk(vk::DOWN);
    assert!(t.e.cand_open());
    assert!(t.pick("她"));
    assert_eq!(t.p(), "她");
    // 後續輸入不得更動
    t.type_keys("g4u/6vu04y942k7");
    assert!(t.p().starts_with('她'));
    // 插入刪除也不得更動
    t.vk(vk::HOME);
    t.type_keys("ji3");
    assert_eq!(t.p().chars().nth(1), Some('她'));
    t.vk(vk::BACK);
    assert!(t.p().starts_with('她'));
}

#[test]
fn pick_does_not_disturb_others() {
    const KEYS: &str = "ji3ap6g4rup wu0 2k7g6fu/ ";
    let before = typist().type_keys(KEYS).e.text();
    for p in 0..before.len() {
        let mut t = typist();
        t.type_keys(KEYS);
        t.vk(vk::HOME);
        for _ in 0..p {
            t.vk(vk::RIGHT);
        }
        t.vk(vk::DOWN);
        if !t.e.cand_open() {
            continue;
        }
        let i = t.e.cands().len().min(13) - 1;
        let picked = t.e.cands()[i].start..t.e.cands()[i].start + t.e.cands()[i].len;
        t.e.pick_cand(i);
        let after = t.e.text();
        assert_eq!(after.len(), before.len());
        for i in (0..before.len()).filter(|i| !picked.contains(i)) {
            assert_eq!(after[i], before[i], "選 {picked:?} 改到第 {i} 個字");
        }
    }
}

/// 性質測試：距離 >= freeze 的字永不改變
#[test]
fn frozen() {
    const SYLLABLES: [&str; 18] = [
        "ji3", "su3", "w8 ", "2k7", "g4", "ru,4", "u4", "y94", "vu04", "5k4", "ek7", "1j4", "g/ ", "2u4", "t/6", "x94",
        "fm4", "rm ",
    ];
    let mut rng = Rng(12345);
    for _ in 0..300 {
        let mut t = typist();
        let mut before: Vec<u16> = Vec::new();
        for _ in 0..25 {
            t.type_keys(SYLLABLES[rng.below(18)]);
            let now: Vec<u16> = t.p().encode_utf16().collect();
            let fixed = now.len().saturating_sub(t.e.cfg.freeze).min(before.len());
            assert_eq!(now[..fixed], before[..fixed]);
            before = now;
        }
    }
}

#[test]
fn learning() {
    // 同前文：一次就學會
    let mut t = typist();
    t.type_keys("5p b03");
    t.vk(vk::HOME);
    t.vk(vk::DOWN);
    assert!(t.e.cand_open());
    let picked = string(&t.e.cands()[1].text);
    t.e.pick_cand(1);
    t.vk(vk::END);
    t.vk(vk::ENTER);
    assert!(t.type_keys("5p b03").p().starts_with(&picked));

    // 逐字選出的人名會合成新詞
    let mut n = typist();
    n.type_keys("vul3jp6");
    n.vk(vk::HOME);
    n.vk(vk::DOWN);
    assert!(n.pick("筱"));
    n.vk(vk::DOWN);
    assert!(n.pick("雯"));
    assert_eq!(n.p(), "筱雯");
    n.vk(vk::ENTER);
    assert_eq!(n.type_keys("ji3vul3jp6").p(), "我筱雯");

    // 自動轉換不學習
    let mut a = typist();
    a.type_keys("su3cl3");
    a.vk(vk::ENTER);
    assert!(a.user.lookup(&[Composer::parse("ㄋㄧˇ").unwrap()]).is_empty());

    // 忘記
    n.vk(vk::ESC);
    n.type_keys("vul3jp6");
    n.vk(vk::DOWN);
    assert_eq!(string(&n.e.cands()[0].text), "筱雯");
    n.vk(vk::DEL);
    assert_ne!(string(&n.e.cands()[0].text), "筱雯");

    // Ctrl+2 加詞
    let mut k = typist();
    k.type_keys("vul3jp6");
    assert!(k.key(ctrl('2', false)));
    assert_eq!(k.user.max_len(), 2);
    assert!(!k.key(ctrl('c', false)));
}

/// 測試用的暫存資料夾，結束時刪除
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("chuanye-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn dict(&self) -> UserDict {
        UserDict::new(Some(&self.0))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 只改詞裡的一個字：記住改正後的整個詞，換句子也有效，而且不影響同音的其他字
#[test]
fn learns_the_corrected_word() {
    let mut t = typist();
    assert_eq!(t.type_keys("2k7g4ru,4").p(), "的世界");
    t.vk(vk::HOME);
    t.vk(vk::RIGHT);
    t.vk(vk::DOWN);
    assert!(t.pick("視"));
    assert_eq!(t.p(), "的視界");
    t.vk(vk::ENTER);
    assert_eq!(t.type_keys("2k7g4ru,4").p(), "的視界");
    t.vk(vk::ESC);
    assert_eq!(t.type_keys("ji3g4ru,4").p(), "我視界");
    t.vk(vk::ESC);
    assert_eq!(t.type_keys("2k7g4").p(), typist().type_keys("2k7g4").p());
    t.vk(vk::ESC);

    // 改完又在詞的中間插字：那個詞已經不存在，不能學
    let mut u = typist();
    u.type_keys("g4ru,4");
    u.vk(vk::HOME);
    u.vk(vk::DOWN);
    assert!(u.pick("視"));
    u.type_keys("ji3");
    assert!(u.p().starts_with("視我"));
    u.vk(vk::ENTER);
    assert!(u.user.lookup(&[Composer::parse("ㄐㄧㄝˋ").unwrap()]).is_empty(), "沒選過的字不能學");
    // 和沒有學過的結果相同
    assert_eq!(u.type_keys("ji3g4ru,4").p(), typist().type_keys("ji3g4ru,4").p());
    u.vk(vk::ESC);
    assert_eq!(u.type_keys("g4ru,4").p(), "世界");
}

/// 改正第 at 個字，再送出
fn correct(user: &UserDict, reading: &str, at: usize, to: &str) {
    let mut e = Editor::new(&MODEL, Some(user));
    for s in reading.split(' ') {
        assert!(e.type_syllable(Composer::parse(s).unwrap()), "{s}");
    }
    let press = |e: &mut Editor, vk| assert!(e.press(&Key { vk, ..Key::default() }));
    press(&mut e, vk::HOME);
    (0..at).for_each(|_| press(&mut e, vk::RIGHT));
    press(&mut e, vk::DOWN);
    let i = e.cands().iter().position(|c| string(&c.text) == to).expect(to);
    e.pick_cand(i);
    e.commit_all();
}

fn convert(user: &UserDict, reading: &str) -> String {
    let mut e = Editor::new(&MODEL, Some(user));
    for s in reading.split(' ') {
        assert!(e.type_syllable(Composer::parse(s).unwrap()), "{s}");
    }
    string(&e.text())
}

/// 常用字改正後，前後文相同才照用；換了句子由前後文決定，不能越用越錯
#[test]
fn corrections_do_not_spread_to_other_sentences() {
    let u = memory();
    let again = "ㄋㄧˇ ㄗㄞˋ ㄉㄥˇ ㄨㄛˇ ㄧˊ ㄒㄧㄚˋ";
    assert_eq!(convert(u, again), "你在等我一下");
    correct(u, again, 1, "再");
    assert_eq!(convert(u, again), "你再等我一下");
    for (reading, text) in [
        ("ㄋㄧˇ ㄗㄞˋ ㄗㄨㄛˋ ㄕㄣˊ ㄇㄜ˙", "你在做什麼"),
        ("ㄊㄚ ㄗㄞˋ ㄉㄥˇ ㄨㄛˇ", "他在等我"),
        ("ㄨㄛˇ ㄇㄣ˙ ㄗㄞˋ ㄐㄧㄚ", "我們在家"),
    ] {
        assert_eq!(convert(u, reading), text);
    }
}

/// 錯字區：同一個錯字改正越多次，換了句子也越容易選對；改回來則會抵銷
#[test]
fn repeated_corrections_add_up() {
    let u = memory();
    let target = "ㄨㄛˇ ㄖㄣˋ ㄕˋ ㄔㄣˊ";
    assert_eq!(convert(u, target), "我認識陳");
    correct(u, "ㄊㄚ ㄒㄧㄥˋ ㄔㄣˊ", 2, "沉");
    let second = "ㄊㄚ ㄐㄧㄠˋ ㄔㄣˊ";
    assert_eq!(convert(u, second), "他叫陳");
    correct(u, second, 2, "沉");
    assert_eq!(convert(u, target), "我認識沉");
    let sinks = || u.lookup(&[Composer::parse("ㄔㄣˊ").unwrap()]).iter().find(|w| w.text == ['沉']).unwrap().fixes.clone();
    assert_eq!(sinks()[&vec!['陳']], 2);
    correct(u, target, 3, "陳");
    assert_eq!(sinks()[&vec!['陳']], 1);
    assert_eq!(convert(u, target), "我認識陳");
}

/// 人名錯的是後一個字時，換了句子也認得整個名字
#[test]
fn learns_names_corrected_at_the_end() {
    let u = memory();
    let target = "ㄨㄛˇ ㄖㄣˋ ㄕˋ ㄧˇ ㄔㄣˊ";
    assert!(!convert(u, target).ends_with('宸'));
    correct(u, "ㄧˇ ㄔㄣˊ ㄗㄞˋ ㄐㄧㄚ", 1, "宸");
    let name = convert(u, "ㄧˇ ㄔㄣˊ ㄗㄞˋ ㄐㄧㄚ");
    assert_eq!(convert(u, target), format!("我認識{}", &name[..6]));
}

/// 學習紀錄的格式：詞、注音、前一個字、被改掉的錯字、後一個音節。2.0.0 的紀錄仍可使用
#[test]
fn correction_records_survive_a_restart() {
    let tmp = TempDir::new("corrections");
    let dir = &tmp.0;
    let u = UserDict::new(Some(dir));
    let again = "ㄋㄧˇ ㄗㄞˋ ㄉㄥˇ ㄨㄛˇ ㄧˊ ㄒㄧㄚˋ";
    correct(&u, again, 1, "再");
    let log = fs::read_to_string(dir.join("learned.txt")).unwrap();
    assert!(log.lines().any(|l| l == "+\t再\tㄗㄞˋ\t你\t在\tㄉㄥˇ"), "{log}");
    let fresh = UserDict::new(Some(dir));
    fresh.refresh();
    assert_eq!(convert(&fresh, again), "你再等我一下");

    // 沒有取代任何字的紀錄，讀回來也不能算成改正
    fs::write(dir.join("learned.txt"), "").unwrap();
    let kept = UserDict::new(Some(dir));
    correct(&kept, "ㄔㄣˊ", 0, "陳");
    let words = kept.lookup(&[Composer::parse("ㄔㄣˊ").unwrap()]);
    assert_eq!((words.len(), words[0].fixes.len()), (1, 0));

    fs::write(dir.join("learned.txt"), "+\t再\tㄗㄞˋ\t你\n").unwrap();
    let old = UserDict::new(Some(dir));
    old.refresh();
    assert_eq!(convert(&old, again), "你再等我一下");
}

/// data/lexicon.json 的詞：同音錯字排在後面、打錯注音也認得、兩個都對時看前後文
#[test]
fn shared_lexicon() {
    let u = memory();
    for (reading, text) in [
        ("ㄧˋ ㄍㄨˇ ㄗㄨㄛˋ ㄑㄧˋ", "一鼓作氣"),
        ("ㄕㄣ ㄈㄣˋ ㄓㄥˋ", "身分證"),
        ("ㄧㄣ ㄍㄞ", "應該"),
        ("ㄧˇ ㄐㄧㄣ", "已經"),
        ("ㄋㄟˋ ㄍㄜ˙", "那個"),
        ("ㄨㄛˇ ㄉㄟˇ ㄗㄡˇ ㄌㄜ˙", "我得走了"),
    ] {
        assert_eq!(convert(u, reading), text);
    }
}

/// 日常句子的整體品質：改動詞庫、模型或解碼器後，錯字不可以變多
#[test]
fn everyday_sentences() {
    let user = memory();
    let (mut wrong, mut list) = (0, String::new());
    let mut lines = 0;
    for l in include_str!("../../../tests/sentences.tsv").lines().filter(|l| !l.starts_with('#')) {
        let (text, reading) = l.split_once('\t').unwrap();
        let got = convert(user, reading);
        let n = got.chars().zip(text.chars()).filter(|(a, b)| a != b).count();
        assert_eq!(got.chars().count(), text.chars().count(), "{text}");
        if n > 0 {
            list += &format!("{text} → {got}\n");
        }
        wrong += n;
        lines += 1;
    }
    assert!(lines > 250 && wrong <= 25, "{lines} 句中錯 {wrong} 字：\n{list}");
}

/// 人名只錯一個字：和後一個字合起來記住。代名詞除外
#[test]
fn learns_names_but_not_pronouns() {
    let mut n = typist();
    n.type_keys("vul3jp6");
    n.vk(vk::HOME);
    n.vk(vk::DOWN);
    assert!(n.pick("筱"));
    let name = n.p();
    n.vk(vk::ENTER);
    assert_eq!(n.type_keys("ji3vul3jp6").p(), format!("我{name}"));

    let mut p = typist();
    assert_eq!(p.type_keys("w8 2k7").p(), "他的");
    p.vk(vk::HOME);
    p.vk(vk::DOWN);
    assert!(p.pick("她"));
    p.vk(vk::ENTER);
    let before = typist().type_keys("gji w8 2k7").p();
    assert_eq!(p.type_keys("gji w8 2k7").p(), before);
}

#[test]
fn shared_file() {
    let dir = TempDir::new("shared");
    fs::write(dir.0.join("learned.txt"), "").unwrap();
    let phrases = "\u{FEFF}# c\r\n王筱雯 ㄨㄤˊ ㄒㄧㄠˇ ㄨㄣˊ\r\n壞行\r\n";
    fs::write(dir.0.join("phrases.txt"), phrases).unwrap();
    let (da, db, dc) = (dir.dict(), dir.dict(), dir.dict());
    let (mut a, mut b) = (Typist::new(&da), Typist::new(&db));
    assert_eq!(a.type_keys("j;6vul3jp6").p(), "王筱雯");
    a.vk(vk::ESC);
    // 另一個行程看得到
    a.type_keys("w8 ");
    a.vk(vk::DOWN);
    assert!(a.pick("牠"));
    a.vk(vk::ENTER);
    b.user.refresh();
    assert_eq!(b.type_keys("w8 ").p(), "牠");
    assert_eq!(Typist::new(&dc).type_keys("w8 ").p(), "牠");
}

#[test]
fn editing() {
    let mut t = typist();
    t.type_keys("su3cl3g4ru,4");
    t.vk(vk::LEFT);
    t.vk(vk::LEFT);
    assert_eq!(t.e.caret_utf16(), 2);
    assert_eq!(t.type_keys("?").p(), "你好?世界");
    t.vk(vk::BACK);
    assert_eq!(t.p(), "你好世界");
    t.vk(vk::DEL);
    assert_eq!(t.p(), "你好界");
    t.vk(vk::END);
    assert_eq!(t.type_keys("ji").p(), "你好界ㄨㄛ");
    assert_eq!(t.e.caret_utf16(), 5);
    t.vk(vk::ENTER);
    assert!(!t.e.is_empty());
    t.vk(vk::ESC);
    assert_eq!(t.p(), "你好界");
    t.vk(vk::ESC);
    assert!(t.e.is_empty());
    assert_eq!(t.out, "");
}

/// 每個符號鍵打出的符號，是在 Windows 11 的微軟注音上逐鍵測得的結果
#[test]
fn symbol_keys_type_half_width() {
    for c in "=[]\\'".chars().chain(SHIFTED.chars()) {
        let mut t = typist();
        assert!(t.ch(c));
        assert!(t.e.is_empty(), "{c} 應該直接送出");
        assert_eq!(t.out, c.to_string());
        let mut t = typist();
        assert_eq!(t.type_keys("ji3").type_keys(&c.to_string()).p(), format!("我{c}"));
    }
}

#[test]
fn ctrl_types_chinese_punctuation() {
    let wants = [(",.;'[]", false, "，。；、【】"), ("1;/90[]", true, "！：？｢｣｛｝")];
    for (keys, shift, puncts) in wants {
        for (c, want) in keys.chars().zip(puncts.chars()) {
            // 留在組字區，還可以換成別的符號
            let mut t = typist();
            assert!(t.key(ctrl(c, shift)));
            assert_eq!((t.p(), t.out.as_str()), (want.to_string(), ""));
            let mut t = typist();
            t.type_keys("ji3").key(ctrl(c, shift));
            assert_eq!(t.p(), format!("我{want}"));
        }
    }
    // 加按 Alt 也一樣，例如 Ctrl + Alt + !；沒有 Shift 的 Ctrl + Alt 留給程式
    for (c, want) in "1;/90[]".chars().zip("！：？｢｣｛｝".chars()) {
        let mut t = typist();
        assert!(t.key(Key { alt: true, ..ctrl(c, true) }));
        assert_eq!(t.p(), want.to_string());
        assert!(!typist().key(Key { alt: true, ..ctrl(c, false) }));
        assert!(!typist().key(Key { alt: true, ctrl: false, ..ctrl(c, true) }));
    }
    // 其他組合留給程式
    for (keys, shift) in [("`1234567890-=\\/cvsma", false), ("`2345678-=\\',.cvsma", true)] {
        assert!(keys.chars().all(|c| !typist().key(ctrl(c, shift))));
    }

    // 候選窗開著也能打
    let mut v = typist();
    v.type_keys("g4");
    v.vk(vk::DOWN);
    v.key(ctrl(',', false));
    assert!(!v.e.cand_open());
    assert_eq!(v.p().chars().collect::<Vec<_>>()[1..], ['，']);
}

/// 注音還沒打完時按符號鍵：丟棄注音，照樣打出符號，不能擋掉
#[test]
fn symbols_replace_an_unfinished_syllable() {
    // w/ 是 ㄊㄥ
    assert_eq!(typist().type_keys("~!@w/#$%^&*()_={}[]|\\:").out, "~!@#$%^&*()_={}[]|\\:");
    for c in "=[]\\'".chars().chain(SHIFTED.chars()) {
        let mut t = typist();
        assert_eq!(t.type_keys("w/").type_keys(&c.to_string()).out, c.to_string());
        assert!(t.e.is_empty());
        assert_eq!(typist().type_keys("ji3w/").type_keys(&c.to_string()).p(), format!("我{c}"));
    }
    let mut t = typist();
    t.type_keys("ji3w/").key(ctrl(',', false));
    assert_eq!(t.p(), "我，");
    assert_eq!(typist().type_keys("ji3w/`(").p(), "我（");
    assert_eq!(typist().type_keys("ji3w/A").p(), "我A");
    assert_eq!(typist().type_keys("w/A").out, "A");
}

/// 翻頁時展開全部候選字：每欄是一頁，←→ 換欄並留在同一列，數字鍵選目前這一欄
#[test]
fn paging_expands_all_candidates() {
    let open = || {
        let mut t = typist();
        t.type_keys("g4").vk(vk::DOWN);
        assert!(!t.e.cand_expanded() && t.e.cands().len() > 27);
        t
    };
    for next in [vk::RIGHT, vk::PG_DN, vk::SPACE] {
        let mut t = open();
        t.vk(next);
        assert!(t.e.cand_expanded());
        assert_eq!(t.e.cand_index(), 9);
    }
    // 第 3 欄的第 3 個字
    let mut t = open();
    let want: String = t.e.cands()[20].text.iter().collect();
    t.vk(vk::RIGHT);
    t.vk(vk::RIGHT);
    assert_eq!(t.type_keys("3").p(), want);
    // 換欄留在同一列；回到第 1 欄仍然展開
    let mut t = open();
    t.vk(vk::DOWN);
    assert!(!t.e.cand_expanded());
    t.vk(vk::RIGHT);
    assert_eq!(t.e.cand_index(), 10);
    t.vk(vk::LEFT);
    assert_eq!((t.e.cand_index(), t.e.cand_expanded()), (1, true));
    // 最後一欄比較短時，停在最後一個字
    let n = t.e.cands().len();
    for _ in 0..7 {
        t.vk(vk::DOWN);
    }
    t.vk(vk::LEFT);
    assert_eq!(t.e.cand_index(), (8 + (n - 1) / 9 * 9).min(n - 1));
    // 往下離開第 1 欄也會展開；重新打開時回到一欄
    let mut t = open();
    for _ in 0..9 {
        t.vk(vk::DOWN);
    }
    assert!(t.e.cand_expanded());
    t.vk(vk::ESC);
    t.vk(vk::DOWN);
    assert!(!t.e.cand_expanded());
    // 只有一頁時不展開
    let mut t = typist();
    t.type_keys("zi6").vk(vk::DOWN);
    t.vk(vk::RIGHT);
    assert!(!t.e.cand_expanded());
}

/// 前面沒有注音時，聲調鍵打出聲調符號，留在組字區。預期值是微軟注音的實測結果
#[test]
fn lone_tone_keys_type_tone_marks() {
    for (keys, want) in [("3", "ˇ"), ("4", "ˋ"), ("6", "ˊ"), ("7", "˙"), ("33", "ˇˇ"), ("3467", "ˇˋˊ˙"), ("3su3", "ˇ你"), ("su34", "你ˋ"), ("su33cl3", "你ˇ好")] {
        let mut t = typist();
        t.type_keys(keys);
        assert_eq!((t.p().as_str(), t.out.as_str()), (want, ""), "{keys}");
        t.vk(vk::ENTER);
        assert_eq!(t.out, want, "{keys}");
        assert!(t.e.is_empty());
    }
    let mut t = typist();
    t.type_keys("3").vk(vk::BACK);
    assert!(t.e.is_empty());
    // 游標在字的中間
    let mut t = typist();
    t.type_keys("su3cl3").vk(vk::LEFT);
    assert_eq!(t.type_keys("4").p(), "你ˋ好");
}

/// ` 再按一個鍵，打出那個鍵的全形
#[test]
fn backtick_types_full_width() {
    let shifted = "～！＠＃＄％︿＆＊（）＿＋｛｝｜：＂＜＞？";
    let wants = [(UNSHIFTED, "‵１２３４５６７８９０－＝［］＼；、，。／"), (SHIFTED, shifted)];
    for (c, want) in wants.iter().flat_map(|(keys, wants)| keys.chars().zip(wants.chars())) {
        let mut t = typist();
        assert_eq!(t.type_keys("`").p(), "`");
        assert_eq!(t.e.caret_utf16(), 1);
        t.ch(c);
        // 數字直接送出，其他留在組字區
        let digit = want.is_numeric();
        assert_eq!(if digit { t.out.clone() } else { t.p() }, want.to_string(), "`{c}");
        assert_eq!(t.e.is_empty(), digit);
        assert_eq!(typist().type_keys("ji3`").type_keys(&c.to_string()).p(), format!("我{want}"));
    }
}

#[test]
fn unfinished_backtick() {
    let after = |vk: u32| {
        let mut t = typist();
        t.type_keys("ji3`");
        assert_eq!(t.p(), "我`");
        t.vk(vk);
        (t.p(), t.type_keys("+").p())
    };
    let both = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(after(vk::BACK), both("我", "我+"));
    assert_eq!(after(vk::ESC), both("我", "我+"));
    assert_eq!(after(vk::ENTER), both("我`", "我`+"));
    // 其他鍵不動作，仍然等下一個符號
    for vk in [vk::SPACE, vk::LEFT, vk::TAB, 'A' as u32] {
        assert_eq!(after(vk), both("我`", "我＋"));
    }
    let mut t = typist();
    t.type_keys("`").vk(vk::ENTER);
    assert_eq!((t.out.as_str(), t.e.is_empty()), ("`", true));
    let mut t = typist();
    t.type_keys("`").key(ctrl(',', false));
    assert_eq!(t.p(), "，");
    // 切換到英文模式或離開輸入框時，已經顯示的 ` 不會消失
    let mut t = typist();
    t.type_keys("ji3`").e.commit_all();
    assert_eq!(t.e.take_commit(), "我`");
}

/// ` 之後按 ↓ 打開符號表
#[test]
fn symbol_table() {
    let mut t = typist();
    t.type_keys("`").vk(vk::DOWN);
    assert!(t.e.cand_open());
    assert_eq!(t.type_keys("3").out, "、");
    assert!(t.e.is_empty());
    t.type_keys("`").vk(vk::DOWN);
    t.vk(vk::ESC);
    assert!(t.e.is_empty());
    t.type_keys("ji3`").vk(vk::DOWN);
    assert!(t.pick("→"));
    assert_eq!(t.p(), "我→");
}

/// 沒有專用按鍵的中文標點，按 ↓ 從同類符號選
#[test]
fn chinese_punctuation_in_candidates() {
    let pick = |keys: &dyn Fn(&mut Typist), want: &str| {
        let mut t = typist();
        t.type_keys("ji3");
        keys(&mut t);
        t.vk(vk::DOWN);
        assert!(t.pick(want), "選不到 {want}");
        assert_eq!(t.p(), format!("我{want}"));
        assert_eq!(t.type_keys("ji3").p(), format!("我{want}我"));
    };
    for (key, wants) in [('[', ["「", "『", "《"]), (']', ["」", "』", "》"])] {
        for want in wants {
            pick(&|t| _ = t.key(ctrl(key, false)), want);
        }
    }
    pick(&|t| _ = t.key(ctrl('.', false)), "……");
    pick(&|t| _ = t.type_keys("`^"), "……");
    pick(&|t| _ = t.type_keys("`-"), "——");
    // 游標在符號前面，後面還有字；緩衝區滿了會先送出前面的字
    for (max_len, want) in [(40, ("", "我——你", 1)), (3, ("我", "——你", 0))] {
        let mut t = typist();
        t.e.cfg.max_len = max_len;
        t.type_keys("ji3`-su3");
        t.vk(vk::LEFT);
        t.vk(vk::LEFT);
        t.vk(vk::DOWN);
        assert!(t.pick("——"));
        assert_eq!((t.out.as_str(), t.p().as_str(), t.e.cursor()), want);
    }
}

/// 按鍵打得出來的每個全形符號都有同類符號可以換；每個 ASCII 符號的全形與半形都打得出來
#[test]
fn all_symbols() {
    let mut reachable = SHIFTED.to_string() + "=[]\\'`";
    let ctrl_keys = [(",.;'[]", false), ("1;/90[]", true)];
    let mut keys: Vec<Vec<Key>> = ctrl_keys.iter().flat_map(|(keys, shift)| keys.chars().map(|c| vec![ctrl(c, *shift)])).collect();
    for (chars, shift) in [(UNSHIFTED, false), (UNSHIFTED, true)] {
        let key = |c, shift| Key { ch: Some(c), shift, ..Key::default() };
        keys.extend(chars.chars().filter(|c| shift || !c.is_ascii_digit()).map(|c| vec![key('`', false), key(c, shift)]));
    }
    for ks in keys {
        let mut t = typist();
        for k in ks {
            t.key(k);
        }
        reachable += &t.p();
        t.vk(vk::DOWN);
        assert!(t.e.cands().len() > 1, "{} 沒有同類符號", t.p());
        assert_eq!(string(&t.e.cands()[0].text), t.p());
        reachable.extend(t.e.cands().iter().flat_map(|c| &c.text));
    }
    for c in ('!'..='~').filter(char::is_ascii_punctuation) {
        let full = char::from_u32(c as u32 + 0xFEE0).unwrap();
        assert!(reachable.contains(c), "打不出 {c}");
        assert!(reachable.contains(full), "打不出 {full}");
    }
}

#[test]
fn commit_on_punctuation() {
    let mut t = typist();
    t.e.cfg.commit_on_punct = true;
    t.type_keys("ji3").key(ctrl(',', false));
    assert_eq!((t.p(), t.out.as_str()), (String::new(), "我，"));
    t.key(ctrl('.', false));
    assert_eq!(t.out, "我，。");
}

#[test]
fn caps_lock_keeps_zhuyin_input() {
    let mut t = typist();
    for c in "su3".chars() {
        assert!(t.key(Key { vk: c.to_ascii_uppercase() as u32, ch: Some(c), caps: true, ..Key::default() }));
    }
    assert_eq!(t.p(), "你");
}

#[test]
fn letters_and_digits() {
    let mut e = typist();
    assert!(!e.ch('A'));
    assert_eq!(e.type_keys("su3A").p(), "你A");
    let numpad = Key { vk: 0x61, ch: Some('1'), numpad: true, ..Key::default() };
    e.key(numpad);
    assert_eq!(e.p(), "你A1");
    e.vk(vk::LEFT);
    e.vk(vk::DOWN);
    assert!(!e.e.cand_open());
    assert!(!typist().key(numpad));
}

#[test]
fn overflow() {
    let mut t = typist();
    t.e.cfg.max_len = 10;
    for _ in 0..30 {
        t.type_keys("su3cl3");
        assert!(t.p().encode_utf16().count() <= 10);
    }
    t.vk(vk::ENTER);
    assert_eq!(t.out.encode_utf16().count(), 60);
}

/// 隨機按鍵不得當機，且內部狀態一致
#[test]
fn fuzz() {
    const KEYS: &[u8] = b"1qaz2wsxedcrfv5tgbyhnujm8ik,9ol.0p;/-3467 []'\\=`";
    const EDIT: [u32; 14] = [
        vk::BACK, vk::TAB, vk::ENTER, vk::ESC, vk::SPACE, vk::PG_UP, vk::PG_DN, vk::END, vk::HOME, vk::LEFT, vk::UP,
        vk::RIGHT, vk::DOWN, vk::DEL,
    ];
    let mut rng = Rng(99);
    {
        let mut t = typist();
        t.e.cfg.max_len = 15;
        for i in 0..40000 {
            let k = if rng.below(5) != 0 {
                let ch = KEYS[rng.below(KEYS.len())];
                Key {
                    vk: ch as u32,
                    ch: Some(ch as char),
                    shift: rng.below(12) == 0,
                    numpad: rng.below(40) == 0,
                    caps: rng.below(60) == 0,
                    ctrl: rng.below(80) == 0,
                    alt: false,
                }
            } else {
                Key { vk: EDIT[rng.below(14)], ..Key::default() }
            };
            t.key(k);
            t.out.clear();
            let (text, mut n) = (t.e.text(), 0);
            for s in t.e.segs() {
                assert!(s.start == n && s.text.len() == s.len, "第 {i} 鍵：切分 {:?}", t.e.segs());
                n += s.len;
            }
            assert!(n == text.len() && t.e.cursor() <= n && !text.contains(&'\0'), "第 {i} 鍵");
            assert!(!t.e.cand_open() || t.e.cand_index() < t.e.cands().len());
            let parts: usize = t.e.parts().iter().map(|p| p.len).sum();
            assert_eq!(parts, t.p().encode_utf16().count());
        }
    }
}

/// 損壞或被截斷的模型檔要拒絕載入，不能當機
#[test]
fn damaged_model() {
    let dir = TempDir::new("model");
    let load = |name: &str, data: &[u8]| {
        let path = dir.0.join(name);
        fs::write(&path, data).unwrap();
        Model::load(&path).is_none()
    };
    assert!(Model::load(Path::new("沒有這個檔案")).is_none());
    assert!(load("empty", b""));
    let mut small = vec![0_u8; 4096];
    assert!(load("zero", &small));
    small[..4].copy_from_slice(&0x315A_4431_u32.to_le_bytes());
    small[4] = 2;
    assert!(load("no-table", &small));
    small[8..32].fill(0xFF);
    small[32 + 14 * 8..][..8].copy_from_slice(&4096_u64.to_le_bytes());
    assert!(load("huge-counts", &small));
    small[32..32 + 14 * 8].fill(0xFF);
    assert!(load("huge-offsets", &small));
}

/// 使用者可以自己編輯文字檔；格式錯誤的行略過，檔案變短則全部重讀
#[test]
fn malformed_user_files() {
    let dir = TempDir::new("malformed");
    let path = dir.0.join("learned.txt");
    let bad: &[u8] = b"\xFF\xFE\x00\x01\n\n\t\t\n+\n-\n+ \n#\n+\tab\t-\t\n\xE4\n+\t\xE4\xBD\xA0\t--\n";
    let good = "+\t你\tㄋㄧˇ\t^\n+\t好\tㄏㄠˇ\t你\n+\t尾行沒有換行\tㄨㄟˇ";
    fs::write(&path, [bad, good.as_bytes()].concat()).unwrap();
    let ni = [Composer::parse("ㄋㄧˇ").unwrap()];
    let hao = [Composer::parse("ㄏㄠˇ").unwrap()];
    let d = dir.dict();
    d.refresh();
    assert_eq!(d.lookup(&ni)[0].text, ['你']);
    assert_eq!(d.lookup(&hao)[0].ctx.get(&Some('你')), Some(&2));
    fs::write(&path, "+\t妳\tㄋㄧˇ\n").unwrap();
    d.refresh();
    assert_eq!(d.lookup(&ni)[0].text, ['妳']);
    assert!(d.lookup(&hao).is_empty());
    d.forget(&ni, &['妳']);
    assert!(d.lookup(&ni).is_empty());
    assert!(fs::read_to_string(&path).unwrap().ends_with("-\t妳\tㄋㄧˇ\n"));
}
