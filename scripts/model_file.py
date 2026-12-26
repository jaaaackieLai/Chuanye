"""讀寫 model.bin（格式見 03_build_model.py 結尾），供套用詞庫時修改詞典；不更動 n-gram。"""
import array, struct
from bpmf import FINALS, INITIALS, MEDIALS, encode, hash_key

TYPES = "QIIffIIHI IHIH".replace(" ", "?")   # 各區段的元素型別；第 9 區是 UTF-32 文字
SYLLABLES = [i + m + f + t for i in ["", *INITIALS] for m in ["", *MEDIALS] for f in ["", *FINALS] if i + m + f for t in ("", "ˊ", "ˇ", "ˋ", "˙")]


class ModelFile:
    def __init__(self, blob: bytes):
        head = struct.unpack_from("<8I", blob); off = struct.unpack_from("<16Q", blob, 32)
        assert head[:2] == (0x315A4431, 2) and off[14] == len(blob), "model.bin 格式不符"
        self.n_bigrams = head[5]
        size = [head[3], head[3] * 2, head[4] * 2, head[2], head[2], head[2] + 1, head[5], head[5], head[2] + 1, head[6], head[5] + 1, head[5]]
        s = []
        for k, t in enumerate(TYPES):
            n = size[k] if k < 12 else s[10][-1]
            if t == "?": s.append(blob[off[9]:off[9] + 4 * n].decode("utf-32-le")); continue
            a = array.array(t); a.frombytes(blob[off[k]:off[k] + n * a.itemsize]); s.append(a)
        keys, slots, entries, self.uni, self.backoff, self.bi_index = s[:6]
        self.rest = {k: s[k] for k in (6, 7, 10, 11, 12, 13)}
        emis = array.array("f", bytes(entries[1::2].tobytes()))
        self.words = [s[9][a:b] for a, b in zip(s[8], s[8][1:])]
        self.ids = {w: i for i, w in enumerate(self.words)}
        # 指紋 -> [[詞 id, log P(讀音|詞)]]
        self.table = {h: [[entries[2 * j], emis[j]] for j in range(slots[2 * i], slots[2 * i] + slots[2 * i + 1])] for i, h in enumerate(keys) if h}

    def entries(self, reading: str) -> list:
        """reading 是以空白分隔的音節"""
        return self.table.setdefault(hash_key([encode(x) for x in reading.split()]), [])

    def add_word(self, word: str, logp: float) -> int:
        i = self.ids[word] = len(self.words)
        self.words.append(word); self.uni.append(logp); self.backoff.append(0.0); self.bi_index.append(self.bi_index[-1])
        return i

    def dump(self) -> bytes:
        table = {h: sorted(v, key=lambda e: -(self.uni[e[0]] + e[1])) for h, v in self.table.items() if v}
        n = 1
        while n < len(table) * 2: n <<= 1
        keys, slots = array.array("Q", bytes(8 * n)), array.array("I", bytes(8 * n))
        ids, emis = [], []
        for h, v in table.items():
            j = h & (n - 1)
            while keys[j]: j = (j + 1) & (n - 1)
            keys[j] = h; slots[2 * j], slots[2 * j + 1] = len(ids), len(v)
            ids += [e[0] for e in v]; emis += [e[1] for e in v]
        entries = array.array("I", bytes(8 * len(ids))); entries[0::2] = array.array("I", ids)
        raw = array.array("I"); raw.frombytes(array.array("f", emis).tobytes()); entries[1::2] = raw
        text = [w.encode("utf-32-le") for w in self.words]; offsets = array.array("I", [0])
        for t in text: offsets.append(offsets[-1] + len(t) // 4)
        s = [keys, slots, entries, self.uni, self.backoff, self.bi_index, self.rest[6], self.rest[7], offsets, b"".join(text), *(self.rest[k] for k in (10, 11, 12, 13))]
        blob, off = bytearray(32 + 8 * 16), []
        for x in s:
            blob += bytes(-len(blob) % 8); off.append(len(blob)); blob += x if isinstance(x, bytes) else x.tobytes()
        off += [len(blob), 0]
        struct.pack_into("<8I16Q", blob, 0, 0x315A4431, 2, len(self.words), n, len(ids), self.n_bigrams, offsets[-1], max(map(len, self.words)), *off)
        return bytes(blob)
