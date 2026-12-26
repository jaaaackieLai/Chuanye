"""設定視窗的「語音聽寫」：啟用、停用、快捷鍵、缺少檔案時下載前的說明。不送鍵盤滑鼠，不下載。用法：python tests/test_voice_ui.py
CHUANYE_HOME 有設定，所以登入時啟動的項目寫在測試專用的登錄機碼，不會碰到真正的 Run。"""
import ctypes, ctypes.wintypes as T, os, pathlib, subprocess, sys, tempfile, time, winreg
import test_update_ui as t
from test_update_ui import ok, u
HOME = tempfile.mkdtemp(prefix="chuanye-voice-"); INI = os.path.join(HOME, "config.ini"); ENV = {**os.environ, "CHUANYE_HOME": HOME, "CHUANYE_VOICE_DIR": os.path.join(HOME, "voice")}
KEY, F9 = r"Software\Chuanye Test", 0x0778                        # Ctrl + Alt + Shift + F9，不會和使用者的快捷鍵衝突
SAVE, VOICE, HOTKEY, SETTINGS = 1, 138, 139, "川頁 設定"   # 1 是 IDOK，和按 Enter 相同
def item(h, i): u.GetDlgItem.restype = T.HWND; return u.GetDlgItem(T.HWND(h), i)
def press(h, i): u.PostMessageW(T.HWND(h), 0x111, i, 0)            # WM_COMMAND、BN_CLICKED
def run_entry():
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, KEY) as k: return winreg.QueryValueEx(k, "ChuanyeVoice")[0]
    except OSError: return None
def background(): return u.FindWindowW("ChuanyeVoiceTest", None)
def wait(f, s=10):
    end = time.time() + s
    while time.time() < end and not f(): time.sleep(.05)
    return bool(f())
def settings():
    p = subprocess.Popen([t.REAL], env=ENV); h = t.window(p.pid, SETTINGS); ok(h, "settings window"); return p, h
def asks_download(label, shot=None):
    """啟用時缺少檔案：先說明再下載。按「現在不要」就不儲存，設定視窗保持開著"""
    p, h = save(True, F9)
    d = t.window(p.pid, "川頁 語音聽寫"); ok(d, f"{label}: download explains first")
    if d and shot: time.sleep(.3); t.shot(d, shot)
    if d: t.click(d, 101); ok(wait(lambda: not t.windows(p.pid, "川頁 語音聽寫")), f"{label}: not now")
    ok(p.poll() is None, f"{label}: settings stay open"); ok(not os.path.exists(INI) or "voice=1" not in config(), f"{label}: not saved")
    u.PostMessageW(T.HWND(h), 0x10, 0, 0); p.wait(10)
def config(): b = open(INI, "rb").read(); return b.decode("utf-16" if b[:2] == b"\xff\xfe" else "mbcs")
def save(on, key):
    p, h = settings(); u.SendMessageW(item(h, VOICE), 0xF1, int(on), 0); u.SendMessageW(item(h, HOTKEY), 0x401, key, 0); press(h, SAVE); return p, h   # BM_SETCHECK、HKM_SETHOTKEY
if __name__ == "__main__":
    u.FindWindowW.restype = T.HWND
    p, h = settings(); t.shot(h, "settings_voice.png"); ok(u.SendMessageW(item(h, HOTKEY), 0x402, 0, 0) & 0xFFFF == 0x0220, "default is Ctrl + Space"); ok(not u.SendMessageW(item(h, VOICE), 0xF0, 0, 0), "off by default")
    u.PostMessageW(T.HWND(h), 0x10, 0, 0); p.wait(10); ok(not background() and not run_entry(), "closing the window changes nothing")
    asks_download("nothing downloaded", "voice_download.png")
    ok(not os.path.exists(ENV["CHUANYE_VOICE_DIR"]) or not any(pathlib.Path(ENV["CHUANYE_VOICE_DIR"]).iterdir()), "nothing is downloaded")
    # 只檢查是否還要下載，不載入模型。只有 Chuanye-voice 時仍要下載執行檔；舊版的模型檔名不算
    voice = pathlib.Path(ENV["CHUANYE_VOICE_DIR"])
    voice.mkdir(exist_ok=True)
    model = voice / "Chuanye-voice.gguf"
    model.touch()
    asks_download("only the model")
    (voice / "transcribe-0.6.0-vulkan").mkdir()
    model.unlink()
    for name in ("Nano-Q8_0.gguf", "cohere-transcribe-2.0-Q4_K_M.gguf"):
        (voice / name).touch()
        asks_download(name)
        (voice / name).unlink()
    model.touch()
    p, h = save(True, 0x005A); m = t.window(p.pid, "川頁"); ok(m, "Z alone is refused"); t.shot(m, "voice_key.png"); ok(not os.path.exists(INI) or "voice=1" not in config(), "refused key is not saved"); u.PostMessageW(T.HWND(m), 0x10, 0, 0); time.sleep(.5); u.PostMessageW(T.HWND(h), 0x10, 0, 0); p.wait(10)
    # Ctrl + 空白鍵：系統的欄位不接受空白鍵，由設定程式填入。語音聽寫維持停用，所以不會真的占用這個快捷鍵
    p, h = settings(); u.SendMessageW(item(h, HOTKEY), 0x312, 1, 0x200002); ok(u.SendMessageW(item(h, HOTKEY), 0x402, 0, 0) & 0xFFFF == 0x0220, "Ctrl + Space is accepted"); press(h, SAVE); ok(p.wait(20) == 0 and "voice_key=544" in config(), "Ctrl + Space is stored")
    p, h = save(True, F9); ok(p.wait(20) == 0, "saved"); ok(wait(background), "background program is running"); ok("voice=1" in config() and f"voice_key={F9}" in config(), "stored"); ok((run_entry() or "").endswith('ChuanyeVoice.exe"'), "starts at logon")
    old = background(); p, h = save(True, F9); ok(p.wait(20) == 0, "own hotkey is not a conflict"); ok(wait(lambda: background() not in (None, old)), "new copy replaces the old one")
    p, h = save(False, F9); ok(p.wait(20) == 0, "turned off"); ok(wait(lambda: not background()), "background program is closed"); ok(run_entry() is None, "does not start at logon")
    try: winreg.DeleteKey(winreg.HKEY_CURRENT_USER, KEY)           # 只刪除測試專用的機碼
    except OSError: pass
    print(t.checks, "checks,", t.fails, "failures"); sys.exit(t.fails != 0)
