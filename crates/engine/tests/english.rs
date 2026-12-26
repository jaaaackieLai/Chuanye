//! 英文補字：從公開介面檢查。預期值來自 tests/english_cases.tsv（由 Python 版本計算）。
use engine::{Completion, EnglishModel, Predictor};
use std::{cell::RefCell, env, fs, path::PathBuf, rc::Rc, sync::OnceLock};

fn root(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "../..", name].iter().collect()
}
fn model() -> &'static EnglishModel {
    static MODEL: OnceLock<EnglishModel> = OnceLock::new();
    MODEL.get_or_init(|| EnglishModel::load(&root("build/english.bin")).expect("缺少 build/english.bin"))
}
/// 不論信心高低的第一名
fn rest(before: &str) -> Option<String> {
    model().best(before).map(|(c, _)| c.rest)
}

/// 實際會顯示的補字
fn ask(before: &str) -> (u64, Option<Completion>) {
    let got: Rc<RefCell<Option<(u64, Option<Completion>)>>> = Rc::default();
    let g = got.clone();
    model().predict(7, before, Box::new(move |seq, c| *g.borrow_mut() = Some((seq, c))));
    got.take().expect("統計式模型要立刻回覆")
}

#[test]
fn agrees_with_the_python_implementation() {
    let cases = fs::read_to_string(root("tests/english_cases.tsv")).unwrap();
    let mut n = 0;
    for l in cases.lines().filter(|l| !l.starts_with('#')) {
        let [before, want, confidence] = l.split('\t').collect::<Vec<_>>()[..] else { panic!("欄位數不對：{l}") };
        let (got, c) = model().best(&before.replace("\\n", "\n")).map_or((String::new(), 0.0), |(c, p)| (c.rest, p));
        assert_eq!(got, want, "{before}");
        assert!((c - confidence.parse::<f32>().unwrap()).abs() < 0.002, "{before}: {c} / {confidence}");
        n += 1;
    }
    assert!(n >= 20);
}

#[test]
fn completes_only_a_word_being_typed() {
    assert_eq!(rest("See you tomor").as_deref(), Some("row"));
    for before in [
        "", "See you ", "See you tomorrow, ", "I have 3", "v2tomor", "我明天", "https://tomor", "www.tomor", "me@tomor", "C:\\tomor", "my_tomor",
        "#tomor", "docs/tomor", "zzzqx",
    ] {
        assert_eq!(rest(before), None, "{before}");
    }
    // 標點、引號、中文後面可以開始一個英文單字
    for before in ["\"tomor", "(tomor", "'tomor", "well-tomor", "明天tomor", "Hi!\ntomor", "Hi!\rtomor"] {
        assert_eq!(rest(before).as_deref(), Some("row"), "{before}");
    }
}

/// 只剩 1 個字母時，按 Tab 不會比較省
#[test]
fn never_offers_a_single_letter() {
    assert_eq!(ask("See you tomorr").1.unwrap().rest, "ow");
    assert_eq!(ask("See you tomorro"), (7, None));
    assert_eq!(ask("See you tomorrow"), (7, None));
}

#[test]
fn follows_the_case_of_the_prefix() {
    assert_eq!(rest("Tomor").as_deref(), Some("row"));
    assert_eq!(rest("SEE YOU TOMOR").as_deref(), Some("ROW"));
    assert_eq!(rest("TOmor").as_deref(), Some("row"));
    assert_eq!(rest("T").as_deref().map(|r| r.to_lowercase()), rest("T")); // 一個大寫字母只代表句首
}

/// 彎引號和直引號相同
#[test]
fn accepts_curly_apostrophes() {
    assert_eq!(rest("I don’t kn"), rest("I don't kn"));
}

#[test]
fn predictor_uses_context_from_the_first_letter() {
    let (seq, answer) = ask("See you to");
    assert_eq!(seq, 7);
    assert_eq!(answer.unwrap().suffixes().collect::<Vec<_>>(), ["morrow", "night", "day"]);
    assert_eq!(ask("t").1.unwrap().rest, "he");
    let answer = ask("See you t").1.unwrap();
    assert_eq!(answer.prefix, "t");
    assert_eq!(answer.suffixes().collect::<Vec<_>>(), ["omorrow", "onight", "here"]);
    assert_eq!(ask("I want to").1, None);
    assert!(ask("I don't k").1.unwrap().alternatives.is_empty());
    assert_eq!(ask(""), (7, None));
}

#[test]
fn recent_words_help_the_alternatives_without_changing_tab() {
    let plain = ask("I like c").1.unwrap();
    let recent = ask("Coffee is ready. I like c").1.unwrap();
    assert_eq!(plain.rest, recent.rest);
    assert!(!plain.suffixes().any(|s| s == "offee"));
    assert!(recent.suffixes().any(|s| s == "offee"));
    assert_eq!(plain, ask("Coffeemakers are ready. I like c").1.unwrap());
}

#[test]
fn short_prefix_top_three_on_english_articles() {
    let articles = fs::read_to_string(root("tests/articles/en.txt")).unwrap();
    let mut hits = [0; 3];
    let mut words = 0;
    for line in articles.lines() {
        let mut start = 0usize;
        for chunk in line.split_inclusive(' ') {
            let word = chunk.trim_end().trim_end_matches(['.', ',', ';', '!', '?']);
            if word.len() >= 5 && word.bytes().all(|b| b.is_ascii_alphabetic()) {
                words += 1;
                for (k, count) in (1..=3).zip(&mut hits) {
                    let end = start + k;
                    let from = line.ceil_char_boundary(end.saturating_sub(engine::CONTEXT));
                    if let Some(c) = model().suggest(&line[from..end]) {
                        *count += c.suffixes().take(3).any(|s| s.eq_ignore_ascii_case(&word[k..])) as usize;
                    }
                }
            }
            start += chunk.len();
        }
    }
    // 1cdfb61 在同一批單字的命中次數。沒顯示也計入分母。
    assert_eq!(words, 1894);
    for (hit, base) in hits.into_iter().zip([546, 987, 1355]) {
        assert!(100 * hit >= 100 * base + 5 * words, "{hits:?} / {words}");
    }
}

#[test]
fn rejects_damaged_files() {
    let good = fs::read(root("build/english.bin")).unwrap();
    let path = env::temp_dir().join(format!("chuanye-english-{}.bin", std::process::id()));
    let load = |b: &[u8]| {
        fs::write(&path, b).unwrap();
        EnglishModel::load(&path).is_some()
    };
    assert!(load(&good));
    assert!(!load(&[]));
    assert!(!load(&good[..100]));
    assert!(!load(&good[..good.len() - 1]));
    for at in [0, 4, 8, 12, 16, 20, 24, 32, 40, 104] {       // 標頭的每種欄位
        let mut b = good.clone();
        b[at + 1] ^= 0xFF;
        assert!(!load(&b), "位移 {at}");
    }
    // 內容損壞時可以猜錯，但不能 panic
    let start = 32 + 16 * 8;
    for step in [997, 4099] {
        let mut b = good.clone();
        (start..b.len()).step_by(step).for_each(|i| b[i] ^= 0x5A);
        fs::write(&path, &b).unwrap();
        if let Some(m) = EnglishModel::load(&path) {
            for before in ["See you tomor", "the ", "I a", "of the s"] {
                m.best(before);
            }
        }
    }
    fs::remove_file(path).unwrap();
}
