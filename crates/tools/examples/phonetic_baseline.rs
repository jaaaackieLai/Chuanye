//! 僅作比較。整句一次解碼，另用產品的 Editor 按序輸入，每列輸出整句、逐音節組字區與耗時。
use engine::{Cache, Composer, Decoder, Editor, Model, RerankModel};
use std::{
    io::{self, BufRead},
    path::Path,
    time::Instant,
};
use tools::string;

fn main() {
    let mut args = std::env::args().skip(1);
    let model_path = args.next().unwrap_or_else(|| "build/model.bin".to_string());
    let rank_path = args.next().unwrap_or_else(|| "build/rerank.bin".to_string());
    let model = Model::load(Path::new(&model_path)).expect("中文模型");
    let rank = RerankModel::load_legacy(Path::new(&rank_path)).expect("重排模型");
    let dec = Decoder { model: &model, user: None };
    let mut ed = Editor::new(&model, None);
    if args.next().as_deref() == Some("--legacy") {
        ed.cfg.hold = 1.5;
    }
    for row in io::stdin().lock().lines().map(Result::unwrap) {
        let (before, sounds) = row.split_once('\t').unwrap();
        let cells: Vec<_> = sounds.split('-').map(|s| Composer::parse(s).unwrap()).collect();
        // 整句一次解碼：所有字都可以依後文修改
        let stable = ed.cfg.clone();
        ed.reset();
        (ed.cfg.freeze, ed.cfg.hold) = (usize::MAX, 0.0);
        ed.set_before(before);
        for &s in &cells {
            assert!(ed.type_syllable(s));
        }
        if let Some(r) = ed.rerank_job().unwrap().run(&dec, &rank, &mut Cache::default()) {
            ed.reranked(r);
        }
        let mut values = vec![string(&ed.text())];
        ed.reset();
        ed.cfg = stable;
        ed.set_before(before);
        let mut cache = Cache::default();
        let mut elapsed = vec![];
        for cell in cells {
            let start = Instant::now();
            assert!(ed.type_syllable(cell));
            if let Some(r) = ed.rerank_job().unwrap().run(&dec, &rank, &mut cache) {
                ed.reranked(r);
            }
            elapsed.push(start.elapsed().as_micros().to_string());
            values.push(string(&ed.text()));
        }
        println!("{}\t{}", values.join("\t"), elapsed.join(","));
    }
}
