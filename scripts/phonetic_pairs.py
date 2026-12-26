"""用相同的獨立訓練集統計相鄰漢字。只保留頻率足夠的字對。"""
import numpy as np
from phonetic import OUT, corpus, vocab
from phonetic_data import SOURCES, WEB


def build():
    raw = vocab()
    ids = np.array([ord(raw["chars"][c] or "\0") if c > 1 else 0 for c, _ in raw["tokens"]])
    codes, index = np.unique(ids, return_inverse=True)
    index = index.flatten().astype(np.int32)
    n = len(codes)
    counts = np.zeros(n*n, dtype=np.uint32)
    for file in SOURCES + WEB:
        data = corpus(file)
        for i in range(0, len(data), 4_000_000):
            x = index[data[i:i+4_000_001]]
            idx, freq = np.unique(x[:-1]*n + x[1:], return_counts=True)
            counts[idx] += freq.astype(np.uint32)
        print(file, counts.sum(), flush=True)
    counts = counts.reshape(n, n)
    freq = counts.sum(0) + 1.
    total = counts.sum(1) + 1.
    prior = freq / freq.sum()
    # 保留資料稀疏的字頭，常見字頭則刪掉較罕見的字對。
    a, b = np.nonzero(counts >= 5)
    seen = counts[a, b].astype(float) - 1.5
    lam = np.maximum(.02, 1-np.bincount(a, weights=seen, minlength=n)/total)
    prob = seen/total[a] + lam[a]*prior[b]
    arr = np.zeros((65536, 2), dtype="<f4")
    arr[:, 0] = -19
    supported = codes < 65536
    arr[codes[supported], 0] = np.log(prior[supported])
    arr[codes[supported], 1] = np.log(lam[supported])
    with (OUT/"pairs.bin").open("wb") as f:
        arr.tofile(f)
        records = np.rec.fromarrays([codes[a], codes[b], np.log(prob)], formats=["<u2","<u2","<f4"])
        records.tofile(f)
    print(len(a), (OUT/"pairs.bin").stat().st_size)
    # 連續三字的分數只儲存相對於字對的增益。以 48 位元存三個碼位。
    files = [corpus(f) for f in SOURCES + WEB]
    keys = np.empty(sum(len(f)-2 for f in files), dtype=np.uint64)
    at = 0
    for data in files:
        for i in range(0, len(data)-2, 4_000_000):
            x = index[data[i:i+4_000_002]].astype(np.uint64)
            end = at + len(x)-2
            keys[at:end] = x[:-2]<<32 | x[1:-1]<<16 | x[2:]
            at = end
    keys.sort()
    edges = np.r_[0, np.flatnonzero(keys[1:] != keys[:-1])+1, len(keys)]
    hits = np.diff(edges)
    chosen = hits >= 10
    seq, amount = keys[edges[:-1][chosen]], hits[chosen]
    del keys, edges, hits
    x, y, z = seq>>32, (seq>>16)&65535, seq&65535
    pair = np.maximum(counts[y,z].astype(float)-1.5, 0)/total[y] + lam[y]*prior[z]
    ratio = (amount-3.)/(counts[x,y]+10.)/pair
    delta = np.log(.35 + ratio)
    keep = (delta > .45) & (y != 0) & (z != 0)
    k = (codes[x[keep]]<<48) | (codes[y[keep]]<<32) | (codes[z[keep]]<<16)
    q = np.clip(np.rint(delta[keep]*4096), 0, 65535).astype(np.int64)
    (k | q).astype("<u8").tofile(OUT/"triples.bin")
    print("triples", len(k), "bytes", len(k)*8)


if __name__ == "__main__":
    build()
