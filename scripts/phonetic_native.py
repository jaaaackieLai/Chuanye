"""用 Editor 評測安裝檔所用的中文模型與重排模型。前後兩版共用相同的計時範圍。"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import numpy as np
from phonetic_baseline import build, collect
from phonetic import ROOT, OUT, dataset


def main(args):
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_baseline")
    files = [ROOT/args.model, ROOT/args.rerank]
    if args.fresh:
        from phonetic import cases
        from phonetic_report import compare
        data = list(cases((ROOT/"tests/phonetic-fresh.tsv").read_text("utf8").splitlines()))
        old, new = collect(data), collect(data, files)
        scores = {rule: compare(data, old, new, strict)
                  for rule, strict in (("standard", False), ("strict", True))}
        print(scores["standard"])
        (OUT/f"{args.tag}-fresh.json").write_text(json.dumps(scores, indent=2), "utf8")
        return
    if args.lexicon:
        from phonetic_lexicon import lexicon, partition, word_cases
        data, keys = word_cases(partition(lexicon.load()))
        summary = {}
        for version, paths in (("reference", ()), ("native", files)):
            rows = collect(data, paths)
            for label in ("all", "holdout", "wrong", "mistyped"):
                hits = [row["seq"][-1] == case.text for row,case,key in zip(rows,data,keys,strict=True)
                        if label == "all" or label in key]
                summary.setdefault(label, dict(n=len(hits)))[version] = sum(hits)
        print(summary)
        (OUT/f"{args.tag}-lexicon.json").write_text(json.dumps(summary, indent=2), "utf8")
        return
    if args.time:
        data = dataset("dev")[:60] + dataset("devsplit")[:60]
        times = dict(reference=[], native=[])
        for i in range(3):
            for tag in (list(times) if i%2 == 0 else reversed(times)):
                rows = collect(data, files if tag == "native" else ())
                times[tag].append([u for row in rows for u in row["us"]])
        for tag, values in times.items():
            print(tag, len(values[0]), "ms p50 p95 p99 mean", np.percentile(values,[50,95,99])/1000, np.mean(values)/1000)
        (OUT/f"{args.tag}-latency.json").write_text(json.dumps(times),"utf8")
        return
    from phonetic_eval import report
    names = args.groups or (["dev","devsplit"] if args.dev else ["own","ctx","regress","articles","split","forum"])
    with ThreadPoolExecutor(args.jobs) as pool:
        for name in names:
            data = dataset(name)
            chunks = [data[i:i+160] for i in range(0,len(data),160)]
            rows = [r for block in pool.map(lambda chunk: collect(chunk,files),chunks) for r in block]
            scores = report(data, rows)
            print(name, len(rows), "correct", scores["correct"], "err flips bad",
                  [scores[k] for k in ("err", "flips", "bad")],
                  "prefix_errors", scores["prefix_errors"], "prefix_chars", scores["prefix_chars"], flush=True)
            (OUT/f"{args.tag}-{name}.json").write_text(json.dumps(rows,ensure_ascii=False),"utf8")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--model", default="build/model.bin")
    p.add_argument("--rerank", default="build/rerank.bin")
    p.add_argument("--tag", default="native")
    p.add_argument("--jobs", type=int, default=4)
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--time", action="store_true")
    mode.add_argument("--dev", action="store_true")
    mode.add_argument("--lexicon", action="store_true")
    mode.add_argument("--fresh", action="store_true", help="評測訓練完成後另外撰寫的句子")
    mode.add_argument("--groups", nargs="+", choices=["dev","devsplit","own","ctx","regress","forum","split","articles"])
    args = p.parse_args()
    if args.tag == "old":
        p.error("請保留舊版評測")
    main(args)
