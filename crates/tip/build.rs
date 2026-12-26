include!("../common/res/embed.rs");

fn main() {
    embed_resources(false);
    pass_model_names(&["model", "english", "rerank"]);
}
