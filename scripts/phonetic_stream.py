"""用正式 Editor 重播連續音節、標點與句末送出。每步等重排完成。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess

from phonetic import ROOT, metrics
from phonetic_baseline import build

PUNCT = "，。！？、"


def collect(path, files, legacy, jobs):
    items = []
    for row in path.read_text("utf8").splitlines():
        if not row or row.startswith("#"):
            continue
        text, keys = row.split("\t")
        if not text or len(text) != len(keys.split()):
            raise ValueError(row)
        items.append((text, keys))

    def chunk(rows):
        cmd = [build.QUICK/"examples/phonetic_stream.exe", *files]
        if legacy:
            cmd.append("--legacy")
        output = subprocess.run(cmd, input="".join(keys+"\n" for _, keys in rows), encoding="utf8",
                                stdout=subprocess.PIPE, check=True)
        return [line.split("\t") for line in output.stdout.splitlines()]

    with ThreadPoolExecutor(jobs) as pool:
        batches = [items[i:i+5] for i in range(0, len(items), 5)]
        seqs = [seq for batch in pool.map(chunk, batches) for seq in batch]
    results = []
    for (text, _), seq in zip(items, seqs, strict=True):
        if any(c != d and (c in PUNCT or d in PUNCT) for c, d in zip(text, seq[-1], strict=True)):
            raise ValueError("標點位置不符")
        wrong, flips, bad = metrics(text, seq)
        strict = metrics(text, seq, strict=True)[0]
        results.append(dict(text=text, seq=seq, chars=sum(c not in PUNCT for c in text),
                            wrong=wrong, strict=strict, flips=flips, bad=bad))
    return results


def main(args):
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_stream")
    folder = ROOT/"build/phonetic/reference" if args.legacy else ROOT/"build"
    files = [folder/"model.bin", folder/"rerank.bin"]
    args.out.mkdir(parents=True, exist_ok=True)
    for path in args.inputs:
        rows = collect(path, files, args.legacy, args.jobs)
        name = ("legacy-" if args.legacy else "native-") + path.stem
        (args.out/(name+".json")).write_text(json.dumps(rows, ensure_ascii=False), "utf8")
        print(name, len(rows), {k: sum(r[k] for r in rows) for k in ("chars", "wrong", "bad", "strict")}, flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("inputs", type=Path, nargs="+")
    p.add_argument("--legacy", action="store_true", help="會意對照。仍使用與川頁相同的標點保護。")
    p.add_argument("--out", type=Path, default=ROOT/"logs/stream")
    p.add_argument("--jobs", type=int, default=4)
    main(p.parse_args())
