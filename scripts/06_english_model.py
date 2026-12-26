"""英文語料 -> 三連詞統計 -> build/english.bin（英文補字用）
  python scripts/06_english_model.py count   數 1～3 連詞，輸出 build/english.npz
  python scripts/06_english_model.py build   輸出 build/english.bin
  python scripts/06_english_model.py cases   用 english.bin 重算 tests/english_cases.tsv 的補字與信心
模型：P(w|u,v) = c3 + λ3·(c2 + λ2·p1)。c 是扣除折扣後的比例，λ 是剩餘機率。
詞依字母排序，所以同一字首的詞是連續區間。"""
import collections, concurrent.futures as cf, pathlib, re, struct, sys, zlib
import numpy as np
sys.stdout.reconfigure(encoding="utf-8")
ROOT = pathlib.Path(__file__).resolve().parent.parent
CORPUS = ROOT / "third_party/corpus/english"
MAGIC, VERSION = 0x4E45_5A44, 1                              # "DZEN"
VOCAB, MIN2, MIN3, DISCOUNT = 60000, 5, 10, 0.75
UNI_UNIT, UNIT = 2048, 16                                    # 量化的 -log P：單詞 1/2048 nat，其餘 1/16 nat
START, UNKNOWN = 0, 1
MIN_REST = 2                                                 # 只剩 1 個字母時，按 Tab 不會比較省
WORD = r"[a-z]+(?:'[a-z]+)*"
TOKEN = re.compile(rf"{WORD}|[.!?\n]|[^\s,;:\"()\-]+")

# ---------------------------------------------------------------- 語料
def subtitles(path):
    """檔案只取了前 250 MB，所以逐塊解壓縮，不要求結尾完整"""
    d, left = zlib.decompressobj(31), ""
    with open(path, "rb") as f:
        while b := f.read(6 << 20):
            t = left + d.decompress(b).decode("utf8", "ignore"); cut = t.rfind("\n") + 1
            left = t[cut:]; yield t[:cut]

def wikipedia(path):
    import pyarrow.parquet as pq
    for b in pq.ParquetFile(path).iter_batches(60000):
        t = "".join(x if x.strip() and not x.startswith(" =") else "\n" for x in b.column(0).to_pylist())
        t = re.sub(r" @(.)@ ", r"\1", t); t = re.sub(r" ([,.!?;:)])", r"\1", t)       # WikiText 的標點前後有空格
        yield re.sub(r" '(s|t|re|ve|ll|d|m)\b", r"'\1", t).replace("( ", "(")

def tokenize(text):
    ids = {}
    seq = np.fromiter((ids.setdefault(w, len(ids)) for w in TOKEN.findall(text.replace("’", "'").lower())), np.int32)
    return list(ids), np.bincount(seq, minlength=len(ids)), seq

def tally(keys):
    keys.sort(); at = np.flatnonzero(np.r_[True, keys[1:] != keys[:-1]])
    return keys[at], np.diff(np.r_[at, len(keys)]).astype(np.int32)

def count():
    chunks = list(subtitles(CORPUS / "subs.en.gz"))[:-2]     # 最後兩塊留作評測
    chunks += wikipedia(CORPUS / "wiki.en.parquet")
    with cf.ProcessPoolExecutor(8) as ex: parts = list(ex.map(tokenize, chunks))
    del chunks
    total = collections.Counter()
    for v, n, _ in parts:
        for w, x in zip(v, n.tolist()): total[w] += x
    words = [w for w, _ in total.most_common(200000) if re.fullmatch(WORD, w)][:VOCAB]
    words = ["<s>", "<unk>"] + sorted(words); index = {w: i for i, w in enumerate(words)} | dict.fromkeys(".!?\n", START)
    seq = np.concatenate([np.array([index.get(w, UNKNOWN) for w in v], np.int64)[s] for v, _, s in parts]); del parts
    seq = seq[~((seq == START) & (np.r_[1, seq[:-1]] == START))]                      # 連續的句界合併成一個
    b = (seq[:-1] << 16 | seq[1:])[seq[1:] != START]
    t = (seq[:-2] << 32 | seq[1:-1] << 16 | seq[2:])[(seq[1:-1] != START) & (seq[2:] != START)]
    (bk, bc), (tk, tc) = map(tally, (b, t))
    np.savez(ROOT / "build/english.npz", words=np.array(words), uni=np.bincount(seq, minlength=len(words)), bk=bk, bc=bc, tk=tk, tc=tc)
    print(f"{len(seq) / 1e6:.1f} M 詞，二連詞 {len(bk) / 1e6:.1f} M，三連詞 {len(tk) / 1e6:.1f} M")

# ---------------------------------------------------------------- 模型檔
def quantize(p, unit, dtype):
    return np.clip(np.rint(-np.log(p) * unit), 0, np.iinfo(dtype).max).astype(dtype)

def discounted(keys, counts, minimum):
    """(保留的鍵, 折扣後的比例, 各前文的剩餘機率)；分母是刪減前的次數"""
    h = keys >> 16; at = np.flatnonzero(np.r_[True, h[1:] != h[:-1]]); total = np.add.reduceat(counts.astype(float), at)
    keep = counts >= minimum; owner = np.repeat(np.arange(len(at)), np.diff(np.r_[at, len(h)]))[keep]
    c = (counts[keep] - DISCOUNT) / total[owner]
    return keys[keep], c, h[at], 1 - np.bincount(owner, c, len(at))

def build():
    z = np.load(ROOT / "build/english.npz"); words = z["words"].tolist(); V = len(words)
    u = z["uni"].astype(float); u[START] = 0; p1 = (u + .5) / (u + .5).sum()
    bk, b, bh, brest = discounted(z["bk"], z["bc"], MIN2); rest2 = np.ones(V); rest2[bh] = brest
    tk, t, th, trest = discounted(z["tk"], z["tc"], MIN3)
    ctx = np.unique(tk >> 16); ctx_bi = np.searchsorted(bk, ctx)
    assert (bk[ctx_bi] == ctx).all(), "三連詞的前文必須是保留的二連詞"
    text = "".join(words).encode("ascii")
    sections = [
        np.cumsum([0] + [len(w) for w in words]).astype("<u4"), np.frombuffer(text, "u1"), quantize(p1, UNI_UNIT, np.uint16),
        np.searchsorted(bk >> 16, np.arange(V + 1)).astype("<u4"), quantize(rest2, UNIT, np.uint8), (bk & 65535).astype("<u2"), quantize(b, UNIT, np.uint8),
        ctx_bi.astype("<u4"), np.r_[np.searchsorted(tk >> 16, ctx), len(tk)].astype("<u4"), quantize(trest[np.searchsorted(th, ctx)], UNIT, np.uint8), (tk & 65535).astype("<u2"), quantize(t, UNIT, np.uint8)]
    out, offsets = bytearray(32 + 16 * 8), []
    for s in sections:
        out += bytes(-len(out) % 8); offsets.append(len(out)); out += s.tobytes()
    offsets.append(len(out))
    struct.pack_into("<8I", out, 0, MAGIC, VERSION, V, len(bk), len(ctx), len(tk), len(text), 0)
    struct.pack_into(f"<{len(offsets)}Q", out, 32, *offsets)
    (ROOT / "build/english.bin").write_bytes(out)
    print(f"{V} 詞，二連詞 {len(bk)}，三連詞前文 {len(ctx)}，三連詞 {len(tk)}，{len(out) / 1e6:.1f} MB")

# ---------------------------------------------------------------- 讀回模型檔：評測，以及和 Rust 版本對照
class Model:
    def __init__(s, path=ROOT / "build/english.bin"):
        raw = path.read_bytes(); _, _, V, nb, nc, nt, nx, _ = struct.unpack_from("<8I", raw); o = struct.unpack_from("<13Q", raw, 32)
        shape = [("<u4", V + 1), ("u1", nx), ("<u2", V), ("<u4", V + 1), ("u1", V), ("<u2", nb), ("u1", nb), ("<u4", nc), ("<u4", nc + 1), ("u1", nc), ("<u2", nt), ("u1", nt)]
        at, text, uni, s.bi, rest2, s.bw, bp, s.ctx, s.ti, rest3, s.tw, tp = (np.frombuffer(raw, d, n, p) for (d, n), p in zip(shape, o))
        text = text.tobytes().decode(); s.words = [text[a:b] for a, b in zip(at[:-1], at[1:])]; s.index = {w: i for i, w in enumerate(s.words)}; s.sorted = np.array(s.words[2:])
        s.uni = np.exp(-uni.astype(float) / UNI_UNIT); s.rest2, s.bp, s.rest3, s.tp = (np.exp(-x.astype(float) / UNIT) for x in (rest2, bp, rest3, tp)); s.len = np.array([len(w) for w in s.words])
    def distribution(s, u, v):
        i, j = s.bi[v], s.bi[v + 1]; p = s.uni * s.rest2[v]; p[s.bw[i:j]] += s.bp[i:j]
        i, j = s.bi[u], s.bi[u + 1]; k = i + np.searchsorted(s.bw[i:j], v)
        if k < j and s.bw[k] == v and (c := np.searchsorted(s.ctx, k)) < len(s.ctx) and s.ctx[c] == k:
            i, j = s.ti[c], s.ti[c + 1]; p *= s.rest3[c]; p[s.tw[i:j]] += s.tp[i:j]
        return p
    def context(s, text):
        ids = [START if w in ".!?\n" else s.index.get(w, UNKNOWN) for w in TOKEN.findall(text.lower())]
        return ([START, START] + ids)[-2:]
    def best(s, text, prefix):
        """(詞, 信心)；沒有合適的詞時為 (None, 0)"""
        lo, hi = 2 + np.searchsorted(s.sorted, prefix), 2 + np.searchsorted(s.sorted, prefix + "{")
        long = s.len[lo:hi] >= len(prefix) + MIN_REST
        if not long.any(): return None, 0
        p = s.distribution(*s.context(text))[lo:hi]; i = int(np.where(long, p, 0).argmax())
        return s.words[lo + i], p[i] / p.sum()

def cases():
    path = ROOT / "tests/english_cases.tsv"; m = Model(); out = []
    for l in path.read_text(encoding="utf-8").splitlines():
        if l and not l.startswith("#"):
            before = l.split("\t")[0]; text = before.replace("\\n", "\n"); prefix = re.search(r"[A-Za-z']*$", text)[0]
            w, c = m.best(text[:len(text) - len(prefix)], prefix.lower()); l = f"{before}\t{w[len(prefix):] if w else ''}\t{c:.3f}"
        out.append(l)
    path.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n"); print("\n".join(out))

if __name__ == "__main__":
    {"count": count, "build": build, "cases": cases}.get(sys.argv[1] if len(sys.argv) > 1 else "", lambda: sys.exit(__doc__))()
