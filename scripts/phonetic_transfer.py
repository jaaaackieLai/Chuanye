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


def candidates(sounds, seed, limit):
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
        if len(choices) >= limit:
            break
    return choices


def select_rounds(rounds):
    """每輪依抽樣順序取足指定筆數。後面的輪次排除前面選過的片段。"""
    seen = set()
    result = []
    for items, count in rounds:
        block = []
        for item in items:
            key = item.text.translate(NORMAL)
            if key in seen:
                continue
            block.append(item)
            seen.add(key)
            if len(block) == count:
                break
        if len(block) < count:
            raise ValueError(f"需要 {count} 筆完整片段，只找到 {len(block)} 筆")
        result.append(block)
    return result


def phrases(sounds, seed, count):
    raw = vocab()
    chars = [raw["chars"][c] for c, _ in raw["tokens"]]
    choices = candidates(sounds, seed, count + max(200, count//8))
    filtered = independent(choices, chars, map(corpus, SOURCES + WEB))
    return select_rounds([(filtered, count)])[0]


def zai_rounds():
    """重建「ㄗㄞˋ」微調實驗的額外語境，只掃描一次訓練語料。"""
    raw = vocab()
    chars = [raw["chars"][c] for c, _ in raw["tokens"]]
    dai = candidates(["ㄉㄞˋ"], 25061, 1700)
    pair = candidates(["ㄎㄜˋ", "ㄏㄨㄚˋ"], 86152, 1800)
    yi = candidates(["ㄧˋ"], 963123, 1500)
    zai = candidates(["ㄗㄞˋ"], 963123, 1500)
    filtered = independent(dai + pair + yi + zai, chars, map(corpus, SOURCES + WEB))
    eligible = {x.text for x in filtered}
    # 最初兩輪分別抽樣，第三輪起才排除前面各輪的片段。
    first = [[x for x in batch if x.text in eligible][:1536] for batch in (dai, pair)]
    if any(len(batch) < 1536 for batch in first):
        raise ValueError("無法重建前兩輪的評測片段")
    prior = {x.text.translate(NORMAL) for batch in first for x in batch}
    # 先抽取 1,330 句。「ㄗㄞˋ」須排除「ㄧˋ」的全部候選，包含未進入評測的句子。
    pools = select_rounds(([x for x in batch if x.text.translate(NORMAL) not in prior], 1330)
                          for batch in (yi, zai))
    return first + select_rounds(([x for x in batch if x.text in eligible], 1024) for batch in pools)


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
    parser.add_argument("--zai", action="store_true", help="依照「在、再」實驗的固定設定重播兩批各 512 句")
    args = parser.parse_args()
    if args.offset < 0 or args.count <= 0:
        parser.error("offset 需為非負整數，count 需為正整數")
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_baseline")
    if args.zai:
        selected = zai_rounds()[-1]
        for block in (selected[:512], selected[512:]):
            compare(block, args.old, args.new, ["ㄗㄞˋ"])
        raise SystemExit
    data = phrases(args.sounds, args.seed, args.offset + args.count)[args.offset:]
    if args.exclude_dai:
        prior = {d.text.translate(NORMAL) for d in phrases(["ㄉㄞˋ"], 25061, 1536)}
        data = [d for d in data if d.text.translate(NORMAL) not in prior]
    if not data:
        parser.error("排除重複片段後沒有可比較的資料")
    compare(data, args.old, args.new, args.sounds)
