"""計數 -> trigram LM + 詞典 -> model-base.bin（build.py 再套用 data/lexicon.json，成為 model.bin）
LM: 插值 absolute discounting，口語與書面語料各自折扣後加權：
  P(w|h) = Σ_d W_d·max(c_d(h,w)-D,0) / c(h) + λ(h)·P(w|h')；剪枝後重新正規化 λ。"""
import argparse, collections, math, pathlib, struct, sys
import numpy as np
sys.path.insert(0, str(pathlib.Path(__file__).parent))
from bpmf import encode, hash_key
sys.stdout.reconfigure(encoding="utf-8")
ROOT = pathlib.Path(__file__).resolve().parent.parent
ap = argparse.ArgumentParser()
ap.add_argument("--out", default="build/model-base.bin")
ap.add_argument("--w-subs", type=float, default=20)
ap.add_argument("--w-web", type=float, default=1)
ap.add_argument("--vocab", default="build/vocab_lm.tsv")
ap.add_argument("--counts", default="build/lm")
ap.add_argument("--discount", type=float, default=0.8)
ap.add_argument("--min-count", type=int, default=2)
ap.add_argument("--prune", type=float, default=2.0, help="c·|log P/P_backoff| 低於此值的 bigram 丟棄")
ap.add_argument("--discount3", type=float, default=0.8)
ap.add_argument("--prune3", type=float, default=6.0)
ap.add_argument("--no-trigram", action="store_true")
ap.add_argument("--w-occ", type=float, default=0.1, help="原詞庫詞頻（台灣用語）相對於語料總量的權重")
ap.add_argument("--unigram-only", action="store_true")
a = ap.parse_args()
words, occ, reads, rw = [""], [0], [[]], [[]]
for l in open(ROOT / a.vocab, encoding="utf-8"):
    w, o, r = l.rstrip("\n").split("\t"); words.append(w); occ.append(int(o)); q = [x.split("=") for x in r.split("|")]; reads.append([x[0] for x in q]); rw.append([float(x[1]) for x in q])
V = len(words); occ = np.array(occ, float)
uni = np.fromfile(ROOT / (a.counts + ".uni"), "<f8").reshape(V, -1)
W = np.array([a.w_subs, 1.0, a.w_web])[:uni.shape[1]]   # 語料順序：字幕、維基、網頁
c1 = uni @ W
# unigram：語料 + 原詞庫詞頻。字幕與維基很少出現台灣日常詞（室友、便當），詞庫詞頻補足這塊
prior = (occ + 0.3) / (occ + 0.3).sum()
mass = a.w_occ * c1[1:].sum()
p1 = c1.copy(); p1[0] = 0
p1 = (p1 + mass * prior * (np.arange(V) > 0)) / (p1.sum() + mass); p1[0] = 1e-12
logp1 = np.log(np.maximum(p1, 1e-12))
bi = np.fromfile(ROOT / (a.counts + ".bi"), "<u4").reshape(-1, 2 + len(W))
raw = bi[:, 2:].sum(1)
bi = bi[(raw >= a.min_count) & (bi[:, 1] != 0)]
if a.unigram_only: bi = bi[:0]
v, w = bi[:, 0].astype(np.int64), bi[:, 1].astype(np.int64)
def disc(raw, D): return np.maximum(raw.astype(float) - D, 0) @ W
cb = bi[:, 2:].astype(float) @ W
cv = np.maximum(c1, 1.0)
base = disc(bi[:, 2:], a.discount) / cv[v]
def interp(base, ctx, n, lower):
    lam = np.clip(1 - np.bincount(ctx, base, n), 1e-4, 1)
    return base + lam[ctx] * lower, lam
p, lam = interp(base, v, V, p1[w])
key = (v << 18) | w                                         # 檔案已依 (v,w) 排序
# ---- trigram：歷史 (u,v) 以其 bigram 的索引表示 ----
if a.no_trigram or a.unigram_only:
    tb = np.zeros(0, np.int64); tw = tb; tp = np.zeros(0); need = np.zeros(len(v), bool)
else:
    tri = np.fromfile(ROOT / (a.counts + ".tri"), "<u4").reshape(-1, 3 + len(W)); tri = tri[tri[:, 2] != 0]
    hk = (tri[:, 0].astype(np.int64) << 18) | tri[:, 1]; lk = (tri[:, 1].astype(np.int64) << 18) | tri[:, 2]
    tb = np.minimum(np.searchsorted(key, hk), len(key) - 1); lo = np.minimum(np.searchsorted(key, lk), len(key) - 1)
    ok = (key[tb] == hk) & (key[lo] == lk); tri, tb, lo = tri[ok], tb[ok], lo[ok]
    tbase = disc(tri[:, 3:], a.discount3) / cb[tb]; tc = tri[:, 3:].astype(float) @ W
    tp, tlam = interp(tbase, tb, len(key), p[lo])
    k3 = tc * np.log(tp / (tlam[tb] * p[lo])) >= a.prune3
    tb, lo, tbase, tw = tb[k3], lo[k3], tbase[k3], tri[k3, 2].astype(np.int64)
    need = np.zeros(len(key), bool); need[tb] = True
keep = (cb * np.log(p / (lam[v] * p1[w])) >= a.prune) | need
v, w, base = v[keep], w[keep], base[keep]
p, lam = interp(base, v, V, p1[w])
if len(tb):
    re_ = np.cumsum(keep) - 1; tb = re_[tb]; lk = np.searchsorted((v << 18) | w, (w[tb] << 18) | tw)
    kk = (v << 18) | w; lk = np.minimum(lk, len(kk) - 1); hit = kk[lk] == ((w[tb] << 18) | tw)
    low = np.where(hit, p[lk], lam[w[tb]] * p1[tw])         # 低階 bigram 已被剪掉時用它的 backoff 值
    tp, tlam = interp(tbase, tb, len(v), low)
else: tlam = np.ones(len(v))
Q = lambda x: np.clip(np.round(-np.log(x) * 2048), 0, 65535).astype("<u2")
idx = np.zeros(V + 1, "<u4"); idx[1:] = np.cumsum(np.bincount(v, minlength=V))
tidx = np.zeros(len(v) + 1, "<u4"); tidx[1:] = np.cumsum(np.bincount(tb, minlength=len(v)))
q = Q(p)
# ---- 讀音發射機率 ----
share = collections.defaultdict(lambda: collections.Counter())
for i in range(1, V):
    if len(words[i]) > 1:
        for r in reads[i]:
            for ch, s in zip(words[i], r.split("-")): share[ch][s] += (c1[i] + 0.1) / len(reads[i])
prim = {}
for k, val in ((1, 1.0), (2, 0.12), (3, 0.04)):
    for l in open(ROOT / f"third_party/mcbopomofo/heterophony{k}.list", encoding="utf-8"):
        t = l.split()
        if len(t) >= 2: prim.setdefault(t[0], {}).setdefault(t[1], val)
def emis(ch, r, rs):
    if len(rs) == 1: return 1.0
    tot = sum(share[ch][x] for x in rs) + 1
    e = (share[ch][r] + 1 / len(rs)) / tot
    if ch in prim:
        # 以主要讀音為底，詞庫分布為輔
        return max(prim[ch].get(r, 0), min(e, 0.3), 5e-4)
    return max(e, 5e-4)
table, prim_read = collections.defaultdict(list), {}
for i in range(1, V):
    rs = reads[i]
    es = [emis(words[i], r, rs) if len(words[i]) == 1 else k for r, k in zip(rs, rw[i])]
    prim_read[words[i]] = "|".join(f"{r}={e:.4g}" for r, e in zip(rs, es))
    for r, e in zip(rs, es):
        table[tuple(encode(s) for s in r.split("-"))].append((logp1[i] + math.log(e), i, math.log(e)))
n = 1
while n < len(table) * 2: n <<= 1
H = np.zeros(n, "<u8"); S = np.zeros((n, 2), "<u4"); ents = []; seen = set()
for key, lst in table.items():
    h = hash_key(key); assert h not in seen; seen.add(h)
    j = h & (n - 1)
    while H[j]: j = (j + 1) & (n - 1)
    lst.sort(reverse=True)
    H[j] = h; S[j] = (len(ents), len(lst)); ents += [(i, e) for _, i, e in lst]
E = np.array(ents, dtype=[("w", "<u4"), ("e", "<f4")])
u32 = [x.encode("utf-32-le") for x in words]
so = np.zeros(V + 1, "<u4"); so[1:] = np.cumsum([len(x) // 4 for x in u32])
sections = [H.tobytes(), S.tobytes(), E.tobytes(), logp1.astype("<f4").tobytes(), np.log(lam).astype("<f4").tobytes(),
            idx.tobytes(), w.astype("<u4").tobytes(), q.tobytes(), so.tobytes(), b"".join(u32),
            tidx.tobytes(), Q(tlam).tobytes(), tw.astype("<u4").tobytes(), Q(tp).tobytes()]
hdr = struct.pack("<8I", 0x315A4431, 2, V, n, len(ents), len(w), int(so[-1]), max(map(len, words)))
off, offs, blob = len(hdr) + 8 * 16, [], b""
for s in sections:
    pad = -len(blob) % 8; blob += b"\0" * pad; offs.append(off + len(blob)); blob += s
offs += [off + len(blob)] + [0] * (15 - len(offs))
open(ROOT / a.out, "wb").write(hdr + struct.pack("<16Q", *offs) + blob)
print(f"{a.out}: V={V} keys={len(table)} entries={len(ents)} bigrams={len(w)} trigrams={len(tw)} size={(off+len(blob))/1e6:.1f}MB")
# ---- 讀音分布表，供產生評測集 ----
with open(ROOT / (a.counts + ".primary.tsv"), "w", encoding="utf-8", newline="\n") as f:
    for i in range(1, V): f.write(f"{words[i]}\t{logp1[i]:.4f}\t{prim_read[words[i]]}\n")
if not (ROOT / "build/annot.tsv").exists():   # 評測標音固定用第一次產生的讀音表，換模型時不跟著變
    (ROOT / "build/annot.tsv").write_bytes((ROOT / (a.counts + ".primary.tsv")).read_bytes())
