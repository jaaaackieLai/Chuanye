// 由 tip、settings 與 voice 的 build.rs 以 include! 引入：把圖示、版本資訊（執行檔另加 manifest）編進成品。
// 版本號只寫在 VERSION，程式中以 env!("CY_VERSION") 取得。
fn embed_resources(exe: bool) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
    let res = root.join("crates/common/res");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let version = std::fs::read_to_string(root.join("VERSION")).unwrap().trim().to_owned();
    std::fs::write(out.join("version.h"), format!("#define CY_VERSION \"{version}\"\n#define CY_VER_COMMA {}\n", version.replace('.', ","))).unwrap();
    let arch = if std::env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "x86" { "i686" } else { "x86_64" };
    let mut windres = std::process::Command::new(format!("{arch}-w64-mingw32-windres"));
    windres.args(["-c", "65001"]);                           // llvm-windres 不理會 .rc 內的 code_page，中文會變成亂碼
    for dir in [&out, &res, &root.join("build")] {
        windres.arg("-I").arg(dir);
    }
    if exe {
        windres.arg("-DCY_EXE");
    }
    let status = windres.arg(res.join("chuanye.rc")).arg(out.join("res.o")).status().expect("找不到 windres：請用 build.py 建置，或先 source scripts/rust-env.sh");
    assert!(status.success(), "資源編譯失敗；缺少 build/chuanye.ico 時先執行 python scripts/make_icon.py");
    println!("cargo:rustc-link-arg={}", out.join("res.o").display());
    println!("cargo:rustc-env=CY_VERSION={version}");
    for f in ["VERSION", "build/chuanye.ico", "crates/common/res"] {
        println!("cargo:rerun-if-changed={}", root.join(f).display());
    }
}

/// 安裝後的模型檔名帶內容雜湊，由 build.py 用環境變數傳入，例如 CY_MODEL_FILE；沒有傳入時是 model.bin
#[allow(dead_code)] // settings 不使用模型
fn pass_model_names(stems: &[&str]) {
    for stem in stems {
        let name = format!("CY_{}_FILE", stem.to_uppercase());
        println!("cargo:rerun-if-env-changed={name}");
        println!("cargo:rustc-env={name}={}", std::env::var(&name).unwrap_or_else(|_| format!("{stem}.bin")));
    }
}
