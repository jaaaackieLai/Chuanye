"""川頁字級 Transformer 的 INT4 量化與 CYRR 核心格式。

檔案格式（小端）：
  0   "CYRR"、版本、層數、頭數、寬度 d、最長 token 數、詞表大小 V（u32 各一），補 0 到 64
  64  V-4 個 u32：字的碼位，由小到大。編號 0 PAD、1 UNK、2 BOS、3 起依序是這些字、V-1 是標點
      位置向量 f32[最長][d]、最後的 LayerNorm（f32[d] 權重、偏移）
      每層：ln1 權重、偏移，qkv 偏移[3d]，proj 偏移，ln2 權重、偏移，fc1 偏移[4d]，fc2 偏移（f32）
      矩陣：字向量，再來每層的 qkv、proj、fc1、fc2
矩陣把 8 個輸出排在一起，每 32 個輸入一組：f16[8] 縮放，再來 128 bytes。
  一個 byte 放兩個權重（加 8 存成 0～15）。第 m 個 32 bytes 的低 4 位元是輸入 8m～8m+3，高 4 位元是 8m+4～8m+7；
  每 4 bytes 屬於同一個輸出。crates/engine/src/rerank.rs 依這個順序計算。"""
import struct
import numpy as np

MAGIC, VERSION, GROUP, LANES = b"CYRR", 1, 32, 8

def quantize(w):
    """w[輸出][輸入] -> 0～15 的權重與每組的縮放（f16）；縮放取誤差最小的"""
    x = w.reshape(len(w), -1, GROUP); top = np.maximum(np.abs(x).max(-1, keepdims=True), 1e-9)
    best, scale, error = None, None, None
    for r in (1, .92, .85, .78, .7, .62, .55):
        s = np.maximum(top * r / 7, 1e-6).astype(np.float16).astype(np.float32)
        q = np.clip(np.rint(x / s), -8, 7); e = ((q * s - x) ** 2).sum(-1, keepdims=True)
        if best is None: best, scale, error = q, s, e
        else: k = e < error; best = np.where(k, q, best); scale = np.where(k, s, scale); error = np.minimum(e, error)
    return (best + 8).astype(np.uint8), scale[..., 0].astype("<f2")

def pack(w):
    n = -len(w) % LANES; w = np.concatenate([w, np.zeros((n, w.shape[1]), np.float32)])
    q, s = quantize(w); groups = q.shape[1]
    q = q.reshape(-1, LANES, groups, 8, 4).transpose(0, 2, 3, 1, 4)          # 區塊、組、第幾個 4 輸入、輸出、4 輸入
    s = s.reshape(-1, LANES, groups).transpose(0, 2, 1)
    low, high = q[:, :, 0::2], q[:, :, 1::2]
    body = (low | high << 4).reshape(len(q), groups, 128)
    return np.concatenate([np.ascontiguousarray(s).view(np.uint8).reshape(len(q), groups, 16), body], -1).tobytes()

def convert(m):
    layers, heads, d, ctx, vocab = m["shape"]
    order = np.argsort(m["chars"]); rows = np.concatenate([[0, 1, 2], order + 3, [vocab - 1]])
    f = lambda *xs: b"".join(np.asarray(x, "<f4").tobytes() for x in xs)
    out = [struct.pack("<4s6I", MAGIC, VERSION, layers, heads, d, ctx, vocab).ljust(64, b"\0"), m["chars"][order].astype("<u4").tobytes(), f(m["pos"], *m["ln"])]
    out += [f(*l["ln1"], l["qkv"][1], l["proj"][1], *l["ln2"], l["fc1"][1], l["fc2"][1]) for l in m["layers"]]
    out += [pack(m["emb"][rows])] + [pack(l[k][0].T) for l in m["layers"] for k in ("qkv", "proj", "fc1", "fc2")]
    return b"".join(out)
