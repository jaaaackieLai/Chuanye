"""檢查候選窗（candwin.rs）和設定視窗（theme.rs）的配色對比（WCAG 2.x）。文字 >= 4.5，候選字和設定的名稱 >= 7，控制項的外框 >= 3。
聆聽窗的對比由 crates/voice/tests/capsule.rs 檢查。"""
import pathlib, re, sys
s = (pathlib.Path(__file__).parent.parent / "crates/tip/src/candwin.rs").read_text(encoding="utf-8")
# 每個顏色一個 let，含深色、淺色兩組 (r, g, b)
RGB = r"\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,?\s*\)"
C = {name: [tuple(map(int, c)) for c in found] for name, value in re.findall(r"let (\w+)[^=;]*=([^;]*);", s) if len(found := re.findall(RGB, value)) == 2}
def L(c): return sum(w * (x / 12.92 if (x := v / 255) <= .04045 else ((x + .055) / 1.055) ** 2.4) for v, w in zip(c, (.2126, .7152, .0722)))
def R(a, b): a, b = sorted((L(a), L(b)), reverse=True); return (a + .05) / (b + .05)
bad = 0
for k, name in enumerate(("深色", "淺色")):
    for f, b, need in (("fg", "bg", 7), ("fg", "lane", 7), ("hi_fg", "hi", 7), ("dim", "bg", 4.5), ("dim", "lane", 4.5), ("hi_dim", "hi", 4.5), ("mark", "bg", 4.5), ("mark", "lane", 4.5), ("sun", "hi", 3)):
        r = R(C[f][k], C[b][k]); ok = r >= need; bad += not ok; print(f"{name} {f:6} / {b:2} {r:5.2f} (需 {need}) {'ok' if ok else 'FAIL'}")
def need(where, f, b, least, x, y):
    global bad; r = R(x, y); bad += r < least; print(f"{where} {f:12} / {b:11} {r:5.2f} (需 {least}) {'ok' if r >= least else 'FAIL'}")
s = (pathlib.Path(__file__).parent.parent / "crates/settings/src/theme.rs").read_text(encoding="utf-8")
split = lambda text: {k: tuple(bytes.fromhex(v)) for k, v in re.findall(r"(\w+)(?:: u32 =|:) 0x([0-9A-F]{6})", text)}
for name, const in (("設定 深色", "DARK"), ("設定 淺色", "LIGHT")):
    P = split(re.search(rf"const {const}: Palette = Palette \{{(.*?)\}}", s)[1]); assert len(P) == 8, P
    for f, b, least in (("fg", "bg", 7), ("fg", "field", 7), ("dim", "bg", 4.5), ("on_acc", "acc", 4.5), ("acc", "bg", 3), ("edge", "bg", 3), ("edge", "field", 3)): need(name, f, b, least, P[f], P[b])
P = split(s)
for f, b, least in (("RAIL_TEXT", "RAIL_TOP", 4.5), ("RAIL_TEXT", "RAIL_BOTTOM", 4.5), ("RAIL_SELECTED", "RAIL_BOTTOM", 4.5), ("SUN", "RAIL_TOP", 3), ("SUN", "RAIL_BOTTOM", 3)): need("設定 側欄", f, b, least, P[f], P[b])
sys.exit(bad > 0)
