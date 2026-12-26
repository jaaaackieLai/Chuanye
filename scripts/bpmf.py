"""注音音節 <-> 整數編碼。必須與 crates/engine/src/bpmf.rs 一致。"""
INITIALS = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙ"      # 1..21, 0 = 無
MEDIALS = "ㄧㄨㄩ"                                              # 1..3
FINALS = "ㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ"                          # 1..13
TONES = {"ˊ": 1, "ˇ": 2, "ˋ": 3, "˙": 4}                        # 0 = 一聲
NI, NM, NF, NT = 22, 4, 14, 5


def encode(s: str) -> int:
    i = m = f = t = 0
    for ch in s:
        if ch in INITIALS:
            i = INITIALS.index(ch) + 1
        elif ch in MEDIALS:
            m = MEDIALS.index(ch) + 1
        elif ch in FINALS:
            f = FINALS.index(ch) + 1
        elif ch in TONES:
            t = TONES[ch]
        else:
            raise ValueError(f"not bopomofo: {s!r}")
    return i + NI * (m + NM * (f + NF * t))


def hash_key(syls) -> int:
    """64-bit 指紋，與 crates/engine/src/model.rs 的 hash_syllables 相同 (FNV-1a + finalizer)。"""
    M = (1 << 64) - 1
    h = 0xCBF29CE484222325
    for s in syls:
        h = ((h ^ (s + 1)) * 0x100000001B3) & M
    h ^= h >> 32
    h = (h * 0xD6E8FEB86659FD93) & M
    h ^= h >> 32
    return h or 1


# ---- 變調讀音：詞庫常只收輕聲或變調其中一種，但使用者兩種都會打 ----
FREE = {("個", "ㄍㄜˋ"), ("個", "ㄍㄜ˙"), ("們", "ㄇㄣ˙"), ("們", "ㄇㄣˊ"), ("子", "ㄗ˙"), ("子", "ㄗˇ")}


def tone_variants(word: str, reading: str, readings_of) -> dict:
    """詞可接受的 {讀音: 權重}，音節以空白分隔；readings_of(字) 回傳單字的所有讀音"""
    if not 1 < len(word) <= 6: return {reading: 1.0}
    base = lambda s: s.rstrip("ˊˇˋ˙")
    combos = {"": 1.0}
    for k, (ch, s) in enumerate(zip(word, reading.split())):
        o = {s: 1.0}
        if ch == "一" and base(s) == "ㄧ": o.update({"ㄧ": 1.0, "ㄧˊ": .3, "ㄧˋ": .3})
        elif ch == "不" and base(s) == "ㄅㄨ": o.update({"ㄅㄨˋ": 1.0, "ㄅㄨˊ": .3})
        elif k:                                                 # 輕聲 <-> 本調；詞首不讀輕聲
            for x in readings_of(ch):
                if x != s and base(x) == base(s) and (s.endswith("˙") or x.endswith("˙")): o[x] = 1.0 if (ch, x) in FREE else .2
        combos = {(a + " " if k else "") + x: p * q for a, p in combos.items() for x, q in o.items()}
        if len(combos) > 12: combos = dict(sorted(combos.items(), key=lambda t: -t[1])[:12])
    return combos
