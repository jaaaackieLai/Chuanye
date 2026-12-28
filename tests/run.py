"""所有測試的唯一入口：python tests/run.py [auto|live|voice|phonetic] [測試名稱…]
  phonetic  離線注音選字實驗，使用安裝了 NumPy 和 PyTorch 的 Python
  auto  先建置，再執行全部自動測試（預設）。不送出真實按鍵，但會短暫出現視窗，其中的更新版本 9.8.7 是假的
  voice 語音聽寫：辨識測試音檔，再用音檔代替麥克風走完整個流程。需要語音模型，會送出真實按鍵，規則同 live
        語音模型的資料夾由 CHUANYE_VOICE_DIR 指定，預設是 build/voice；沒有時略過
  live  對已安裝的輸入法做實機測試，會送出真實按鍵。等使用者閒置 10 秒才開始，偵測到真人輸入就中止
加上測試名稱就只執行那幾項，例如 python tests/run.py auto tip64 rust。auto 和 voice 仍會先建置，不會測到舊的程式
會開視窗的測試互相搶焦點，所以逐一執行；其他測試同時執行。同一時間只允許一個 run.py，後來的會排隊。
輸出在 logs/test-<名稱>.log。任何一項沒有通過，結束代碼就是 1。"""
import concurrent.futures as cf, os, pathlib, shutil, socket, subprocess, sys, tempfile, time, wave
ROOT = pathlib.Path(__file__).resolve().parent.parent; B = ROOT / "build"; LOGS = ROOT / "logs"
sys.path.insert(0, str(ROOT)); from build import PACKED, installed_name
PY = sys.executable
RESULT = {0: "通過", 5: "略過：使用者正在操作電腦", 6: "中止：偵測到真人輸入", 7: "沒有執行：畫面已鎖定，解鎖後再執行一次"}      # 5～7 來自 live_guard.h

BUILDS = ("build", "blackbox-build")                 # 只選幾項時也要執行
NAMES = {"phonetic": ("phonetic",), "auto": ("rust", "update", "contrast", "lexicon", "tip64", "tip32", "upgrade64", "upgrade32", "update-ui", "voice-ui", "settings-ui"),
         "live": ("upgrade-front", "live64", "live32", "wpf", "edge", "chrome"), "voice": ("voice-model", "voice-cpu", "voice-e2e")}
only = set()                                         # 空的表示全部執行

def skipped(name):
    if name not in BUILDS and not any(name in n for n in NAMES.values()): raise KeyError(f"{name} 沒有列在 NAMES")
    return bool(only) and name not in only and name not in BUILDS

def lock():
    s = socket.socket(); told = False
    while True:
        try: s.bind(("127.0.0.1", 18799)); return s
        except OSError:
            if not told: print("另一個測試正在執行，排隊中…", flush=True); told = True
            time.sleep(.5)

def run(name, *cmd, timeout=600):
    """每項測試用自己的學習紀錄資料夾，不會寫進使用者的 %USERPROFILE%\\.chuanye"""
    if skipped(name): return True
    if name in ("tip32", "tip64"):
        # Shift 切換會檢查實體滑鼠。使用者正在拖曳時先等候，不改鍵盤或滑鼠狀態。
        import ctypes
        mouse = ctypes.windll.user32.GetAsyncKeyState
        deadline = time.monotonic() + 15
        while any(mouse(key) & 0x8000 for key in (1, 2)) and time.monotonic() < deadline:
            time.sleep(.05)
    t = time.time(); log = LOGS / f"test-{name}.log"
    tmp = B / "tmp" if name in ("rust", "phonetic") else None
    if tmp: tmp.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=tmp, ignore_cleanup_errors=True) as home, open(log, "wb") as out:
        env = {**os.environ, "PYTHONUTF8": "1", "CHUANYE_HOME": home}
        if tmp:
            env.update(TEMP=home, TMP=home)
        try:
            if name == "rust":
                # 語音下載測試會等第一批資料再取消。無法連回本機時，先回報原因。
                try:
                    with socket.create_server(("127.0.0.1", 0)) as server:
                        socket.create_connection(server.getsockname(), timeout=2).close()
                except OSError as e:
                    raise OSError(f"語音下載測試無法連回 127.0.0.1，請在允許本機連線的環境執行。{e}") from e
            code = subprocess.run([str(c) for c in cmd], cwd=ROOT, env=env, stdout=out, stderr=subprocess.STDOUT, timeout=timeout).returncode
        except subprocess.TimeoutExpired: code = f"超過 {timeout} 秒"
        except OSError as e: code = str(e)
    print(f"{RESULT.get(code, f'失敗（{code}）')}  {name}  {time.time() - t:.0f} 秒", flush=True)
    if code: print("\n".join("    " + l for l in log.read_text("utf-8", "replace").splitlines()[-15:]), flush=True)
    return code == 0

def upgrade(name, dll, exe, *more):
    """資料夾和安裝後相同：各版本一個資料夾，模型在上一層。兩個版本是同一份 DLL 的複本，bad 不是輸入法的 DLL"""
    if skipped(name): return True
    with tempfile.TemporaryDirectory(dir=B / "tmp", ignore_cleanup_errors=True) as root:
        root = pathlib.Path(root)
        for stem in PACKED:
            src = B / f"{stem}.bin"; os.link(src, root / installed_name(src))
        for version, src in (("1.0.0", B / dll), ("2.0.0", B / dll), ("bad", pathlib.Path(os.environ["SystemRoot"]) / "System32/version.dll")):
            (root / version).mkdir(); shutil.copyfile(src, root / version / dll)
        return run(name, B / exe, root, dll, *more, timeout=100)

def build_test_tip():
    # Windows 無法覆寫離線評測正在執行的 phonetic_baseline.exe，Cargo 會回報 os error 5。
    # auto 和 voice 都不使用 tools 的評測程式，建置時只略過該套件的 examples。
    return run("build", PY, "build.py", "test-tip")

def auto():
    if not build_test_tip(): return False
    with cf.ThreadPoolExecutor() as pool:
        jobs = [pool.submit(run, *j) for j in (
            ("blackbox-build", PY, "build.py", "blackbox"), ("rust", PY, "build.py", "test"), ("update", PY, "tests/test_update.py"),
            ("contrast", PY, "tests/check_contrast.py"), ("lexicon", PY, "scripts/lexicon.py", "check"))]
        good = [j.result() for j in jobs]
    if not good[0]: return False
    return all([*good,
        run("tip64", B / "test_tip.exe", B / "Chuanye64.dll", "--background", timeout=100),
        run("tip32", B / "test_tip32.exe", B / "Chuanye32.dll", "--background", timeout=100),
        upgrade("upgrade64", "Chuanye64.dll", "test_upgrade.exe"), upgrade("upgrade32", "Chuanye32.dll", "test_upgrade32.exe"),
        run("update-ui", PY, "tests/test_update_ui.py", timeout=180), run("voice-ui", PY, "tests/test_voice_ui.py", timeout=180),
        run("settings-ui", PY, "tests/test_settings_ui.py", timeout=180)])

def browser(name, exe):
    """關閉 CalculateNativeWinOcclusion：否則視窗被蓋住時，瀏覽器會停止畫網頁，測試就找不到輸入框"""
    if skipped(name): return True
    path = next((p for v in ("ProgramFiles(x86)", "ProgramFiles") if (p := pathlib.Path(os.environ[v]) / exe).exists()), None)
    if not path: print(f"沒有安裝  {name}"); return True
    page = (ROOT / "tests/test_page.html").as_uri()
    return run(name, B / "test_apps.exe", f'"{path}" --user-data-dir="{B / name}" --no-first-run --no-default-browser-check --disable-sync --disable-features=CalculateNativeWinOcclusion --new-window "{page}"', timeout=110)

def live():
    wpf = f'powershell.exe -NoProfile -STA -WindowStyle Hidden -ExecutionPolicy Bypass -File "{ROOT / "tests/test_wpf.ps1"}"'
    return all([
        upgrade("upgrade-front", "Chuanye64.dll", "test_upgrade.exe", "--front"),
        run("live64", B / "test_live.exe", timeout=110), run("live32", B / "test_live32.exe", timeout=110),
        run("wpf", B / "test_apps.exe", wpf, timeout=110),
        browser("edge", "Microsoft/Edge/Application/msedge.exe"), browser("chrome", "Google/Chrome/Application/chrome.exe")])

def voice():
    """同一時間只有一個程序載入語音模型：顯示卡可能只有 4 GB"""
    models = pathlib.Path(os.environ.setdefault("CHUANYE_VOICE_DIR", str(B / "voice")))
    if not (models / "Chuanye-voice.gguf").is_file():
        print(f"略過  {models} 沒有 Chuanye-voice.gguf。用 build/voice_tool.exe install 下載，或用 CHUANYE_VOICE_DIR 指定位置"); return True
    if not build_test_tip() or not run("blackbox-build", PY, "build.py", "blackbox"): return False
    wav = ROOT / "tests/voice/tw4.wav"; text = B / "tmp/voice-expected.txt"
    text.write_text((ROOT / "tests/voice/expected.txt").read_text("utf-8").splitlines()[3], "utf-8")
    with wave.open(str(wav)) as w: ms = w.getnframes() * 1000 // w.getframerate() + 300
    return all([
        run("voice-model", PY, "tests/test_voice.py", "auto", timeout=300), run("voice-cpu", PY, "tests/test_voice.py", "cpu", timeout=300),
        run("voice-e2e", B / "test_voice.exe", B / "ChuanyeVoice_mock.exe", wav, ms, text, "--direct-input", timeout=300)])

def phonetic():
    return run("phonetic", PY, "tests/test_phonetic.py")

if __name__ == "__main__":
    what = sys.argv[1] if len(sys.argv) > 1 else "auto"
    if what not in NAMES: sys.exit(__doc__)
    only.update(sys.argv[2:])
    if unknown := only - set(NAMES[what]): sys.exit(f"{what} 沒有這些測試：{' '.join(sorted(unknown))}\n可以選：{' '.join(NAMES[what])}")
    LOGS.mkdir(exist_ok=True); hold = lock()
    good = {"auto": auto, "live": live, "voice": voice, "phonetic": phonetic}[what]()
    print("有測試沒有通過" if not good else f"選擇的測試通過，其他測試沒有執行：{' '.join(n for n in NAMES[what] if n not in only)}" if only else "全部通過"); sys.exit(not good)
