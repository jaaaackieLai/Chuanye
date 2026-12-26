//! 評測工具共用的部分。
use engine::{Composer, Syl};
use std::{sync::atomic::AtomicUsize, sync::atomic::Ordering, thread};

pub const THREADS: usize = 8;

/// 「音節-音節」；略過看不懂的音節
pub fn parse_syllables(s: &str) -> Vec<Syl> {
    s.split('-').filter_map(Composer::parse).collect()
}

/// 文字和它的讀音；數目不同時為 None
pub fn aligned(text: &str, reading: &str) -> Option<(Vec<char>, Vec<Syl>)> {
    let (text, syls) = (text.chars().collect::<Vec<_>>(), parse_syllables(reading));
    (text.len() == syls.len()).then_some((text, syls))
}

/// 補字 `rest` 剛好補完游標後面的單字
pub fn completes(rest: &str, after: &str) -> bool {
    after.strip_prefix(rest).is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphabetic()))
}

/// 與 C 的 atoi / atof 相同，看不懂時為 0
pub fn number<T: std::str::FromStr + Default>(s: &str) -> T {
    s.trim().parse().unwrap_or_default()
}

pub fn string(s: &[char]) -> String {
    s.iter().collect()
}

/// 以 THREADS 個執行緒分工處理 items。每個執行緒先用 init 建立自己的狀態，最後回傳各執行緒的狀態
pub fn parallel<T: Sync, S: Send>(items: &[T], init: impl Fn() -> S + Sync, each: impl Fn(&mut S, &T) + Sync) -> Vec<S> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut state = init();
        while let Some(x) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
            each(&mut state, x);
        }
        state
    };
    thread::scope(|s| {
        let handles: Vec<_> = (0..THREADS).map(|_| s.spawn(work)).collect();
        handles.into_iter().map(|h| h.join().expect("工作執行緒當機")).collect()
    })
}

/// 選錯的字的種類
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pronoun = 0,
    Variant = 1,
    Real = 2,
}

const PRONOUNS: &str = "他她它牠祂";
const VARIANTS: [&str; 28] = [
    "臺台", "裏裡", "姊姐", "佔占", "兇凶", "喔哦噢", "囉嘍咯", "妳你祢", "週周", "唸念", "汙污", "蹟跡", "傑杰",
    "昇升陞", "藉借", "菸煙", "僱雇", "艷豔", "游遊", "份分", "嚐嘗", "洩泄", "鐘鍾", "床牀", "啟啓", "慾欲", "祕秘",
    "贊讚",
];

/// 發音相同、只有指涉對象不同，任何只看注音的輸入法都無法確定
pub fn kind(a: char, b: char) -> Kind {
    let both = |s: &str| s.contains(a) && s.contains(b);
    if both(PRONOUNS) {
        Kind::Pronoun
    } else if VARIANTS.iter().any(|v| both(v)) {
        Kind::Variant
    } else {
        Kind::Real
    }
}
