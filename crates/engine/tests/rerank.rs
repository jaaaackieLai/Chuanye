//! 重排測試。需要 build/model.bin 與 build/rerank.bin，而且 CPU 支援 AVX2。
use engine::{Cache, Cell, Composer, Context, Decoder, Editor, Key, Model, RerankModel, Syl, UserDict, vk};
use std::{fs, path::Path, sync::LazyLock};

fn path(name: &str) -> String {
    format!("{}/../../build/{name}", env!("CARGO_MANIFEST_DIR"))
}
static MODEL: LazyLock<Model> = LazyLock::new(|| Model::load(Path::new(&path("model.bin"))).expect("缺少 build/model.bin"));
static RERANK: LazyLock<RerankModel> =
    LazyLock::new(|| RerankModel::load(Path::new(&path("rerank.bin"))).expect("缺少 build/rerank.bin，或 CPU 不支援 AVX2"));

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}
fn syls(s: &str) -> Vec<Syl> {
    s.split(' ').map(|x| Composer::parse(x).unwrap()).collect()
}

/// 逐音節打字，每個音節都重排
fn convert(user: Option<&UserDict>, before: &str, reading: &str) -> String {
    let mut e = Editor::new(&MODEL, user);
    let mut cache = Cache::default();
    e.set_before(before);
    for s in syls(reading) {
        type_one(&mut e, user, &mut cache, s);
    }
    e.preedit()
}
fn type_one(e: &mut Editor, user: Option<&UserDict>, cache: &mut Cache, s: Syl) {
    assert!(e.type_syllable(s));
    let job = e.rerank_job().expect("打完音節要重排");
    assert!(e.rerank_job().is_none(), "同一個音節只重排一次");
    if let Some(r) = job.run(&Decoder { model: &MODEL, user }, &RERANK, cache) {
        e.reranked(r);
    }
}

/// 標準答案由 PyTorch 讀取同一個 4 位元模型算出
#[test]
fn agrees_with_the_python_implementation() {
    for (before, a, b, want) in GOLDEN {
        let (a, b) = (chars(a), chars(b));
        let s = RERANK.score(&mut Cache::default(), &chars(before), &[&a, &b]).unwrap();
        assert!((s[0] - s[1] - want).abs() < 0.25, "{before}|{a:?}：{} ≠ {want}", s[0] - s[1]);
    }
}
const GOLDEN: [(&str, &str, &str, f32); 6] = [
    ("", "今天天氣很好", "今天天器很好", 16.359),
    ("他說明天要去", "台北開會", "台北開回", 3.104),
    ("我昨天買了一台相機，", "拍照很清楚", "拍照很輕楚", 7.359),
    ("她把信放在", "桌上", "捉上", 16.678),
    ("", "他的報告寫的很好", "他的報告寫得很好", -4.028),
    ("早安", "你吃飽了嗎", "你吃飽了媽", 8.426),
];

/// 保留的計算結果不能影響答案
#[test]
fn the_cache_does_not_change_scores() {
    let before = chars("他說明天要去");
    let mut cache = Cache::default();
    RERANK.warm(&mut cache, &before);
    for sentences in [["台北", "臺北"], ["台北開", "台北該"], ["台北開會", "台北開回"], ["高雄開會", "高雄開回"]] {
        let s = sentences.map(chars);
        let s: Vec<&[char]> = s.iter().map(|x| &x[..]).collect();
        let kept = RERANK.score(&mut cache, &before, &s).unwrap();
        let fresh = RERANK.score(&mut Cache::default(), &before, &s).unwrap();
        assert!(kept.iter().zip(&fresh).all(|(a, b)| (a - b).abs() < 1e-3), "{kept:?} {fresh:?}");
    }
}

#[test]
fn unusual_sentences_are_scored_or_refused() {
    let score = |before: &str, s: &[&str]| {
        let s: Vec<_> = s.iter().map(|x| chars(x)).collect();
        RERANK.score(&mut Cache::default(), &chars(before), &s.iter().map(|x| &x[..]).collect::<Vec<_>>())
    };
    assert!(score("", &[]).is_none());
    assert!(score("", &[""]).is_none());
    assert!(score("", &["好", "你好"]).is_none());
    let long = "好".repeat(63);
    assert!(score(&long, &[&long, &format!("{}號", "好".repeat(62))]).unwrap().iter().all(|x| x.is_finite()));
    let suffix = "好".repeat(31);
    let changed = format!("{}號", "好".repeat(30));
    assert_eq!(score("", &[&long, &format!("{}號", "好".repeat(62))]), score("", &[&suffix, &changed]));
    assert!(score("", &[&"好".repeat(64)]).is_none());
    // 詞表沒有的字，和不含漢字的前文
    assert!(score("hello, 123 😀", &["𪚥", "好"]).unwrap().iter().all(|x| x.is_finite()));
}

/// 前幾名：第一名和 decode 相同、由高到低、文字不重複
#[test]
fn best_sentences_are_ordered_and_distinct() {
    let user = UserDict::new(None);
    user.learn(&syls("ㄎㄞ ㄏㄨㄟˋ"), &chars("開惠"), Context { prev: None, next: None, wrong: None });
    let dec = Decoder { model: &MODEL, user: Some(&user) };
    for reading in ["ㄉㄜ˙", "ㄨㄛˇ ㄇㄣ˙ ㄇㄧㄥˊ ㄊㄧㄢ ㄗㄞˋ ㄎㄞ ㄏㄨㄟˋ", "ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ ㄕˋ"] {
        let cells: Vec<Cell> = syls(reading).into_iter().map(|syl| Cell { syl, ..Cell::default() }).collect();
        let paths = dec.decode_n(&cells, &[], 0, 16);
        let text = |p: &engine::Path| p.segs.iter().flat_map(|s| s.text.clone()).collect::<String>();
        assert_eq!(paths[0].segs, dec.decode(&cells, &[], 0), "{reading}");
        assert!(paths.len() > 3 && paths.windows(2).all(|p| p[0].score >= p[1].score));
        let distinct: std::collections::HashSet<_> = paths.iter().map(text).collect();
        assert_eq!(distinct.len(), paths.len());
        assert!(paths.iter().all(|p| text(p).chars().count() == cells.len()));
    }
}

/// 1 MB 按十進位計算。
#[test]
fn chinese_selection_fits_in_thirty_megabytes() {
    let total: u64 = ["model.bin", "rerank.bin"].iter().map(|name| fs::metadata(path(name)).unwrap().len()).sum();
    assert!(total < 30_000_000, "中文模型與重排模型合計 {total} bytes");
}

#[test]
fn taiwan_terms_have_readings_and_survive_typing() {
    for line in include_str!("../../../tests/phonetic-terms.tsv").lines() {
        let (word, reading) = line.split_once('\t').unwrap();
        assert!(MODEL.find(&syls(reading), &chars(word)).is_some(), "{word}");
        assert_eq!(convert(None, "", reading), word);
    }
}

#[test]
fn taiwan_terms_are_ready_before_the_following_syllable() {
    let terms = include_str!("../../../tests/phonetic-terms.tsv");
    let sentences = include_str!("../../../tests/phonetic-terms-context.tsv");
    assert_eq!(terms.lines().count(), sentences.lines().count());
    let mut late = vec![];
    for (term, sentence) in terms.lines().zip(sentences.lines()) {
        let (word, sound) = term.split_once('\t').unwrap();
        let (text, reading) = sentence.split_once('\t').unwrap();
        let start = text.split_once(word).unwrap().0.chars().count();
        let end = start + word.chars().count();
        let syllables = syls(reading);
        assert_eq!(syllables[start..end], syls(sound), "{text}");
        let mut editor = Editor::new(&MODEL, None);
        let mut cache = Cache::default();
        for (i, syllable) in syllables.into_iter().enumerate() {
            type_one(&mut editor, None, &mut cache, syllable);
            if i + 1 == end && !editor.preedit().ends_with(word) {
                late.push(word);
            }
        }
        assert_eq!(editor.preedit(), text);
    }
    assert!(late.is_empty(), "{late:?}");
}

#[test]
fn later_syllables_can_repair_a_pair_that_was_initially_ambiguous() {
    assert_eq!(
        convert(None, "公共債務之控制", "ㄐㄧˊ ㄒㄧㄤ ㄍㄨㄢ ㄘㄞˊ ㄩㄢˊ ㄔㄡˊ ㄘㄨㄛˋ"),
        "及相關財源籌措"
    );
}

#[test]
fn a_small_score_adjustment_keeps_a_word_over_two_unrelated_characters() {
    let text = convert(None, "", "ㄒㄧㄤˋ ㄋㄢˊ ㄉㄜ˙ ㄗㄞˋ");
    assert!(text.starts_with("向南"), "{text}");
}

#[test]
fn the_next_syllable_does_not_undo_a_correct_repeated_character() {
    let mut editor = Editor::new(&MODEL, None);
    let mut cache = Cache::default();
    type_one(&mut editor, None, &mut cache, Composer::parse("ㄅㄛ").unwrap());
    for (s, expected) in syls("ㄅㄛ ㄖㄨˋ ㄑㄧㄣ").into_iter().zip(["波波", "波波入", "波波入侵"]) {
        type_one(&mut editor, None, &mut cache, s);
        assert_eq!(editor.preedit(), expected);
    }
}

#[test]
fn dai_is_selected_before_the_next_syllable() {
    let mut ready = 0;
    let mut total = 0;
    for line in include_str!("../../../tests/phonetic-dai.tsv").lines().filter(|s| !s.starts_with('#')) {
        let (text, reading) = line.split_once('\t').unwrap();
        let index = reading.split(' ').position(|s| s == "ㄉㄞˋ").unwrap();
        let mut editor = Editor::new(&MODEL, None);
        let mut cache = Cache::default();
        for syllable in syls(reading).into_iter().take(index + 1) {
            type_one(&mut editor, None, &mut cache, syllable);
        }
        ready += usize::from(editor.preedit().chars().last().unwrap() == text.chars().nth(index).unwrap());
        total += 1;
    }
    assert_eq!(total, 36);
    assert!(ready >= 24, "輸入 ㄉㄞˋ 時只選對 {ready} 句");
}

#[test]
fn the_loan_pun_does_not_replace_family_generations() {
    for (reading, text) in [
        ("ㄊㄚ ㄇㄣ˙ ㄐㄧㄚ ㄌㄧㄡˋ ㄉㄞˋ ㄊㄨㄥˊ ㄊㄤˊ", "他們家六代同堂"),
        ("ㄓㄜˋ ㄨㄟˋ ㄌㄠˇ ㄋㄞˇ ㄋㄞ˙ ㄌㄧㄡˋ ㄉㄞˋ ㄊㄨㄥˊ ㄊㄤˊ", "這位老奶奶六代同堂"),
        ("ㄑㄧㄣ ㄑㄧ ㄋㄢˊ ㄉㄜˊ ㄌㄧㄡˋ ㄉㄞˋ ㄊㄨㄥˊ ㄊㄤˊ", "親戚難得六代同堂"),
        ("ㄍㄨㄛˋ ㄋㄧㄢˊ ㄆㄞ ㄌㄜ˙ ㄌㄧㄡˋ ㄉㄞˋ ㄊㄨㄥˊ ㄊㄤˊ ㄉㄜ˙ ㄏㄜˊ ㄓㄠˋ", "過年拍了六代同堂的合照"),
    ] {
        assert_eq!(convert(None, "", reading), text);
    }
}

#[test]
fn homophone_errors_and_changes_stay_within_budget() {
    for (name, data, max_errors, max_bad) in [
        ("開發", include_str!("../../../tests/phonetic-homophones.tsv"), 0, 0),
        ("新語境", include_str!("../../../tests/phonetic-transfer.tsv"), 9, 2),
        ("新增詞對照", include_str!("../../../tests/phonetic-term-transfer.tsv"), 5, 4),
        ("同音語境", include_str!("../../../tests/phonetic-contrast.tsv"), 6, 4),
        ("ㄉㄞˋ", include_str!("../../../tests/phonetic-dai.tsv"), 3, 1),
        ("日常", include_str!("../../../tests/phonetic-everyday.tsv"), 1, 0),
    ] {
        let (mut errors, mut bad) = (0, 0);
        for line in data.lines().filter(|line| !line.starts_with('#')) {
            let (text, reading) = line.split_once('\t').unwrap();
            let (reading, before) = reading.split_once('\t').unwrap_or((reading, ""));
            let mut editor = Editor::new(&MODEL, None);
            editor.set_before(before);
            let mut cache = Cache::default();
            let mut previous = String::new();
            for syllable in syls(reading) {
                type_one(&mut editor, None, &mut cache, syllable);
                let current = editor.preedit();
                for ((old, new), gold) in previous.chars().zip(current.chars()).zip(text.chars()) {
                    bad += usize::from(old == gold && new != gold);
                }
                previous = current;
            }
            assert_eq!(previous.chars().count(), text.chars().count(), "{text}");
            errors += previous.chars().zip(text.chars()).filter(|(a, b)| a != b).count();
        }
        assert!(errors <= max_errors && bad <= max_bad, "{name}錯 {errors} 字，改壞 {bad} 次");
    }
}

#[test]
fn registered_terms_survive_reranking() {
    assert_eq!(convert(None, "", "ㄧㄢˋ ㄓㄥˋ ㄐㄧˊ"), "驗證集");
}

#[test]
fn particle_accuracy_is_checked_per_character() {
    let labels = ['的', '得', '地'];
    let mut totals = [0; 3];
    let mut correct = [0; 3];
    for line in include_str!("../../../tests/phonetic-particles.tsv").lines().filter(|line| !line.starts_with('#')) {
        let (text, reading) = line.split_once('\t').unwrap();
        let mut positions = reading.split_whitespace().enumerate().filter(|(_, s)| *s == "ㄉㄜ˙");
        let (at, _) = positions.next().unwrap();
        assert!(positions.next().is_none(), "{text}");
        let want = text.chars().nth(at).unwrap();
        let index = labels.iter().position(|&c| c == want).unwrap();
        let typed = convert(None, "", reading);
        totals[index] += 1;
        correct[index] += usize::from(typed.chars().nth(at) == Some(want));
    }
    assert_eq!(totals, [10, 10, 10]);
    for (i, min) in [10, 8, 8].into_iter().enumerate() {
        assert!(correct[i] >= min, "{}只選對 {} 句", labels[i], correct[i]);
    }
}

#[test]
fn particle_after_xiang_depends_on_the_following_words() {
    assert_eq!(convert(None, "", "ㄋㄧˇ ㄒㄧㄤˇ ㄉㄜ˙ ㄊㄞˋ ㄉㄨㄛ ㄌㄜ˙"), "你想得太多了");
    assert_eq!(
        convert(None, "", "ㄕˋ ㄑㄧㄥˊ ㄇㄟˊ ㄧㄡˇ ㄋㄧˇ ㄒㄧㄤˇ ㄉㄜ˙ ㄋㄚˋ ㄇㄜ˙ ㄐㄧㄢˇ ㄉㄢ"),
        "事情沒有你想的那麼簡單"
    );
}

#[test]
fn keep_zhang_as_a_classifier_and_recognize_chapters() {
    let mut editor = Editor::new(&MODEL, None);
    let mut cache = Cache::default();
    for s in syls("ㄓㄤ ㄨㄟˊ ㄊㄧㄥˊ ㄈㄚˊ ㄉㄢ") {
        type_one(&mut editor, None, &mut cache, s);
        assert!(editor.preedit().starts_with('張'), "{}", editor.preedit());
    }
    assert_eq!(editor.preedit(), "張違停罰單");
    assert_eq!(convert(None, "", "ㄉㄧˋ ㄧ ㄓㄤ"), "第一章");
    assert_eq!(convert(None, "", "ㄓㄤ ㄐㄧㄝˊ"), "章節");
    assert_eq!(convert(None, "", "ㄓㄤ ㄏㄨㄚˋ"), "彰化");
}

#[test]
fn keep_correct_characters_when_typing_without_prior_text() {
    for (reading, text) in [
        ("ㄋㄧˇ ㄎㄜˇ ㄧˇ ㄗㄞˋ", "你可以再"),
        ("ㄓˇ ㄧㄡˇ ㄗㄞˋ", "只有在"),
        ("ㄓˇ ㄧㄡˇ ㄗㄞˋ ㄧㄝˇ", "只有在野"),
        ("ㄊㄚ ㄒㄧㄤˋ ㄊㄚ", "他像他"),
        ("ㄚ ㄍㄨㄥ ㄅㄚˇ ㄇㄧㄢˋ ㄓㄨˇ ㄧ ㄓㄨˇ", "阿公把麵煮一煮"),
        ("ㄒㄧㄣ ㄊㄨㄥˊ ㄕˋ ㄏㄣˇ ㄎㄨㄞˋ ㄐㄧㄡˋ ㄕㄨˊ ㄒㄧ ㄏㄨㄢˊ ㄐㄧㄥˋ", "新同事很快就熟悉環境"),
    ] {
        assert_eq!(convert(None, "", reading), text);
    }
}

#[test]
fn homophones_follow_the_sentence() {
    for (reading, text) in [
        ("ㄗㄠˋ ㄧㄠˊ ㄉㄜ˙ ㄏㄨㄚˋ", "造謠的話"),
        ("ㄐㄧㄣ ㄖˋ ㄅㄨˋ ㄎㄜˋ ㄔㄨ", "今日不克出"),
        ("ㄋㄧˇ ㄇㄣ˙ ㄓㄜˋ ㄗㄨˇ ㄒㄧㄢ ㄅㄠˋ ㄍㄠˋ", "你們這組先報告"),
        ("ㄨㄛˇ ㄧㄝˇ ㄌㄞˊ ㄌㄧㄡˊ ㄧㄡˇ ㄎㄢˋ", "我也來留友看"),
        ("ㄕㄢ ㄔㄥˊ ㄧˇ ㄇㄟˇ ㄕˊ ㄨㄣˊ ㄇㄧㄥˊ", "山城以美食聞名"),
        ("ㄏㄜˊ ㄌㄧㄡˊ ㄩㄣˋ ㄩˋ ㄌㄜ˙ ㄨㄣˊ ㄇㄧㄥˊ", "河流孕育了文明"),
        ("ㄑㄧㄥˇ ㄓ ㄔˊ ㄐㄧㄢˇ ㄙㄨˋ", "請支持減塑"),
        ("ㄔㄜ ㄌㄧㄤˋ ㄐㄧㄣˋ ㄓㄢˋ ㄑㄧㄢˊ ㄧㄠˋ ㄐㄧㄢˇ ㄙㄨˋ", "車輛進站前要減速"),
    ] {
        assert_eq!(convert(None, "", reading), text);
    }
}

#[test]
fn trained_phonetic_selection() {
    assert_eq!(convert(None, "這支手機的相機很好，", "ㄆㄞ ㄔㄨ ㄌㄞˊ ㄉㄜ˙ ㄏㄨㄚˋ ㄓˋ ㄏㄣˇ ㄑㄧㄥ ㄔㄨˇ"), "拍出來的畫質很清楚");
    assert_eq!(convert(None, "", "ㄌㄩˇ ㄌㄧˋ ㄐㄧˋ ㄉㄜ˙ ㄈㄨˋ ㄕㄤˋ ㄗㄨㄛˋ ㄆㄧㄣˇ ㄐㄧˊ"), "履歷記得附上作品集");
}

#[test]
fn reads_the_text_before_the_caret() {
    let reading = "ㄍㄨㄥ ㄕˋ";
    assert_eq!(convert(None, "這題數學要先代入", reading), "公式");
    assert_eq!(convert(None, "他從來不在家裡談", reading), "公事");
}

#[test]
fn never_changes_what_the_user_chose() {
    let user = UserDict::new(None);
    // 以前選過的詞：再通順的句子也不能換掉它
    let reading = "ㄨㄛˇ ㄇㄣ˙ ㄇㄧㄥˊ ㄊㄧㄢ ㄧㄠˋ ㄎㄞ ㄏㄨㄟˋ";
    assert_eq!(convert(Some(&user), "", reading), "我們明天要開會");
    user.learn(&syls("ㄎㄞ ㄏㄨㄟˋ"), &chars("開惠"), Context { prev: Some('要'), next: Some(0), wrong: None });
    assert_eq!(convert(Some(&user), "", reading), "我們明天要開惠");

    // 這一句裡親手選的字
    let mut e = Editor::new(&MODEL, None);
    let mut cache = Cache::default();
    for s in syls("ㄇㄧㄥˊ ㄊㄧㄢ ㄎㄞ ㄏㄨㄟˋ") {
        type_one(&mut e, None, &mut cache, s);
    }
    e.press(&Key { vk: vk::LEFT, ..Key::default() });
    e.press(&Key { vk: vk::DOWN, ..Key::default() });
    let i = e.cands().iter().position(|c| c.text == ['惠']).unwrap();
    e.pick_cand(i);
    assert!(e.rerank_job().is_none(), "選字之後不重排");
    for s in syls("ㄉㄜ˙ ㄕˊ ㄏㄡˋ") {
        type_one(&mut e, None, &mut cache, s);
    }
    assert_eq!(e.preedit(), "明天開惠的時候");
}

/// 結果回來之前，使用者又打了字、送出、或打開候選窗：不套用
#[test]
fn outdated_results_are_ignored() {
    let start = || {
        let mut e = Editor::new(&MODEL, None);
        for s in syls("ㄨㄛˇ ㄗㄞˋ ㄐㄧㄚ") {
            e.type_syllable(s);
        }
        let r = e.rerank_job().unwrap().run(&Decoder { model: &MODEL, user: None }, &RERANK, &mut Cache::default()).unwrap();
        (e, r)
    };
    let press = |e: &mut Editor, vk| assert!(e.press(&Key { vk, ..Key::default() }));
    let (mut e, r) = start();
    e.type_syllable(syls("ㄌㄧˇ")[0]);
    let shown = e.preedit();
    assert!(!e.reranked(r) && e.preedit() == shown);
    for key in [vk::ENTER, vk::ESC, vk::BACK, vk::DOWN] {
        let (mut e, r) = start();
        press(&mut e, key);
        let shown = e.preedit();
        assert!(!e.reranked(r) && e.preedit() == shown, "{key:#x}");
    }
    // 游標移動不影響
    let (mut e, r) = start();
    press(&mut e, vk::LEFT);
    e.reranked(r);
    assert_eq!((e.preedit().as_str(), e.cursor()), ("我在家", 2));
}

#[test]
fn sending_an_original_file_keeps_the_verb() {
    let before = "我把照片傳給你了，收到沒？有啊，可是放大以後有點糊。";
    let sounds = "ㄋㄧˇ ㄉㄥˇ ㄨㄛˇ ㄏㄨㄟˊ ㄐㄧㄚ ㄗㄞˋ ㄔㄨㄢˊ ㄩㄢˊ ㄉㄤˇ ㄍㄟˇ ㄋㄧˇ";
    assert_eq!(convert(None, before, sounds), "你等我回家再傳原檔給你");
}

#[test]
fn punctuation_keeps_the_reranked_clause() {
    let mut e = Editor::new(&MODEL, None);
    let mut cache = Cache::default();
    for s in syls("ㄨㄛˇ ㄗㄨㄛˊ ㄊㄧㄢ ㄘㄞˊ ㄋㄧㄡˇ ㄉㄠˋ ㄧㄠ") {
        type_one(&mut e, None, &mut cache, s);
    }
    assert_eq!(e.preedit(), "我昨天才扭到腰");
    assert!(e.press(&Key { vk: 0xBC, ch: Some(','), ctrl: true, ..Key::default() }));
    assert_eq!(e.preedit(), "我昨天才扭到腰，");
    type_one(&mut e, None, &mut cache, Composer::parse("ㄐㄧㄣ").unwrap());
    assert!(e.preedit().starts_with("我昨天才扭到腰，"));
}

/// 標點把句子分段：只重排正在打的那一段，前面的字當成前文
#[test]
fn each_clause_is_reranked_separately() {
    let mut e = Editor::new(&MODEL, None);
    let mut cache = Cache::default();
    let mut clause = |e: &mut Editor, reading| {
        for s in syls(reading) {
            type_one(e, None, &mut cache, s);
        }
        e.press(&Key { vk: 0xBC, ch: Some(','), ctrl: true, ..Key::default() });
        assert!(e.rerank_job().is_none(), "標點不用重排");
    };
    clause(&mut e, "ㄐㄧㄣ ㄊㄧㄢ ㄊㄧㄢ ㄑㄧˋ ㄏㄣˇ ㄏㄠˇ");
    clause(&mut e, "ㄨㄛˇ ㄇㄣ˙ ㄔㄨ ㄑㄩˋ ㄨㄢˊ");
    assert_eq!(e.preedit(), "今天天氣很好，我們出去玩，");
    let mut end = 0;
    for s in e.segs() {
        assert_eq!((s.start, s.text.len()), (end, s.len));
        end += s.len;
    }
    assert_eq!(end, e.text().len());
}

/// 太長而自動送出前面的詞時，仍然可以重排
#[test]
fn long_buffers_keep_working() {
    let mut e = Editor::new(&MODEL, None);
    e.cfg.max_len = 6;
    let mut cache = Cache::default();
    let mut out = String::new();
    for _ in 0..4 {
        for s in syls("ㄐㄧㄣ ㄊㄧㄢ ㄊㄧㄢ ㄑㄧˋ ㄏㄣˇ ㄏㄠˇ") {
            type_one(&mut e, None, &mut cache, s);
            out += &e.take_commit();
        }
    }
    e.commit_all();
    assert_eq!(out + &e.take_commit(), "今天天氣很好".repeat(4));
}

#[test]
fn can_be_turned_off() {
    let mut e = Editor::new(&MODEL, None);
    for rerank in [false, true] {
        e.reset();
        e.cfg.rerank = rerank;
        e.type_syllable(syls("ㄏㄠˇ")[0]);
        assert_eq!(e.rerank_job().is_some(), rerank);
    }
}

/// 輸入法只讀川頁的第 2 版。第 1 版（舊版會意轉換檔與只有字級模型的檔案）只給評測工具讀
#[test]
fn only_tools_load_version_1() {
    let good = fs::read(path("rerank.bin")).unwrap();
    let u = |i: usize| u32::from_le_bytes(good[4 * i..4 * i + 4].try_into().unwrap()) as usize;
    let (layers, width, context, vocab) = (u(2), u(4), u(5), u(6));
    // 依 scripts/07_rerank_model.py 的格式說明計算第 1 版的長度
    let matrix = |inputs: usize, outputs: usize| outputs.div_ceil(8) * (inputs / 32) * 144;
    let floats = 4 * (context * width + 2 * width + layers * 13 * width);
    let matrices = matrix(width, vocab) + layers * (matrix(width, 3 * width) + matrix(width, width) + matrix(width, 4 * width) + matrix(4 * width, width));
    let mut old = good[..64 + 4 * (vocab - 4) + floats + matrices].to_vec();
    old[4..8].copy_from_slice(&1u32.to_le_bytes());
    let file = std::env::temp_dir().join(format!("chuanye-rerank-v1-{}", std::process::id()));
    fs::write(&file, &old).unwrap();
    assert!(RerankModel::load(&file).is_none(), "輸入法不能讀第 1 版");
    assert!(RerankModel::load_legacy(&file).is_some(), "評測工具要能讀第 1 版");
    assert!(RerankModel::load_legacy(Path::new(&path("rerank.bin"))).is_some());
    fs::remove_file(&file).unwrap();
}

/// 損壞或被截斷的檔案要拒絕載入，不能當機
#[test]
fn rejects_damaged_files() {
    let good = fs::read(path("rerank.bin")).unwrap();
    let file = std::env::temp_dir().join(format!("chuanye-rerank-{}", std::process::id()));
    let load = |data: &[u8]| {
        fs::write(&file, data).unwrap();
        RerankModel::load(&file).is_some()
    };
    assert!(!load(b"") && !load(&[0; 4096]) && !load(&good[..good.len() - 1]) && !load(&good[..100]));
    let header = |i: usize, v: u32| {
        let mut x = good[..200_000].to_vec();
        x[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        x
    };
    for i in 0..7 {
        for v in [0, 1, 7, u32::MAX] {
            assert!(!load(&header(i, v)), "{i} {v}");
        }
    }
    fs::remove_file(&file).unwrap();
    assert!(RerankModel::load(Path::new("沒有這個檔案")).is_none());
}
