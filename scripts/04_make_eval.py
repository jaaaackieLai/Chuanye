"""held-out 文字 -> build/eval.<split>.<dom>.tsv：文字<TAB>音節-音節。斷詞後依 P(讀音|詞) 抽樣讀音，模擬不同人的打法。"""
import pathlib, random
ROOT = pathlib.Path(__file__).resolve().parent.parent
T = {}
for l in open(ROOT / "build/annot.tsv", encoding="utf-8"):
    w, p, r = l.rstrip("\n").split("\t"); q = [x.split("=") for x in r.split("|")]; T[w] = (float(p), [x[0] for x in q], [float(x[1]) for x in q])
rng = random.Random(1)
def pick(w): return rng.choices(T[w][1], T[w][2])[0]
def seg(s):
    n = len(s); best = [-1e9] * (n + 1); bk = [0] * (n + 1); best[0] = 0
    for i in range(n):
        for L in range(1, min(10, n - i) + 1):
            t = T.get(s[i:i+L])
            if t and best[i] + t[0] > best[i+L]: best[i+L] = best[i] + t[0]; bk[i+L] = L
    if best[n] < -1e8: return None
    o = []
    while n: o.append(pick(s[n-bk[n]:n])); n -= bk[n]
    return "-".join(reversed(o))
if __name__ == "__main__":
    for split in ("dev", "test"):
        for dom, N in (("subs", 4000), ("wiki", 3000)):
            L = sorted({x.strip() for x in open(ROOT / f"build/{dom}.{split}.txt", encoding="utf-8") if 4 <= len(x.strip()) <= 30})
            random.Random(7).shuffle(L)
            with open(ROOT / f"build/eval.{split}.{dom}.tsv", "w", encoding="utf-8", newline="\n") as f:
                for s in L[:N]:
                    r = seg(s)
                    if r: f.write(f"{s}\t{r}\n")
