"""單執行緒重播同一組開發句。輪流執行舊版和新版。"""
import argparse
import json
import numpy as np
import torch

from phonetic import OUT, dataset
from phonetic_baseline import collect
from phonetic_eval import build, build_decoder, combine, infer, load


def run(args):
    torch.set_num_threads(1)
    build_decoder()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_baseline")
    data = dataset("dev")[:60] + dataset("devsplit")[:60]
    model = load(OUT/args.net)
    particle = None
    if args.particle:
        from phonetic_particle import load_particle
        particle = load_particle(OUT/args.particle)
    infer(model, data[:3], True, particle=particle)
    params = tuple(map(float, args.params.split(",")))
    times = {"old": [], "combined": [], "direct": [], "decode": []}
    for i in range(args.rounds):
        for k in (("old", "combined") if i % 2 == 0 else ("combined", "old")):
            if k == "old":
                rows = collect(data)
                times[k].append([u for row in rows for u in row["us"]])
            else:
                evidence, direct = infer(model, data, True, particle=particle)
                rows, = combine(OUT/args.lm, evidence, [params], OUT/args.context)
                decode = [u for row in rows for u in row["us"]]
                times[k].append([u+v for u, v in zip(direct, decode, strict=True)])
                times["direct"].append(direct)
                times["decode"].append(decode)
            print(i+1, k, len(times[k][-1]), np.percentile(times[k][-1], [50, 95, 99])/1000, flush=True)
    dest = OUT/(args.tag+"-latency.json")
    dest.write_text(json.dumps(dict(args=vars(args), us=times)), "utf8")
    for k, v in times.items():
        print(k, "ms p50 p95 p99 mean", np.percentile(v, [50,95,99])/1000, np.mean(v)/1000)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--rounds", type=int, default=3)
    p.add_argument("--params", required=True)
    p.add_argument("--tag", default="context-final")
    p.add_argument("--net", default="web.pt")
    p.add_argument("--particle")
    p.add_argument("--context", default="context.bin")
    p.add_argument("--lm", default="small.bin")
    run(p.parse_args())
