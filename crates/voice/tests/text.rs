//! 後處理的測試。需要 build/model.bin
use engine::{Composer, Context, Model, Syl, UserDict};
use std::{path::Path, sync::LazyLock};
use voice::text;

static MODEL: LazyLock<Model> = LazyLock::new(|| Model::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/model.bin"))).expect("需要 build/model.bin"));

fn nothing_learned(raw: &str) -> String {
    text::polish(raw, &MODEL, &UserDict::new(None))
}

/// 語音模型對 build/voice-spike/wav 的實際輸出，和說的內容（src/say.txt）比對
#[test]
fn real_transcripts_become_taiwanese_text() {
    for (raw, said) in [
        ("我今天早上去便利商店买咖啡,然后搭捷运去公司开会。", "我今天早上去便利商店買咖啡，然後搭捷運去公司開會。"),
        ("这个 function的 return value 有问题,你帮我 review 一下这个 pull request。", "這個 function 的 return value 有問題，你幫我 review 一下這個 pull request。"),
        ("我们下周一要deploy新的版本,记得先跑unit test,然后更新软体和资料库。", "我們下週一要 deploy 新的版本，記得先跑 unit test，然後更新軟體和資料庫。"),
        ("头发后面有一点乱,等一下干脆去剪一剪。", "頭髮後面有一點亂，等一下乾脆去剪一剪。"),
    ] {
        assert_eq!(nothing_learned(raw), said);
    }
}

#[test]
fn punctuation_follows_the_language_around_it() {
    for (raw, want) in [
        ("Hello, world! How are you? Fine; thanks: bye.", "Hello, world! How are you? Fine; thanks: bye."),
        ("真的吗? 好!那走吧; 等等: 我", "真的嗎？好！那走吧；等等：我"),
        ("现在是3:30, 剩1,000元", "現在是3:30, 剩1,000元"),
        ("OK, let's go,走吧", "OK, let's go，走吧"),
        ("这个函式(function)坏了", "這個函式（function）壞了"),
        ("call foo (bar) and (baz)", "call foo (bar) and (baz)"),
        ("他说 (真的) 没事(", "他說（真的）沒事("),
        ("()", "()"),
        ("", ""),
    ] {
        assert_eq!(nothing_learned(raw), want);
    }
}

#[test]
fn one_space_between_hanzi_and_letters() {
    assert_eq!(nothing_learned("用Python写  API的 bug"), "用 Python 寫 API 的 bug");
    assert_eq!(nothing_learned("第3章共12页"), "第3章共12頁");
    assert_eq!(nothing_learned(" 台湾\r\nTaipei "), "台灣 Taipei");         // 換行會讓聊天程式送出訊息
    assert_eq!(nothing_learned("臺灣的里程碑,皇后在后面"), "台灣的里程碑，皇后在後面");
}

fn syls(reading: &str) -> Vec<Syl> {
    reading.split(' ').map(|s| Composer::parse(s).unwrap()).collect()
}

/// 學過的詞：(詞, 注音, 前一個字, 後一個音節)。後一個音節 "" 表示不知道，"$" 表示句尾或標點
fn learned(words: &[(&str, &str, Option<char>, &str)]) -> UserDict {
    let user = UserDict::new(None);
    for &(word, reading, prev, next) in words {
        let next = match next {
            "" => None,
            "$" => Some(0),
            s => Composer::parse(s),
        };
        user.learn(&syls(reading), &word.chars().collect::<Vec<_>>(), Context { prev, next, wrong: None });
    }
    user
}

fn after_learning(words: &[(&str, &str, Option<char>, &str)], raw: &str) -> String {
    text::polish(raw, &MODEL, &learned(words))
}

const NAME: (&str, &str, Option<char>, &str) = ("筱雯", "ㄒㄧㄠˇ ㄨㄣˊ", None, "");

#[test]
fn learned_names_replace_homophones_that_are_not_words() {
    assert_eq!(after_learning(&[NAME], "我跟小文说好了"), "我跟筱雯說好了");
    assert_eq!(after_learning(&[NAME], "小文,晓雯,筱雯"), "筱雯，筱雯，筱雯");
    assert_eq!(after_learning(&[("川頁", "ㄔㄨㄢ ㄧㄝˋ", None, "")], "我用穿叶打字"), "我用川頁打字");
    assert_eq!(nothing_learned("我跟小文说好了"), "我跟小文說好了");
}

/// 「大小」「文件」都是詞，中間的「小文」不是人名
#[test]
fn neighbours_that_form_words_are_left_alone() {
    assert_eq!(after_learning(&[NAME], "大小文件都在这里"), "大小文件都在這裡");
}

/// 兩個寫法都是詞時，要前一個字和後一個音節都和改正時相同
#[test]
fn dictionary_words_change_only_in_the_same_context() {
    let word = [("視界", "ㄕˋ ㄐㄧㄝˋ", Some('的'), "ㄏㄣˇ")];
    assert_eq!(after_learning(&word, "你的世界很大"), "你的視界很大");
    assert_eq!(after_learning(&word, "你的世界真大"), "你的世界真大");
    assert_eq!(after_learning(&word, "这世界很大"), "這世界很大");
    let ends = [("視界", "ㄕˋ ㄐㄧㄝˋ", None, "$")];
    assert_eq!(after_learning(&ends, "世界。"), "視界。");
    assert_eq!(after_learning(&ends, "世界"), "視界");
    assert_eq!(after_learning(&ends, "你好,世界,"), "你好，視界，");
    assert_eq!(after_learning(&ends, "新世界"), "新世界");
}

/// 同一個位置改過兩次時，以最後一次為準
#[test]
fn latest_correction_wins() {
    let back = [("視界", "ㄕˋ ㄐㄧㄝˋ", Some('的'), "ㄏㄣˇ"), ("世界", "ㄕˋ ㄐㄧㄝˋ", Some('的'), "ㄏㄣˇ")];
    assert_eq!(after_learning(&back, "你的世界很大"), "你的世界很大");
    let names = [NAME, ("曉雯", "ㄒㄧㄠˇ ㄨㄣˊ", None, "")];
    assert_eq!(after_learning(&names, "我跟小文说好了"), "我跟曉雯說好了");
    assert_eq!(after_learning(&names, "我跟筱雯说好了"), "我跟筱雯說好了");       // 兩個都學過，保留聽到的
}

#[test]
fn single_characters_are_not_changed() {
    assert_eq!(after_learning(&[("她", "ㄊㄚ", Some('是'), "ㄉㄜ˙")], "是他的"), "是他的");
}

/// 「長」有兩個讀音，任何一個讀音符合都算
#[test]
fn every_reading_of_a_character_is_tried_and_longer_words_go_first() {
    assert_eq!(after_learning(&[("承掌", "ㄔㄥˊ ㄓㄤˇ", None, "")], "他会成长吗"), "他會成長嗎");       // 「成長」是詞
    assert_eq!(after_learning(&[("仉恭", "ㄓㄤˇ ㄍㄨㄥ", None, "")], "找长恭聊"), "找仉恭聊");
    let words = [("曉文", "ㄒㄧㄠˇ ㄨㄣˊ", None, ""), ("林筱雯", "ㄌㄧㄣˊ ㄒㄧㄠˇ ㄨㄣˊ", None, "")];
    assert_eq!(after_learning(&words, "找林小文和小文"), "找林筱雯和曉文");
}
