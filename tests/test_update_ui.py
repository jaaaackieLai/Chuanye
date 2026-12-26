"""更新介面測試：用模擬伺服器走完整流程（不送鍵盤滑鼠、不需要焦點）。需要 Pillow。用法：python tests/test_update_ui.py
假安裝檔只會寫一個標記檔並回傳指定代碼，不會更動系統。"""
import ctypes as C, ctypes.wintypes as T, os, pathlib, subprocess, sys, time
sys.path.insert(0, str(pathlib.Path(__file__).parent)); import test_update as srv
from PIL import Image
ROOT = srv.ROOT; HOME = ROOT / f"build/tmp/upd_home_{time.time_ns()}"; SHOT = ROOT / "build/shots"; HOME.mkdir(parents=True, exist_ok=True); SHOT.mkdir(exist_ok=True)
MOCK = str(ROOT / "build/ChuanyeSettings_mock.exe"); REAL = str(ROOT / "build/ChuanyeSettings.exe"); ENV = {**os.environ, "CHUANYE_HOME": str(HOME)}
u, g = C.WinDLL("user32"), C.WinDLL("gdi32"); u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
for f, r in ((u.GetDC, T.HDC), (g.CreateCompatibleDC, T.HDC), (g.CreateCompatibleBitmap, T.HBITMAP), (u.SendMessageW, C.c_ssize_t), (u.FindWindowExW, T.HWND)): f.restype = r
u.SendMessageW.argtypes = [T.HWND, T.UINT, C.c_size_t, C.c_ssize_t]; u.PrintWindow.argtypes = [T.HWND, T.HDC, T.UINT]; g.SelectObject.argtypes = [T.HDC, T.HANDLE]; g.CreateCompatibleDC.argtypes = [T.HDC]; g.CreateCompatibleBitmap.argtypes = [T.HDC, C.c_int, C.c_int]; g.GetBitmapBits.argtypes = [T.HBITMAP, T.LONG, C.c_void_p]; u.GetDC.argtypes = [T.HWND]
u.FindWindowExW.argtypes = [T.HWND, T.HWND, T.LPCWSTR, T.LPCWSTR]
checks = fails = 0
def ok(c, what):
    global checks, fails; checks += 1
    if not c: fails += 1; print("FAIL", what)
def windows(pid, title):
    hit = []
    @C.WINFUNCTYPE(T.BOOL, T.HWND, T.LPARAM)
    def cb(h, _):
        p = T.DWORD(); u.GetWindowThreadProcessId(T.HWND(h), C.byref(p)); b = C.create_unicode_buffer(200); u.GetWindowTextW(T.HWND(h), b, 200)
        if p.value == pid and b.value == title and u.IsWindowVisible(T.HWND(h)): hit.append(h)
        return True
    u.EnumWindows(cb, 0); return hit
def window(pid, title, timeout=15, but=None):
    end = time.time() + timeout
    while time.time() < end:
        hit = [h for h in windows(pid, title) if h != but]
        if hit: time.sleep(.5); return hit[0]
        time.sleep(.05)
def shot(h, name):
    r = T.RECT(); u.GetWindowRect(T.HWND(h), C.byref(r)); w, n = r.right - r.left, r.bottom - r.top; s = u.GetDC(None); d = g.CreateCompatibleDC(s); b = g.CreateCompatibleBitmap(s, w, n); g.SelectObject(d, b)
    u.PrintWindow(h, d, 2); buf = (C.c_ubyte * (w * n * 4))(); g.GetBitmapBits(b, w * n * 4, buf); Image.frombuffer("RGB", (w, n), bytes(buf), "raw", "BGRX", 0, 1).save(SHOT / name)
click = lambda h, i: u.PostMessageW(T.HWND(h), 0x0466, i, 0)      # TDM_CLICK_BUTTON
D = "川頁 更新"; TEMP = pathlib.Path(os.environ["TEMP"]) / "ChuanyeUpdate"
def state(): p = HOME / "update.ini"; return p.read_bytes().decode("utf-16" if p.read_bytes()[:2] == b"\xff\xfe" else "mbcs") if p.exists() else ""
def flow(code, name):
    """有新版 → 按安裝 → 下載 → 執行假安裝檔 → 結果視窗"""
    mark = HOME / f"ran{code}"; src = ROOT / "build/tmp/fake.cpp"
    src.write_text('#include <windows.h>\n#include <cstdio>\nint WINAPI wWinMain(HINSTANCE,HINSTANCE,LPWSTR c,int){FILE*f=_wfopen(LR"(%s)",L"wb");if(f){fprintf(f,"%%ls",c);fclose(f);}return %d;}' % (mark, code), encoding="utf-8")
    cxx = pathlib.Path(os.environ.get("CHUANYE_LLVM_BIN") or max((ROOT / "third_party/toolchain").glob("llvm-mingw-*/bin"))) / "x86_64-w64-mingw32-clang++.exe"; exe = ROOT / f"build/tmp/fake{code}.exe"
    subprocess.run([str(cxx), "-O1", "-static", "-municode", "-mwindows", "-o", str(exe), str(src)], check=True); srv.EXE = exe.read_bytes()
    before = mark.stat().st_mtime if mark.exists() else 0; p = subprocess.Popen([MOCK, "/update"], env=ENV)
    h = window(p.pid, D); ok(h, "offer dialog"); shot(h, "upd_offer.png"); ok(not mark.exists() or mark.stat().st_mtime == before, "nothing runs before Install"); click(h, 100)
    end = time.time() + 30; r = None
    while time.time() < end and not (r and mark.exists() and mark.stat().st_mtime > before): time.sleep(.3); r = window(p.pid, D, 1, h)
    ok(mark.exists() and mark.stat().st_mtime > before, "installer ran"); ok("/SILENT" in mark.read_text(), "silent flag"); time.sleep(1); r = window(p.pid, D, 5, h); ok(r, "result dialog"); shot(r, name); click(r, 8); p.wait(10)
def cancel_at_end(mark):
    """下載剛完成、進度視窗還沒自動關閉時按取消：不能執行安裝檔，也要刪除下載的檔案"""
    before = mark.stat().st_mtime; p = subprocess.Popen([MOCK, "/update"], env=ENV); h = window(p.pid, D); old = set(TEMP.glob("*")); click(h, 100)
    end = time.time() + 10; r = None
    while time.time() < end and not r:
        r = next((w for w in windows(p.pid, D) if w != h), None)
    ok(r, "progress dialog"); time.sleep(.05); click(r, 2)
    try: ok(p.wait(8) == 0, "cancel closes")
    except subprocess.TimeoutExpired: ok(False, "cancel closes"); p.kill()
    ok(mark.stat().st_mtime == before, "cancelled download is not installed"); ok(set(TEMP.glob("*")) <= old, "cancelled download is deleted")
if __name__ == "__main__":
    s = srv.serve(18765)
    flow(0, "upd_done.png"); ok("已更新到 9.8.7" in state(), "state updated")
    flow(1, "upd_cancelled.png")
    for _ in range(3): cancel_at_end(HOME / "ran1")
    p = subprocess.Popen([MOCK, "/update"], env=ENV); h = window(p.pid, D); click(h, 101); ok(p.wait(10) == 0, "later"); ok("skip" not in state(), "later does not skip")
    p = subprocess.Popen([MOCK, "/check"], env=ENV); time.sleep(3); ok(p.poll() is None, "background: tray icon stays when new version"); ok(not window(p.pid, D, 1), "background: no dialog by itself"); q = subprocess.Popen([MOCK, "/check"], env=ENV); ok(q.wait(10) == 0, "second instance exits"); t = u.FindWindowExW(None, None, "ChuanyeUpdateTray", None); ok(t, "tray window")
    u.PostMessageW(T.HWND(t), 0x8001, 0, 0x0405); h = window(p.pid, D); ok(h, "clicking the notification opens the dialog"); click(h, 102); ok(p.wait(10) == 0, "skip closes"); ok("skip=9.8.7" in state(), "skip stored")
    ok(subprocess.Popen([MOCK, "/check"], env=ENV).wait(10) == 0, "skipped version stays quiet")
    p = subprocess.Popen([REAL, "/check"], env=ENV)
    try: ok(p.wait(40) == 0, "real repo, background: quiet")
    except subprocess.TimeoutExpired:                # Releases 有比 VERSION 新的版本時，背景檢查會留著通知圖示
        ok(u.FindWindowExW(None, None, "ChuanyeUpdateTray", None), "real repo, newer release: tray icon"); p.kill(); p.wait(10)
    print("real repo:", [l for l in state().splitlines() if l.startswith("result")])
    p = subprocess.Popen([REAL, "/update"], env=ENV); h = window(p.pid, D, 40); ok(h, "real repo, interactive"); shot(h, "upd_real.png"); click(h, 8); p.wait(10)
    (HOME / "config.ini").write_text("[chuanye]\nupdate_check=0\n"); n = state(); ok(subprocess.Popen([MOCK, "/check"], env=ENV).wait(5) == 0 and state() == n, "turned off: no request"); (HOME / "config.ini").write_text("[chuanye]\nupdate_check=1\n")
    p = subprocess.Popen([REAL], env=ENV); h = window(p.pid, "川頁 設定"); ok(h, "settings"); shot(h, "settings.png"); u.PostMessageW(T.HWND(h), 0x0010, 0, 0); p.wait(10)
    print(checks, "checks,", fails, "failures"); sys.exit(fails != 0)
