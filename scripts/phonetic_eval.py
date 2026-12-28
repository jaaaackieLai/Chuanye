"""離線評測直接選字、搭配縮小中文模型的選字。舊版的結果由 phonetic_baseline.py 產生。"""
import argparse
from collections import defaultdict
import json
import os
from concurrent.futures import ThreadPoolExecutor
import subprocess
import sys
import time
import numpy as np
import torch
from phonetic import ROOT, OUT, Case, metrics, dataset
from phonetic_net import load

sys.path.insert(0, str(ROOT))
import build

DEV = ["dev", "devsplit"]
TEST = ["own", "ctx", "regress", "forum", "split"]


def combine(path, sample, configs, context=None, jobs=1, features=False):
    if jobs > 1:
        size = max(1, (len(sample)+jobs-1)//jobs)
        with ThreadPoolExecutor(jobs) as pool:
            parts = list(pool.map(lambda i: combine(path, sample[i:i+size], configs, context, features=features), range(0, len(sample), size)))
        return [[row for part in parts for row in part[i]] for i in range(len(configs))]
    binary = build.QUICK/"examples/phonetic_decode.exe"
    cmd = [binary, path] + [",".join(map(str, params)) for params in configs]
    def fmt(step):
        return " ".join(",".join(f"{c}{lp:.4f}" for c, lp in pos.items()) for pos in step)
    lines = ["\t".join([before, sounds, *map(fmt, steps)]) for before, sounds, steps in sample]
    env = os.environ.copy()
    env.pop("PHONETIC_CONTEXT", None)
    env.pop("PHONETIC_FEATURES", None)
    if features:
        env["PHONETIC_FEATURES"] = "1"
    if context:
        env["PHONETIC_CONTEXT"] = str(context)
    result = subprocess.run(cmd, input="\n".join(lines)+"\n", stdout=subprocess.PIPE, encoding="utf8", check=True, env=env)
    output = [[] for _ in configs]
    rows = result.stdout.splitlines()
    if len(rows) != len(sample)*len(configs):
        raise RuntimeError("輸出筆數不符")
    for i, row in enumerate(rows):
        if features:
            output[i % len(configs)].append([field.split() for field in row.split("\t")])
            continue
        whole, *seq, candidates, times = row.split("\t")
        output[i % len(configs)].append(dict(whole=whole, seq=seq, candidates=candidates.split(","), us=list(map(int, times.split(",")))))
    return output


def build_decoder():
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_decode")


@torch.inference_mode()
def infer(model, items, time_each=False, whole_only=False, particle=None):
    groups = defaultdict(list)
    evidence = [(case.before, "-".join(case.sounds), [None]*len(case.sounds)) for case in items]
    elapsed = [[0.]*len(case.sounds) for case in items]
    table = model.table.tolist()
    chars = model.vocab["chars"]
    for i, case in enumerate(items):
        for n in range(len(case.sounds) if whole_only else 1, len(case.sounds)+1):
            syl, ctx = model.inputs(case.before, case.sounds[:n])
            groups[len(syl)].append((i, n, syl, ctx))
    for group in groups.values():
        step = 1 if time_each else 256
        for k in range(0, len(group), step):
            part = group[k:k+step]
            start = time.perf_counter_ns()
            s = torch.tensor([x[2] for x in part])
            c = torch.tensor([x[3] for x in part])
            logits = model(s, c)
            if particle is not None:
                from phonetic_particle import adjust
                adjust(particle, model, s, logits)
            scores, ids = logits.topk(min(8, logits.size(-1)), dim=-1)
            diff = (scores - scores[:, :, :1]).tolist()
            indices = ids.tolist()
            for (i, n, syl, _), lps, ranks in zip(part, diff, indices):
                evidence[i][2][n-1] = [
                    {chars[table[sound][r]]: lp for lp, r in zip(row, order) if table[sound][r]}
                    for sound, row, order in zip(syl[-n:], lps[-n:], ranks[-n:])]
            if time_each:
                elapsed[i][n-1] = (time.perf_counter_ns()-start)/1000.
    if whole_only:
        evidence = [(before, sounds, steps[-1:]) for before, sounds, steps in evidence]
    return evidence, [v for a in elapsed for v in a]


def direct(evidence, hold):
    for _, _, steps in evidence:
        seq = []
        for i, scores in enumerate(steps):
            text = ""
            for j, options in enumerate(scores):
                best = next(iter(options))
                if j < i:
                    old = seq[-1][j]
                    if i-j >= 4 or options.get(old, -12.) + hold*(i-j-.5) >= 0:
                        best = old
                text += best
            seq.append(text)
        yield dict(whole="".join(next(iter(row)) for row in steps[-1]), seq=seq)


def report(data, rows, strict=False):
    from phonetic import NORMAL
    err = flips = bad = right = whole = fullerr = recall = 0
    prefix_errors = prefix_chars = 0
    for case, r in zip(data, rows, strict=True):
        e, f, b = metrics(case.text, r["seq"], strict)
        err += e
        flips += f
        bad += b
        right += not e
        a, z = case.text, r["whole"]
        if not strict:
            a, z = a.translate(NORMAL), z.translate(NORMAL)
        # 同一個錯字若持續顯示三步就計三次，即使整句完成前已經修正。
        for prefix in r["seq"]:
            visible = prefix if strict else prefix.translate(NORMAL)
            prefix_chars += len(visible)
            prefix_errors += sum(x != y for x, y in zip(visible, a))
        fullerr += sum(x != y for x, y in zip(a, z, strict=True))
        whole += a == z
        recall += any(a == (c if strict else c.translate(NORMAL)) for c in r.get("candidates", []))
    chars = sum(len(x.text) for x in data)
    return dict(n=len(data), chars=chars, whole=whole, whole_err=fullerr, correct=right, err=err,
                prefix_errors=prefix_errors, prefix_chars=prefix_chars,
                flips=flips, bad=bad, sentence_pct=round(100*right/len(data), 3),
                char_pct=round(100*(1-err/chars), 3), oracle=recall if "candidates" in rows[0] else None)


def run(args):
    torch.set_num_threads(1)
    build_decoder()
    model = load(OUT/args.net)
    particle = None
    if args.particle:
        from phonetic_particle import load_particle
        particle = load_particle(OUT/args.particle)
    configs = [tuple(map(float, group.split(","))) for group in args.params]
    context = OUT/args.context if args.context else None
    if args.reading:
        sounds = args.reading.replace("-", " ").split()
        if not sounds or any(s not in model.sid or model.sid[s] < 2 for s in sounds):
            raise ValueError("請使用有效的注音，以空白分隔音節")
        evidence, _ = infer(model, [Case("", sounds, args.before)], particle=particle)
        print("直接選字", next(direct(evidence, args.hold))["seq"][-1])
        for params, rows in zip(configs, combine(OUT/args.lm, evidence, configs, context)):
            print("搭配中文模型", params, " → ".join(rows[0]["seq"]))
        return
    if args.latency:
        data = dataset("dev")[:60] + dataset("devsplit")[:60]
        infer(model, data[:2], True, particle=particle)
        evidence, us = infer(model, data, True, particle=particle)
        rows = combine(OUT/args.lm, evidence, configs, context)[0]
        base = json.loads((OUT/"old-time.json").read_text("utf8"))
        old = [v for r in base for v in r["us"]]
        dec = [v for r in rows for v in r["us"]]
        for name, a in [("old", old), ("direct", us), ("decode", dec), ("combined", np.add(us, dec))]:
            print(name, len(a), "microseconds p50 p95 p99 mean", np.percentile(a,[50,95,99]), np.mean(a))
        return
    for name in (TEST + (["articles"] if args.articles else [])) if args.test else DEV:
        data = dataset(name)
        if args.limit:
            data = data[:args.limit]
        evidence, _ = infer(model, data, particle=particle)
        outputs = {"direct": list(direct(evidence, args.hold))}
        if args.test:
            outputs["old"] = json.loads((OUT/f"old-{name}.json").read_text("utf8"))[:len(data)]
        models = [(args.lm, args.tag)]
        if args.compare:
            models.append(args.compare)
        for lm, tag in models:
            for config, rows in zip(configs, combine(OUT/lm, evidence, configs, context, args.jobs)):
                outputs[str(config)] = rows
            for label, rows in outputs.items():
                print(name, tag, label, report(data, rows), flush=True)
            if args.test:
                (OUT/f"{tag}-{name}.json").write_text(json.dumps(outputs, ensure_ascii=False), "utf8")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--test", action="store_true")
    p.add_argument("--compare", nargs=2, metavar=("MODEL", "TAG"), help="使用相同的注音分數比較另一個中文模型")
    p.add_argument("--articles", action="store_true")
    p.add_argument("--context")
    p.add_argument("--jobs", type=int, default=1)
    p.add_argument("--latency", action="store_true")
    p.add_argument("--reading", help="用空白分開注音，例：ㄍㄨㄥ ㄕˋ")
    p.add_argument("--before", default="")
    p.add_argument("--params", nargs="+", default=["0.55,0,1.4,1,0.95"])
    p.add_argument("--net", default="web.pt")
    p.add_argument("--particle")
    p.add_argument("--lm", default="small.bin")
    p.add_argument("--hold", type=float, default=1.)
    p.add_argument("--limit", type=int)
    p.add_argument("--tag", default="result")
    run(p.parse_args())
