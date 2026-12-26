//! 只用中文模型為訓練語料找同音競爭句，不讀重排模型。
use engine::{Cell, Composer, Decoder, Model};
use std::{
    env,
    io::{self, BufRead, Write},
    path::Path,
};
use tools::string;

fn main() {
    let model = Model::load(Path::new(&env::args().nth(1).unwrap())).unwrap();
    let dec = Decoder { model: &model, user: None };
    let mut output = io::BufWriter::new(io::stdout().lock());
    for row in io::stdin().lock().lines().map(Result::unwrap) {
        let cells: Vec<Cell> = row.split('-').map(|s| Cell { syl: Composer::parse(s).unwrap(), ..Default::default() }).collect();
        let paths = dec.decode_n(&cells, &[], 0, 6);
        let texts = paths
            .iter()
            .map(|p| {
                let chars: Vec<_> = p.segs.iter().flat_map(|s| s.text.iter().copied()).collect();
                string(&chars)
            })
            .collect::<Vec<_>>();
        writeln!(output, "{}", texts.join("\t")).unwrap();
    }
}
