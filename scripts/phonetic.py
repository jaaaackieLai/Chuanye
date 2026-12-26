"""注音選字實驗的資料格式。"""
import json
from pathlib import Path
import re
from typing import NamedTuple
from model_file import SYLLABLES

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "build/phonetic"
CORPUS = ROOT / "third_party/corpus/phonetic"
BENCH = ROOT / "build/rerank-bench/out"
VALID = set(SYLLABLES)
EQUIV = {ch: group[0] for group in (
    "他她它牠祂 臺台 裏裡 姊姐 佔占 兇凶 喔哦噢 囉嘍咯 妳你祢 週周 唸念 汙污 蹟跡 傑杰 "
    "昇升陞 藉借 菸煙 僱雇 艷豔 游遊 份分 嚐嘗 洩泄 鐘鍾 床牀 啟啓 慾欲 祕秘 贊讚"
).split() for ch in group}
NORMAL = str.maketrans(EQUIV)


def vocab():
    """phonetic_data.py 寫出的字表 build/phonetic/vocab.json。"""
    return json.loads((OUT/"vocab.json").read_text("utf8"))


def corpus(name):
    """phonetic_data.py 寫出的語料，每個 token 一個 little-endian uint16。"""
    import numpy as np
    return np.memmap(OUT/(name+".u16"), dtype="<u2", mode="r")


def metrics(text, prefixes, strict=False):
    """與 tools::kind 採用同樣的異體字與代名詞規則。"""
    if len(prefixes) != len(text) or any(len(p) != i for i, p in enumerate(prefixes, 1)):
        raise ValueError("需要每個音節的選字結果")
    flips = bad = 0
    target = text if strict else text.translate(NORMAL)
    prev = ""
    for p in prefixes:
        new = p if strict else p.translate(NORMAL)
        for i, (a, b) in enumerate(zip(prev, p)):
            if a != b:
                flips += 1
                old = a if strict else EQUIV.get(a, a)
                bad += old == target[i] != new[i]
        prev = p
    return sum(a != b for a, b in zip(new, target)), flips, bad


class Case(NamedTuple):
    text: str
    sounds: list[str]
    before: str


def cases(lines):
    for line in lines:
        if line.startswith("#"):
            continue
        text, reading, *rest = line.rstrip("\r\n").split("\t")
        sounds = reading.replace("-", " ").split()
        if len(rest) > 1 or not text or len(text) != len(sounds) or not VALID.issuperset(sounds):
            raise ValueError(line)
        yield Case(text, sounds, rest[0] if rest else "")


def article_cases(lines):
    """用標點切開文章。假設之前的段落已校正，兩邊都看到相同前文。"""
    for line in lines:
        if line.startswith("#"):
            continue
        text, reading = line.rstrip("\r\n").split("\t")
        sounds = reading.split()
        if len(text) != len(sounds):
            raise ValueError("文章的注音與文字長度不同")
        for span in re.finditer("[一-鿿]+", text):
            r = sounds[span.start():span.end()]
            if not VALID.issuperset(r):
                raise ValueError(r)
            yield Case(span.group(), r, text[:span.start()][-64:])


def dataset(name):
    if name == "articles":
        return list(article_cases((ROOT/"tests/articles/zh.tsv").read_text("utf8").splitlines()))
    path = BENCH / (name + ".tsv")
    if name == "regress":
        path = ROOT / "tests/sentences.tsv"
    # 論壇有一筆「爺爺」標成 ㄧㄝˊ-ㄧㄝ˙。兩個模型都沒有 ㄧㄝ˙。
    return [x for x in cases(path.read_text("utf8").splitlines()) if "ㄧㄝ˙" not in x.sounds]


def exclude(answers):
    """短句比對全文。長句命中任何連續八字即排除。"""
    import ahocorasick
    index = ahocorasick.Automaton()
    for s in answers:
        for i in range(max(1, len(s) - 7)):
            index.add_word(s[i:i + 8], True)
    index.make_automaton()
    return lambda text: next(index.iter(text), None) is not None
