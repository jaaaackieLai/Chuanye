"""建置：python build.py [all|engine|tip|installer|test|test-tip|blackbox|pack-model|keep-deps]。成品在 build/ 與 dist/。
  engine     評測與統計工具
  tip        輸入法 DLL（64 與 32 位元）、設定程式、語音聽寫程式、測試用程式
  installer  安裝檔，以及它附上的 Cargo 套件授權（需要 cargo-about）
  test       執行 Rust 測試
  test-tip   建置輸入法與測試程式，略過離線評測工具
  blackbox   tests/ 的 C++ 測試程式，從外部操作 DLL
  all        以上除了 test 的全部（預設）
  keep-deps  刪除自己的編譯結果，只留下相依套件的。GitHub 用它準備快取
中文模型由 data/model.bin.xz 解開（或以 scripts/01..03 重新訓練），再套用 data/lexicon.json，成為 build/model.bin。
英文模型由 data/english.bin.xz 解開（或以 scripts/06 重新訓練），成為 build/english.bin。
重排模型由 data/rerank.bin.xz 解開（或以 scripts/phonetic_pack.py 產生），成為 build/rerank.bin。"""
import glob, hashlib, lzma, os, pathlib, shutil, subprocess, sys
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent / "scripts"))
import lexicon
import model_archive

X64, X86 = "x86_64-pc-windows-gnullvm", "i686-pc-windows-gnullvm"
# 安裝檔裡的程式用 release；測試、examples 和評測工具用 quick（見 Cargo.toml）
RELEASE, QUICK = (pathlib.Path("build/target") / X64 / profile for profile in ("release", "quick"))

def run(*cmd):
    if subprocess.run([str(c) for c in cmd]).returncode: sys.exit(f"失敗：{' '.join(map(str, cmd))}")

def cargo(command, profile, *args):
    run(shutil.which("cargo") or sys.exit("找不到 cargo，見 README"), command, "--locked", "--profile", profile, *args)

def put(src, name=None):
    shutil.copyfile(src, pathlib.Path("build") / (name or src.name))

def setup():
    """使用專案內的編譯器；沒有時用 CHUANYE_LLVM_BIN 與 PATH 上的 cargo（CI）"""
    llvm = os.environ.get("CHUANYE_LLVM_BIN") or max(glob.glob("third_party/toolchain/llvm-mingw-*/bin"), default=None) or sys.exit("找不到 llvm-mingw，見 README")
    path = [os.path.abspath(llvm)]
    if os.path.exists("third_party/rust/cargo/bin/cargo.exe"):
        os.environ.update(RUSTUP_HOME=os.path.abspath("third_party/rust/rustup"), CARGO_HOME=os.path.abspath("third_party/rust/cargo"))
        path.append(os.path.abspath("third_party/rust/cargo/bin"))
    os.environ["CARGO_TARGET_DIR"] = os.path.abspath("build/target")         # 成品固定從這裡複製，不受外部設定影響
    os.environ["PATH"] = os.pathsep.join([*path, os.environ["PATH"]])

# 中文模型、英文模型、重排模型：data/*.bin.xz 的內容。中文模型還要套用詞庫
PACKED = {"model": pathlib.Path("build/model-base.bin"), "english": pathlib.Path("build/english.bin"), "rerank": pathlib.Path("build/rerank.bin")}

def installed_name(path):
    """安裝後的模型檔名；帶內容雜湊，升級時不必覆寫使用中的檔案"""
    return f"{path.stem}-{hashlib.sha256(path.read_bytes()).hexdigest()[:12]}.bin"

def model(stem):
    """準備 build/ 的模型，回傳安裝後的檔名"""
    path, packed = pathlib.Path(f"build/{stem}.bin"), PACKED[stem]
    archive = pathlib.Path(f"data/{stem}.bin.xz")
    stamp = packed.with_suffix(".xz.sha256")
    data = archive.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    refresh = not packed.exists() or not stamp.exists() or stamp.read_text("ascii") != digest
    if refresh:
        raw = lzma.decompress(data)
        # 升級舊的建置目錄時，先保留可能是本機訓練的檔案。
        if packed.exists() and not stamp.exists() and packed.read_bytes() != raw:
            backup = packed.with_suffix(".previous.bin")
            if not backup.exists():
                shutil.copyfile(packed, backup)
        packed.write_bytes(raw)
        stamp.write_text(digest, "ascii")
    if stem == "model":
        sources = [packed, lexicon.PATH, *(pathlib.Path("scripts") / f"{x}.py" for x in ("lexicon", "model_file", "bpmf", "compact_model"))]
        if refresh or not path.exists() or path.stat().st_mtime <= max(x.stat().st_mtime for x in sources):
            lexicon.build(packed, path, compact=True)
    return installed_name(path)

def pack(stem):
    pathlib.Path(f"data/{stem}.bin.xz").write_bytes(model_archive.compress(stem, PACKED[stem].read_bytes()))

def build_engine():
    tools = [src.stem for src in pathlib.Path("crates/tools/src/bin").glob("*.rs")]
    cargo("build", "quick", "--workspace", *(x for name in tools for x in ("--bin", name)))   # 用 --workspace 的原因見 build_product
    for name in tools: put(QUICK / f"{name}.exe")

def build_product(test_only=False):
    """相依套件的功能由同一個指令選到的套件決定。分開編譯 tip 和 voice 時功能不同，windows 會多編譯一次（GitHub 上超過 1 分鐘）"""
    cargo("build", "release", "-p", "tip", "-p", "settings", "-p", "voice", "--lib", "--bins")
    cargo("build", "release", "-p", "tip", "--target", X86)
    exclude = ("--exclude", "tools") if test_only else ()
    cargo("build", "quick", "--workspace", "--examples", *exclude)
    put(RELEASE / "chuanye.dll", "Chuanye64.dll"); put(f"build/target/{X86}/release/chuanye.dll", "Chuanye32.dll")
    put(RELEASE / "ChuanyeSettings.exe"); put(RELEASE / "ChuanyeForward.exe"); put(RELEASE / "ChuanyeVoice.exe")
    for src in pathlib.Path("crates").glob("*/examples/*.rs"):
        if test_only and src.parents[1].name == "tools": continue
        put(QUICK / f"examples/{src.stem}.exe")   # 測試專用，不進安裝檔

def keep_deps():
    """自己的程式每次都要重新編譯，不放進快取"""
    own = [x for path in pathlib.Path("crates").iterdir() for x in ("-p", path.name)]
    for profile, target in (("release", X64), ("release", X86), ("quick", X64)): cargo("clean", profile, "--target", target, *own)

def build_blackbox():
    flags = "-O2 -std=c++20 -static -s -Wall -Wextra -municode -DUNICODE -D_UNICODE -D_WIN32_WINNT=0x0A00 -DNTDDI_VERSION=0x0A000008".split()
    libs = "-lole32 -loleaut32 -luuid -lgdi32 -ldwmapi -lshcore -lshell32 -ladvapi32 -luser32 -limm32".split()
    programs = [("x86_64", src, src.stem) for src in pathlib.Path("tests").glob("test_*.cpp")]
    programs += [("i686", src, stem + "32") for _, src, stem in programs if stem in ("test_tip", "test_live", "test_upgrade")]
    jobs = [subprocess.Popen([shutil.which(f"{arch}-w64-mingw32-clang++"), *flags, "-o", f"build/{name}.exe", src, *libs]) for arch, src, name in programs]
    if any([j.wait() for j in jobs]): sys.exit("失敗：C++ 測試程式")

def cargo_licenses():
    """安裝檔附上編譯進 DLL 和執行檔的 Cargo 套件授權。套件取自 Cargo.lock，所以每次建置安裝檔都重新產生"""
    tool = shutil.which("cargo-about", path=os.pathsep.join([os.path.abspath("third_party/cargo-about"), os.environ["PATH"]]))
    if not tool: sys.exit("找不到 cargo-about：放在 third_party/cargo-about/ 或 PATH 上，版本與下載網址見 .github/workflows/release.yml")
    run(tool, "generate", "--workspace", "--locked", "--fail", "-c", "installer/about.toml", "-o", "build/CARGO_LICENSES.md", "installer/cargo-licenses.hbs")

def build_installer(names):
    cargo_licenses()
    version = pathlib.Path("VERSION").read_text().strip()
    run(os.path.expandvars(r"%LOCALAPPDATA%\Programs\Inno Setup 7\ISCC.exe"), "/Q", f"/DCyVer={version}", f"/DCyModel={names['model']}", f"/DCyEnglish={names['english']}", f"/DCyRerank={names['rerank']}", "installer/chuanye.iss")

def main(what):
    if what not in ("all", "engine", "tip", "installer", "test", "test-tip", "blackbox", "pack-model", "keep-deps"): sys.exit(__doc__)
    os.chdir(pathlib.Path(__file__).resolve().parent)
    for d in ("build/tmp", "dist"): os.makedirs(d, exist_ok=True)
    if what == "pack-model": return [pack(stem) for stem in PACKED]
    setup()
    if what == "keep-deps": return keep_deps()
    if what in ("all", "blackbox"): build_blackbox()
    if what == "blackbox": return                                           # 不需要模型
    names = {stem: model(stem) for stem in PACKED}
    os.environ.update({f"CY_{stem.upper()}_FILE": name for stem, name in names.items()})   # crates/common/res/embed.rs 會讀取
    if what == "test": return cargo("test", "quick", "--workspace", "--lib", "--test", "*")          # 執行檔和 examples 沒有測試，不必連結
    if what in ("all", "tip", "installer", "test-tip"): build_product(test_only=what == "test-tip")
    if what in ("all", "engine"): build_engine()
    if what in ("all", "installer"): build_installer(names)

if __name__ == "__main__": main(sys.argv[1] if len(sys.argv) > 1 else "all")
