"""產生 logo：build/chuanye.ico（建置用）與 docs/logo.svg、docs/logo-small.svg。需要 Pillow，使用系統 Python 執行。
圖形是三道水流組成的「川」。32 像素以下改用純色的簡化版，因為色帶縮小後會糊掉。"""
import math, pathlib
from PIL import Image, ImageDraw
ROOT = pathlib.Path(__file__).resolve().parent.parent
SIZE, INSET, RADIUS = 512, 16, 112                                    # 畫布、底板邊距、底板圓角
WATER = ["#F4FFFC", "#A6EFE2", "#43CCCB", "#1596C0"]                   # 每道水流由右到左的四層顏色
SUN = ["#FFF3CC", "#FFDB73", "#F8B938", "#E5932A"]                    # 中間一筆：水面的陽光，也是游標
CUTS = [-1, -.45, .08, .56, 1]                                        # 色帶邊界，-1 是右緣，1 是左緣

def stream(points, width, n=96):
    """貝茲曲線（任意階）加上隨長度變化的寬度 → 每個取樣點的 (位置, 法線, 寬度)"""
    k = len(points) - 1
    p = [tuple(sum(math.comb(k, j) * (1-t)**(k-j) * t**j * points[j][i] for j in range(k+1)) for i in (0, 1)) for t in (x / n for x in range(n+1))]
    length = [0]
    for a, b in zip(p, p[1:]): length.append(length[-1] + math.dist(a, b))
    out = []
    for i, at in enumerate(p):
        a, b = p[max(0, i-1)], p[min(n, i+1)]; m = math.dist(a, b)
        out.append((at, ((a[1]-b[1])/m, (b[0]-a[0])/m), width(length[i] / length[-1])))
    return out

def band(s, lo, hi):
    side = lambda o: [(x + nx*w/2*o, y + ny*w/2*o) for (x, y), (nx, ny), w in s]
    return side(lo) + side(hi)[::-1]

def widening(a, b): return lambda t: a * (1 - math.exp(-t/.13)) + (b - a) * t**2.2      # 尖細起筆，越流越寬
def tapering(a): return lambda t: a * (1 - math.exp(-t/.14)) * (1 - t**2.6)**.9         # 兩端都收尖

def full():
    """(底板漸層, [(多邊形, 顏色)])"""
    streams = [(stream([(214, 62), (120, 190), (262, 250), (110, 400), (6, 560)], widening(74, 150)), WATER),
               (stream([(300, 140), (214, 228), (330, 290), (256, 360), (226, 436)], tapering(78)), SUN),
               (stream([(398, 46), (278, 190), (424, 280), (352, 410), (412, 560)], widening(80, 150)), WATER)]
    # 每一層往前一層多蓋一點，交界才不會露出底色
    return ("#07264A", "#0C5A82"), [(band(s, lo - (.04 if lo > -1 else 0), hi), c) for s, colors in streams for c, lo, hi in zip(colors, CUTS, CUTS[1:])]

def small():
    shapes = []
    for points, color in (([(160, 118), (128, 210), (214, 262), (108, 402)], WATER[0]), ([(264, 176), (236, 236), (290, 262), (262, 336)], "#FFCF4D"), ([(376, 104), (336, 200), (398, 280), (376, 412)], WATER[0])):
        s = stream(points, lambda t: 70)
        cap = lambda c: [(c[0] + 35*math.cos(a*math.pi/24), c[1] + 35*math.sin(a*math.pi/24)) for a in range(48)]
        shapes += [(band(s, -1, 1), color), (cap(s[0][0]), color), (cap(s[-1][0]), color)]
    return ("#0B5A8C", "#0B5A8C"), shapes

def svg(art):
    (top, bottom), shapes = art; w = SIZE - 2*INSET
    body = "".join(f'<path fill="{c}" d="M{"L".join(f"{x:.1f} {y:.1f}" for x, y in p)}Z"/>\n' for p, c in shapes)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}">\n<title>川頁</title>\n<defs><linearGradient id="g" x2="0" y2="1"><stop stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient>'
            f'<clipPath id="c"><rect x="{INSET}" y="{INSET}" width="{w}" height="{w}" rx="{RADIUS}"/></clipPath></defs>\n<g clip-path="url(#c)">\n<rect width="{SIZE}" height="{SIZE}" fill="url(#g)"/>\n{body}</g>\n</svg>\n')

def draw(art, n):
    """圖示裁掉底板邊距，讓小圖示用滿整格"""
    (top, bottom), shapes = art; big = max(1024, n*4); k = big / (SIZE - 2*INSET); rgb = lambda h: tuple(int(h[i:i+2], 16) for i in (1, 3, 5))
    im = Image.new("RGB", (1, 256)); im.putdata([tuple(round(a + (b-a)*y/255) for a, b in zip(rgb(top), rgb(bottom))) for y in range(256)])
    im = im.resize((big, big), Image.BILINEAR); d = ImageDraw.Draw(im)
    for p, c in shapes: d.polygon([((x-INSET)*k, (y-INSET)*k) for x, y in p], fill=c)
    mask = Image.new("L", (big, big)); ImageDraw.Draw(mask).rounded_rectangle((0, 0, big-1, big-1), RADIUS*k, fill=255); im.putalpha(mask)
    return im.resize((n, n), Image.LANCZOS)

if __name__ == "__main__":
    sizes = [16, 20, 24, 32, 48, 64, 128, 256]; ims = [draw(small() if s <= 32 else full(), s) for s in sizes]
    (ROOT / "build").mkdir(exist_ok=True)
    ims[-1].save(ROOT / "build/chuanye.ico", sizes=[(s, s) for s in sizes], append_images=ims[:-1])
    for name, art in (("logo", full()), ("logo-small", small())): (ROOT / f"docs/{name}.svg").write_text(svg(art), encoding="utf-8", newline="\n")
