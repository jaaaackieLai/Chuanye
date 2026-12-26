"""廣義詞庫實驗。先按關聯注音分組，再微調注音模型，最後比較有無預設修正。"""
from hashlib import sha256
from collections import defaultdict
import argparse
import json
import torch
from torch.nn import functional as F
import lexicon
from phonetic import OUT, Case
from phonetic_net import load
from phonetic_eval import build_decoder, combine, infer

PARAMS = (.805, .661, .7, .787, 1.638, 1.614, .5, 1.2)


def partition(words):
    # 相同注音、誤打注音與相同詞形都留在同一組。
    parents = {}
    def key(x):
        parents.setdefault(x, x)
        while parents[x] != x:
            x = parents[x]
        return x
    for item in words:
        for field in ("readings", "mistyped", "wrong", "over"):
            for text in item.get(field, ()):
                a, b = key(item["word"]), key(text)
                parents[max(a,b)] = min(a,b)
    parts = [], []
    for item in words:
        group = key(item["word"])
        value = int(sha256(group.encode()).hexdigest(), 16)
        parts[int(value % 5 == 0)].append(item)
    return parts


def train(items):
    from phonetic_train import data
    torch.manual_seed(149)
    torch.set_num_threads(2)
    net = load(OUT/"web.pt").cuda().train()
    vocab, corpora, lut = data("web.pt")
    assert net.vocab == vocab
    table = net.table.tolist()
    examples = []
    skipped = []
    for item in items:
        word = item["word"]
        if len(word) < 2:
            continue
        for reading in item["readings"]:
            sounds = [net.sid[s] for s in reading.split()]
            try:
                gold = [table[s].index(net.cid[c]) for s, c in zip(sounds, word, strict=True)]
            except (ValueError, KeyError):
                skipped.append(word)
                continue
            examples.append((sounds, gold))
    print("trainable", len(examples), "missing", len(skipped), torch.cuda.get_device_name())
    # 在原始訓練資料的隨機位置插入正確詞，保留一般選字能力。
    width = 16
    assert max(len(x) for x, _ in examples) < width
    ids = torch.tensor([[a+[0]*(width-len(a)), b+[-100]*(width-len(b))] for a,b in examples], device="cuda")
    optim = torch.optim.AdamW(net.parameters(), lr=.00012, fused=True)
    for step in range(1, 401):
        corpus = corpora[(4,2,3,4)[step%4]]
        p = torch.arange(width, device="cuda")[None, :]
        s, _, label = lut[corpus[torch.randint(len(corpus)-width, (192,1), device="cuda")+p].long()].unbind(-1)
        vals = ids[torch.randint(len(ids), (24,), device="cuda")]
        at = (torch.rand(24, 1, device="cuda") * (width+1-(vals[:,0]!=0).sum(1,keepdim=True))).long()
        shifted = (p-at)%width
        ins = vals[:,0].gather(1, shifted)
        s[:24] = torch.where(ins != 0, ins, s[:24])
        label[:24] = torch.where(ins != 0, vals[:,1].gather(1,shifted), label[:24])
        optim.zero_grad(set_to_none=True)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            z = net(s, torch.zeros_like(s))
            loss = F.cross_entropy(z.flatten(0,1), label.flatten())
            loss += .18*F.cross_entropy(z[:24][ins!=0], label[:24][ins!=0])
        loss.backward()
        torch.nn.utils.clip_grad_norm_(net.parameters(), 1.)
        optim.step()
        if step % 100 == 0:
            print(step, float(loss.detach()))
    net.save(OUT/"lexical.pt")


def reduce_presets(parts):
    from phonetic_prune import compact
    rows = json.loads((OUT/"lexical-results.json").read_text("utf8"))
    # 只根據訓練組挑選可省略的項目。保留誤打注音、多音字及全部保留組。
    missed = {r["gold"] for r in rows if r["split"] == "train" and r["lexical-plain"] != r["gold"]}
    keep = {r["word"] for r in parts[1]} | missed
    words = [r for r in lexicon.load() if r["word"] in keep or r.get("mistyped") or len(r["word"]) == 1]
    print("kept", len(words), "wrong", sum("wrong" in r for r in words))
    (OUT/"slim-lexicon.json").write_text(json.dumps(dict(words=words),ensure_ascii=False,indent=2),"utf8")
    d = lexicon.base_dictionary()
    lexicon.apply(words, d)
    src = OUT/"slim-source.bin"
    src.write_bytes(d.model.dump())
    del d
    compact(1200000, 800000, OUT/"slim.bin", src)


def word_cases(parts):
    data, keys = [], []
    for split, words in zip(("train", "holdout"), parts):
        for w in words:
            if len(w["word"]) < 2:
                continue
            for field in ("readings","mistyped"):
                for r in w.get(field, []):
                    kind = "mistyped" if field == "mistyped" else "wrong" if w.get("wrong") else "over" if w.get("over") else "normal"
                    keys.append((split, kind))
                    data.append(Case(w["word"], r.split(), ""))
    return data, keys


def evaluate(parts, slim=False):
    build_decoder()
    torch.set_num_threads(1)
    data, keys = word_cases(parts)
    result = [dict(split=k[0], kind=k[1], gold=d.text, reading=d.sounds) for k,d in zip(keys,data)]
    for model_name in (["lexical"] if slim else ["web", "lexical"]):
        evidence, _ = infer(load(OUT/(model_name+".pt")), data)
        for lm in (["slim"] if slim else ["plain", "small"]):
            tag = model_name+"-"+lm
            rows, = combine(OUT/(lm+".bin"), evidence, [PARAMS], OUT/"contrast.bin", 4)
            counts = defaultdict(lambda: [0,0,0])
            for record, row, key, case in zip(result, rows, keys, data, strict=True):
                record[tag] = row["seq"][-1]
                counts[key][0] += record[tag] == case.text
                counts[key][1] += case.text in row["candidates"]
                counts[key][2] += 1
            print(tag, "exact / in top 16 / total", dict(counts), flush=True)
    dest = "slim-results.json" if slim else "lexical-results.json"
    (OUT/dest).write_text(json.dumps(result, ensure_ascii=False), "utf8")


def audit():
    # 舊版只參與比較。此步驟不改變 slim-lexicon.json 或訓練輸入。
    from phonetic_baseline import collect
    from phonetic_particle import load_particle
    torch.set_num_threads(1)
    build_decoder()
    rows = json.loads((OUT/"lexical-results.json").read_text("utf8"))
    slim = json.loads((OUT/"slim-results.json").read_text("utf8"))
    cases = [Case(r["gold"], r["reading"], "") for r in rows]
    baseline = collect(cases)
    evidence, _ = infer(load(OUT/"lexical.pt"), cases, particle=load_particle(OUT/"particle.pt"))
    for lm in ("small", "slim"):
        results, = combine(OUT/(lm+".bin"), evidence, [PARAMS], OUT/"contrast.bin", 4)
        for r, output in zip(rows, results, strict=True):
            r["particle-"+lm] = output["seq"][-1]
    for r, s, old in zip(rows, slim, baseline, strict=True):
        assert (r["gold"], r["reading"]) == (s["gold"], s["reading"])
        r["lexical-slim"] = s["lexical-slim"]
        r["old"] = old["seq"][-1]
    print("different predictions", sum(r["lexical-slim"] != r["lexical-small"] for r in rows))
    print("different with particle", sum(r["particle-slim"] != r["particle-small"] for r in rows))
    summary = {}
    for label in ["all", "holdout", "wrong", "mistyped", "over", "normal"]:
        chosen = [r for r in rows if label in ("all", r["split"], r["kind"])]
        counts = {k:sum(r["gold"]==r[k] for r in chosen)
                  for k in ("old","web-small","web-plain","lexical-plain","lexical-small","lexical-slim","particle-small","particle-slim")}
        summary[label] = dict(n=len(chosen), **counts)
        print(label, summary[label])
    (OUT/"lexical-summary.json").write_text(json.dumps(summary, indent=2), "utf8")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--eval", action="store_true")
    p.add_argument("--slim", action="store_true")
    p.add_argument("--audit", action="store_true")
    args = p.parse_args()
    parts = partition(lexicon.load())
    print("words train / holdout", *map(len, parts))
    if args.audit:
        audit()
    elif args.slim:
        reduce_presets(parts)
        evaluate(parts, True)
    elif args.eval:
        evaluate(parts)
    else:
        train(parts[0])
