# 用法：source scripts/rust-env.sh（使用專案內的 Rust 與 llvm-mingw，不更動系統設定）
R="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -W)"
export RUSTUP_HOME="$R/third_party/rust/rustup" CARGO_HOME="$R/third_party/rust/cargo"
export PATH="$(cygpath "$CARGO_HOME")/bin:$(cygpath "$(ls -d "$R"/third_party/toolchain/llvm-mingw-*/bin | tail -1)"):$PATH"
