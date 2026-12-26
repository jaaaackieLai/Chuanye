"""移除可拆解的片語（先寫、我再、大概在…）。這類詞條會吃掉組成詞之間的 bigram 統計，使 LM 學不到「先→寫」。
判準：log P(w) - max_split Σ log P(部分) < 門檻，且每個字都用常見讀音。
用法: 01b_prune_vocab.py <counts 前綴> <門檻> <輸出>"""
import collections, math, pathlib, sys
import numpy as np
import lexicon
sys.stdout.reconfigure(encoding="utf-8")
ROOT = pathlib.Path(__file__).resolve().parent.parent
pre, thr, out = sys.argv[1], float(sys.argv[2]), sys.argv[3]
rows = [l.rstrip("\n").split("\t") for l in open(ROOT / "build/vocab.tsv", encoding="utf-8")]
u = np.fromfile(ROOT / (pre + ".uni"), "<f8").reshape(len(rows) + 1, -1)[1:]
occ = np.array([float(r[1]) for r in rows]); c = u / u.sum(0)          # 各語料等權，再加原詞庫詞頻
p = c.mean(1) * .8 + .2 * (occ + .1) / (occ + .1).sum(); lp = dict(zip((r[0] for r in rows), np.log(p)))
# 單字在各詞中的讀音分布，用來認出多音字詞
share = collections.defaultdict(collections.Counter)
for r, q in zip(rows, p):
    a = [x.split("=")[0] for x in r[2].split("|") if x.endswith("=1")] or [r[2].split("|")[0].split("=")[0]]
    for x in a:
        for ch, s in zip(r[0], x.split("-")): share[ch][s.rstrip("˙")] += q / len(a)
extra = {e["word"] for e in lexicon.load()}   # 詞庫的詞一律保留
kept = dropped = 0; ex = []
with open(ROOT / out, "w", encoding="utf-8", newline="\n") as f:
    for (w, o, r) in rows:
        n = len(w); drop = False
        if n > 1 and w not in extra:
            best = [-1e9] * (n + 1); best[0] = 0
            for i in range(n):
                for L in range(1, n - i + 1):
                    if L < n and (q := lp.get(w[i:i + L])) is not None: best[i + L] = max(best[i + L], best[i] + q)
            if lp[w] - best[n] < thr:
                first = r.split("|")[0].split("=")[0].split("-")
                drop = all(share[ch][s.rstrip("˙")] >= .25 * sum(share[ch].values()) for ch, s in zip(w, first))
        if drop: dropped += 1; ex.append((lp[w], w))
        else: kept += 1; f.write(f"{w}\t{o}\t{r}\n")
ex.sort(reverse=True); print("thr", thr, "kept", kept, "dropped", dropped, " ".join(w for _, w in ex[:60]), "...", " ".join(w for _, w in ex[3000:3030]))
