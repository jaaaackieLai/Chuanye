"""設定視窗：分頁、排版、鍵盤操作、每個設定的儲存與讀回，淺色、深色、高對比的擷圖。訊息只送給自己開的視窗，不送出真實按鍵。
用法：python tests/test_settings_ui.py。擷圖在 build/shots/settings_<配色>_<分頁>.png"""
import ctypes as C, ctypes.wintypes as T, os, subprocess, sys, tempfile, time
import test_update_ui as t
from test_update_ui import ok, u
from PIL import Image
HOME = tempfile.mkdtemp(prefix="chuanye-settings-"); INI = os.path.join(HOME, "config.ini"); TITLE = "川頁 設定"
ENV = {**os.environ, "CHUANYE_HOME": HOME, "CHUANYE_VOICE_DIR": os.path.join(HOME, "voice")}
NAV, PAGES, RERANK, LEFT_SHIFT, PAGE, FONT, SAVE, CANCEL = 104, 5, 144, 118, 160, 170, 1, 133
CHECKS = {144: "rerank", 118: "left_shift", 137: "english", 116: "punct", 119: "beep", 117: "learn", 134: "update"}
u.GetDlgItem.restype = u.GetWindow.restype = u.GetFocus.restype = T.HWND
u.GetWindowLongW.argtypes = [T.HWND, C.c_int]
item = lambda h, i: u.GetDlgItem(T.HWND(h), i)
send = lambda h, m, w=0, l=0: u.SendMessageW(h, m, w, l)
checked = lambda h, i: send(item(h, i), 0xF0) == 1                 # BM_GETCHECK
click = lambda h, i: send(item(h, i), 0xF5)                        # BM_CLICK
visible = lambda h, i: bool(u.IsWindowVisible(T.HWND(item(h, i))))
def start(theme="light"):
    p = subprocess.Popen([t.REAL], env={**ENV, "CHUANYE_THEME": theme}); h = t.window(p.pid, TITLE); ok(h, "settings window"); return p, h
def close(p, h): u.PostMessageW(T.HWND(h), 0x10, 0, 0); ok(p.wait(10) == 0, "closed")
def focus(h):
    class Info(C.Structure): _fields_ = [("size", T.DWORD), ("flags", T.DWORD), ("active", T.HWND), ("focus", T.HWND), ("capture", T.HWND), ("menu", T.HWND), ("move", T.HWND), ("caret", T.HWND), ("r", T.RECT)]
    i = Info(); i.size = C.sizeof(i); u.GetGUIThreadInfo(u.GetWindowThreadProcessId(T.HWND(h), None), C.byref(i)); return i.focus and u.GetDlgCtrlID(T.HWND(i.focus))
def key(h, vk):
    f = item(h, focus(h) or 0) or h; u.PostMessageW(T.HWND(f), 0x100, vk, 0); u.PostMessageW(T.HWND(f), 0x101, vk, 0xC0000000 - (1 << 32)); time.sleep(.15)   # 走完整的訊息迴圈，和真的按鍵相同
def children(h):
    c = u.GetWindow(T.HWND(h), 5)                                  # GW_CHILD、GW_HWNDNEXT
    while c:
        if u.IsWindowVisible(T.HWND(c)):
            r = T.RECT(); u.GetWindowRect(T.HWND(c), C.byref(r)); b = C.create_unicode_buffer(200); u.GetWindowTextW(T.HWND(c), b, 200); yield (r.left, r.top, r.right, r.bottom), b.value
        c = u.GetWindow(T.HWND(c), 2)
def layout(h, page):
    """看得到的控制項都在視窗裡，而且不互相重疊"""
    r = T.RECT(); u.GetClientRect(T.HWND(h), C.byref(r)); o = T.POINT(); u.ClientToScreen(T.HWND(h), C.byref(o)); seen = list(children(h))
    for i, (a, name) in enumerate(seen):
        ok(a[0] >= o.x and a[1] >= o.y and a[2] <= o.x + r.right and a[3] <= o.y + r.bottom, f"page {page}: {name!r} is inside the window")
        for b, other in seen[i + 1:]: ok(a[2] <= b[0] or b[2] <= a[0] or a[3] <= b[1] or b[3] <= a[1], f"page {page}: {name!r} overlaps {other!r}")
def looks():
    for theme in ("light", "dark", "contrast"):
        p, h = start(theme)
        for page in range(PAGES):
            click(h, NAV + page); time.sleep(.4); t.shot(h, f"settings_{theme}_{page}.png")       # 等系統的淡入淡出結束
            if theme == "light": layout(h, page)
        if theme != "contrast":
            im = Image.open(t.SHOT / f"settings_{theme}_1.png"); r, g, b = im.getpixel((im.width * 6 // 10, im.height * 12 // 100 + 8)); ok((r + g + b > 600) == (theme == "light"), f"{theme} background is {r, g, b}")
        close(p, h)
def pages():
    """每一頁只顯示自己的設定；底部的儲存與取消永遠都在"""
    p, h = start(); own = [[RERANK, PAGE, FONT], [LEFT_SHIFT, 137, 116, 119], [117, 130, 131], [138, 139], [134, 135]]
    for page in range(PAGES):
        click(h, NAV + page); ok(all(visible(h, i) == (at == page) for at, ids in enumerate(own) for i in ids), f"page {page} shows only its own settings"); ok(visible(h, 132) and visible(h, CANCEL), "footer stays")
    close(p, h)
def keyboard():
    p, h = start()
    send(h, 0x07); ok(focus(h) == NAV, f"focus starts at the first page: {focus(h)}"); hidden = lambda: send(item(h, NAV), 0x129) & 1      # WM_QUERYUISTATE、UISF_HIDEFOCUS
    cues = T.BOOL(); u.SystemParametersInfoW(0x100A, 0, C.byref(cues), 0); ok(bool(hidden()) != bool(cues.value), "no focus frame until the keyboard is used")
    key(h, 0x28); ok(focus(h) == NAV + 1 and checked(h, NAV + 1) and visible(h, LEFT_SHIFT) and not visible(h, RERANK), "Down goes to the next page")
    key(h, 0x09); ok(focus(h) == LEFT_SHIFT, f"Tab enters the page: {focus(h)}"); ok(not hidden(), "focus frame appears"); time.sleep(.3); t.shot(h, "settings_focus.png")
    before = checked(h, LEFT_SHIFT); key(h, 0x20); ok(checked(h, LEFT_SHIFT) != before, "Space toggles a switch"); key(h, 0x09); ok(focus(h) == 137, "Tab goes to the next switch")
    key(h, 0x09); key(h, 0x09); ok(focus(h) == 119, f"Tab goes through the page: {focus(h)}")
    key(h, 0x09); ok(focus(h) == 132, f"Tab reaches Save: {focus(h)}"); key(h, 0x09); ok(focus(h) == CANCEL, "then Cancel"); key(h, 0x09); ok(focus(h) == NAV + 1, "and wraps to the current page")
    key(h, 0x26); key(h, 0x09); ok(focus(h) == RERANK, f"Tab enters the rerank switch: {focus(h)}")
    key(h, 0x09); ok(focus(h) == PAGE + 5, f"Tab goes to the selected number: {focus(h)}"); key(h, 0x25); ok(checked(h, PAGE + 4), "Left selects the previous number")
    key(h, 0x1B); ok(p.wait(10) == 0, "Esc cancels"); ok(not os.path.exists(INI), "nothing is saved")
def hotkey():
    """快捷鍵欄位由我們畫，但是輸入仍由系統的控制項處理"""
    p, h = start(); click(h, NAV + 3); k = item(h, 139); send(k, 0x201, 1, 0x00050005); time.sleep(.2); ok(focus(h) == 139, "click focuses the hotkey field")      # WM_LBUTTONDOWN
    key(h, 0x2E); ok(send(k, 0x402) & 0xFF == 0, "Delete clears it"); t.shot(h, "settings_hotkey_empty.png"); key(h, 0x78); ok(send(k, 0x402) & 0xFFFF == 0x78, f"F9 is entered: {send(k, 0x402):#x}"); t.shot(h, "settings_hotkey.png"); close(p, h)
def saved():
    """把每個設定都改成別的值，儲存後重開，要讀回相同的值"""
    p, h = start(); want = {}
    for i in CHECKS: send(item(h, i), 0xF1, not checked(h, i)); want[i] = checked(h, i)
    for i in (PAGE + 1, FONT + 6): click(h, i); want[i] = True
    u.PostMessageW(T.HWND(h), 0x111, SAVE, 0); ok(p.wait(20) == 0, "saved")
    p, h = start(); got = {i: checked(h, i) for i in want}; ok(got == want, f"read back {[i for i in want if got[i] != want[i]]}")
    ok(sum(checked(h, PAGE + i) for i in range(6)) == sum(checked(h, FONT + i) for i in range(7)) == 1, "one option per group"); close(p, h)
if __name__ == "__main__":
    looks(); pages(); keyboard(); hotkey(); saved()
    print(t.checks, "checks,", t.fails, "failures"); sys.exit(t.fails != 0)
