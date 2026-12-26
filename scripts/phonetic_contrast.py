"""從訓練語料取句，讓川頁的中文模型產生同音競爭句。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import subprocess
import sys
import numpy as np
from phonetic import OUT, ROOT, NORMAL, dataset, corpus, vocab
from phonetic_data import SOURCES, WEB, EXTRA

sys.path.insert(0, str(ROOT))
import build


def select_negative(gold, choices):
    key = gold.translate(NORMAL)
    return next((x for x in choices if x.translate(NORMAL) != key and len(x) == len(gold)), None)


def rivals(block):
    text, sounds = zip(*block)
    result = subprocess.run([build.QUICK/"examples/phonetic_rivals.exe", OUT/"small.bin"],
                            input="\n".join(sounds)+"\n", stdout=subprocess.PIPE,
                            encoding="utf8", check=True)
    pairs = []
    for gold, row in zip(text, result.stdout.splitlines(), strict=True):
        alt = select_negative(gold, row.split("\t"))
        if alt:
            pairs.append(gold+"\t"+alt+"\n")
    return pairs


def generate(args):
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_rivals")
    raw = vocab()
    chars = [raw["chars"][i] for i, _ in raw["tokens"]]
    syls = [raw["sounds"][i] for _, i in raw["tokens"]]
    rng = np.random.default_rng(239)
    seen = {item.text for item in dataset("articles")}
    with (OUT/"rivals.tsv").open("w", encoding="utf8") as out, ThreadPoolExecutor(args.jobs) as pool:
        for name, count in zip(SOURCES+WEB+EXTRA[:1], [2, 6, 15, 36, 15, 15, 11], strict=True):
            data = corpus(name)
            # 從標點之後開始。長句包含隨機長度的前綴與中段。
            starts = np.flatnonzero(data[:-17] == 1)+1
            rng.shuffle(starts)
            wanted = args.count*count//100
            n = kept = 0
            for k in range(0, len(starts), 16384):
                block = []
                for i in starts[k:k+16384]:
                    ids = data[i:i+16].tolist()
                    if 1 in ids:
                        del ids[ids.index(1):]
                    if len(ids) < 4:
                        continue
                    if len(ids) > 8 and rng.random() < .4:
                        j = rng.integers(4, len(ids))
                        ids = ids[:j] if rng.random() < .65 else ids[-j:]
                    text = "".join(map(chars.__getitem__, ids))
                    if text in seen:
                        continue
                    seen.add(text)
                    block.append((text, "-".join(map(syls.__getitem__, ids))))
                    if n+len(block) >= wanted:
                        break
                n += len(block)
                for part in pool.map(rivals, [block[j:j+1200] for j in range(0, len(block), 1200)]):
                    out.writelines(part)
                    kept += len(part)
                if n >= wanted:
                    break
            print(name, "sampled", n, "pairs", kept, flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--count", type=int, default=800000)
    p.add_argument("--jobs", type=int, default=5)
    generate(p.parse_args())
