"""用本輪微調語料以外的完整片段，逐音節比較兩份重排模型。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import ahocorasick
import numpy as np

from phonetic import ROOT, NORMAL, Case, corpus, exclude, vocab
from phonetic_baseline import build, collect
from phonetic_data import EXTRA, SOURCES, WEB
from phonetic_eval import report
from phonetic_report import by_source
from train_stability import held_out


def independent(items, chars, training, chunk=1_000_000):
    """排除在任何訓練語料內連續出現的完整片段。"""
    if not items:
        return []
    index = ahocorasick.Automaton()
    for case in items:
        text = case.text.translate(NORMAL)
        index.add_word(text, text)
    index.make_automaton()
    overlap = max(len(case.text) for case in items) - 1
    table = np.array([c.translate(NORMAL) for c in chars], dtype="<U1")
    table[:2] = "|"
    seen = set()
    for data in training:
        for start in range(0, len(data), chunk):
            # 每個 token 對應一個字。多讀一段，避免漏掉跨區塊的片段。
            text = table[data[start:start+chunk+overlap]].tobytes().decode("utf-32-le")
            seen.update(s for _, s in index.iter(text))
    return [case for case in items if case.text.translate(NORMAL) not in seen]


def phrases(sounds, seed, count):
    raw = vocab()
    chars = [raw["chars"][c] for c, _ in raw["tokens"]]
    readings = [raw["sounds"][s] for _, s in raw["tokens"]]
    data = corpus(EXTRA[0])
    positions = np.flatnonzero(np.isin(readings, sounds)[data])
    np.random.default_rng(seed).shuffle(positions)
    held = held_out([*ROOT.glob("tests/phonetic-*.tsv"), *ROOT.glob("tests/articles/stream-*.tsv")])
    blocked = exclude([s for s in held if len(s) >= 4])
    choices = []
    for i in positions:
        left, right = i, i+1
        while left > 0 and data[left-1] > 1 and i-left < 14:
            left -= 1
        while right < len(data) and data[right] > 1 and right-left <= 14:
            right += 1
        if not 6 <= right-left <= 14:
            continue
        tokens = data[left:right]
        text = "".join(chars[t] for t in tokens)
        normalized = text.translate(NORMAL)
        if normalized in held or blocked(normalized):
            continue
        held.add(normalized)
        choices.append(Case(text, [readings[t] for t in tokens], ""))
        if len(choices) >= count + max(200, count//8):
            break
    filtered = independent(choices, chars, map(corpus, SOURCES + WEB))
    if len(filtered) < count:
        raise ValueError(f"需要 {count} 筆完整片段，只找到 {len(filtered)} 筆")
    return filtered[:count]


def compare(items, old, new, sounds):
    def replay(model):
        def batch(start):
            return collect(items[start:start+64], [ROOT/"build/model.bin", model])
        with ThreadPoolExecutor(2) as pool:
            rows = [r for group in pool.map(batch, range(0, len(items), 64)) for r in group]
        targets = [(i, c, r["seq"]) for case, r in zip(items, rows, strict=True)
                   for i, (c, s) in enumerate(zip(case.text, case.sounds, strict=True)) if s in sounds]
        print(model, report(items, rows), "targets", len(targets),
              "immediate", sum(seq[i][i] == c for i, c, seq in targets),
              "final", sum(seq[-1][i] == c for i, c, seq in targets), flush=True)
        return rows

    print(by_source(items, replay(old), replay(new)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--sounds", nargs="+", default=["ㄎㄜˋ", "ㄏㄨㄚˋ"])
    parser.add_argument("--seed", type=int, default=86152)
    parser.add_argument("--offset", type=int, default=1536)
    parser.add_argument("--count", type=int, default=512)
    parser.add_argument("--exclude-dai", action="store_true", help="排除前一輪 1,536 筆「ㄉㄞˋ」評測片段")
    args = parser.parse_args()
    if args.offset < 0 or args.count <= 0:
        parser.error("offset 需為非負整數，count 需為正整數")
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_baseline")
    data = phrases(args.sounds, args.seed, args.offset + args.count)[args.offset:]
    if args.exclude_dai:
        prior = {d.text.translate(NORMAL) for d in phrases(["ㄉㄞˋ"], 25061, 1536)}
        data = [d for d in data if d.text.translate(NORMAL) not in prior]
    if not data:
        parser.error("排除重複片段後沒有可比較的資料")
    compare(data, args.old, args.new, args.sounds)
