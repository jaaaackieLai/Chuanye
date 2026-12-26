//! 離線連續輸入。每行是一篇以空格分隔的音節和標點，輸出每步的可見文字。
use engine::{Cache, Composer, Decoder, Editor, Key, Model, RerankModel};
use std::{
    io::{self, BufRead},
    path::Path,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let model = Model::load(Path::new(&args.next().expect("中文模型路徑"))).expect("中文模型");
    let rank = RerankModel::load_legacy(Path::new(&args.next().expect("重排模型路徑"))).expect("重排模型");
    let legacy = args.next().as_deref() == Some("--legacy");
    let dec = Decoder { model: &model, user: None };
    for row in io::stdin().lock().lines().map(Result::unwrap) {
        let mut ed = Editor::new(&model, None);
        if legacy {
            ed.cfg.hold = 1.5;
        }
        let mut cache = Cache::default();
        let mut doc = String::new();
        let mut steps = Vec::new();
        for sound in row.split_whitespace() {
            let punctuation = match sound {
                "，" => Some((',', false, false)),
                "。" => Some(('.', false, true)),
                "、" => Some(('\'', false, false)),
                "？" => Some(('/', true, true)),
                "！" => Some(('1', true, true)),
                _ => None,
            };
            if let Some((ch, shift, _)) = punctuation {
                assert!(ed.press(&Key { ch: Some(ch), vk: 0xff, ctrl: true, shift, ..Key::default() }));
            } else {
                assert!(ed.type_syllable(Composer::parse(sound).expect("無效的音節")));
            }
            if let Some(r) = ed.rerank_job().and_then(|job| job.run(&dec, &rank, &mut cache)) {
                ed.reranked(r);
            }
            doc.push_str(&ed.take_commit());
            if let Some((_, _, true)) = punctuation {
                ed.commit_all();
                doc.push_str(&ed.take_commit());
                ed.set_before(&doc);
            }
            steps.push(format!("{doc}{}", ed.preedit()));
        }
        println!("{}", steps.join("\t"));
    }
}
