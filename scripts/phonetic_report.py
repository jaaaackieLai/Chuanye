"""讀取離線評測記錄，逐組比較兩個模型。"""
import argparse
import json
import math
from phonetic import OUT, NORMAL, dataset
from phonetic_eval import TEST, report


def by_source(cases, old, new):
    """同一原文的整句和分段輸入先合計差值，再各算一次改善或退步。"""
    keys = ("err", "bad", "prefix_errors")
    changes = {}
    for item, a, b in zip(cases, old, new, strict=True):
        source = (item.before + item.text).translate(NORMAL)
        delta = changes.setdefault(source, dict.fromkeys(keys, 0))
        left, right = report([item], [a]), report([item], [b])
        for key in keys:
            delta[key] += right[key] - left[key]
    result = dict(sources=len(changes))
    for key in keys:
        values = [row[key] for row in changes.values()]
        result[key] = dict(better=sum(v < 0 for v in values), worse=sum(v > 0 for v in values),
                           tied=values.count(0))
    return result


def compare(cases, old, new, strict):
    def clean(x):
        return x if strict else x.translate(NORMAL)
    win = loss = absent = late = 0
    for item, a, b in zip(cases, old, new, strict=True):
        text = clean(item.text)
        x, y = (clean(r["seq"][-1]) == text for r in (a, b))
        win += y and not x
        loss += x and not y
        if not y:
            late += clean(b["whole"]) == text
            absent += "candidates" in b and all(clean(c) != text for c in b["candidates"])
    if not all("candidates" in row for row in new):
        absent = None
    n = win+loss
    p = min(1., 2*sum(math.comb(n, i) for i in range(min(win, loss)+1))/(2**n))
    return dict(old=report(cases, old, strict), new=report(cases, new, strict), wins=win, losses=loss,
                late=late, absent=absent, paired_p=p)


def summary(args):
    totals = {}
    combined = []
    for name in TEST+["articles"]:
        data = dataset(name)
        output = json.loads((OUT/f"{args.tag}-{name}.json").read_text("utf8"))
        if isinstance(output, list):
            old = json.loads((OUT/f"old-{name}.json").read_text("utf8"))
            new = output
        else:
            old = output["old"]
            key, = [k for k in output if k not in ("old", "direct")]
            new = output[key]
        combined.extend(zip(data, old, new, strict=True))
        for long in ([False, True] if name == "articles" else [False]):
            label = "articles8" if long else name
            rows = [r for r in zip(data, old, new, strict=True) if not long or len(r[0].text) >= 8]
            scores = {rule: compare(*zip(*rows), strict) for rule, strict in (("standard", False), ("strict", True))}
            totals[label] = scores
            r = scores["standard"]
            a, b = r["old"], r["new"]
            print(label, a["n"], *(f"{k} {a[k]}/{b[k]}" for k in ("whole","correct","err","bad","flips","prefix_errors")),
                  "prefix_chars", a["prefix_chars"],
                  "win/loss", r["wins"], r["losses"], "p", round(r["paired_p"], 5),
                  "absent/late", r["absent"], r["late"], "oracle", b["oracle"],
                  "strict", *(scores["strict"][k]["correct"] for k in ("old","new")))
    grouped = by_source(*zip(*combined))
    print("by_source", grouped)
    (OUT/f"{args.tag}-sources.json").write_text(json.dumps(grouped, indent=2), "utf8")
    (OUT/f"{args.tag}-summary.json").write_text(json.dumps(totals, indent=2), "utf8")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("tag")
    summary(p.parse_args())
