"""小麥注音原始詞庫 -> build/vocab.tsv
欄位: 詞  初始詞頻  讀音1=權重|讀音2=權重...（音節以 - 連接）"""
import collections, pathlib, sys
sys.stdout.reconfigure(encoding="utf-8")
import lexicon
from bpmf import tone_variants
ROOT = pathlib.Path(__file__).resolve().parent.parent
D = ROOT / "third_party/mcbopomofo"
occ = {}
for l in open(D / "phrase.occ", encoding="utf-8"):
    p = l.split()
    if len(p) == 2:
        occ[p[0]] = int(p[1])
read = collections.OrderedDict()
for l in open(D / "BPMFBase.txt", encoding="utf-8"):
    p = l.split()
    if len(p) >= 5 and len(p[0]) == 1:
        read.setdefault(p[0], [])
        if p[1] not in read[p[0]]:
            read[p[0]].append(p[1])
bad = 0
for l in open(D / "BPMFMappings.txt", encoding="utf-8"):
    p = l.split()
    if not p or p[0].startswith("#"):
        continue
    if len(p[0]) != len(p) - 1:
        bad += 1
        continue
    r = "-".join(p[1:])
    read.setdefault(p[0], [])
    if r not in read[p[0]]:
        read[p[0]].append(r)
for e in lexicon.load():
    read.setdefault(e["word"], [])
    read[e["word"]] += [r for r in (x.replace(" ", "-") for x in e["readings"]) if r not in read[e["word"]]]
    occ[e["word"]] = max(occ.get(e["word"], 0), 20)
weight = {}
for w, rs in read.items():
    d = {r: 1.0 for r in rs}
    for r in rs:
        for x, q in tone_variants(w, r.replace("-", " "), lambda ch: read.get(ch, [])).items():
            x = x.replace(" ", "-"); d[x] = max(d.get(x, 0), q)
    weight[w] = d
with open(ROOT / "build/vocab.tsv", "w", encoding="utf-8", newline="\n") as f:
    for w, rs in read.items():
        f.write(f"{w}\t{occ.get(w, 0)}\t{'|'.join(f'{r}={weight[w][r]:g}' for r in weight[w])}\n")
print("words", len(read), "skipped", bad, "multi", sum(len(w) > 1 for w in read))
for w in ("一個", "這個", "我們", "不是", "東西", "桌子"):
    print(w, weight[w])
