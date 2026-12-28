"""在 CUDA 訓練雙向注音選字模型。訓練只讀取 phonetic_data.py 的產物。"""
import argparse
import math
import time
from collections import defaultdict
import numpy as np
import torch
from torch.nn import functional as F
from phonetic import OUT, dataset, corpus, vocab as read_vocab
from phonetic_data import SOURCES, WEB
from phonetic_net import Predictor, load


def data(resume=None):
    raw = read_vocab()
    tokens = raw["tokens"]
    datasets = [corpus(name) for name in SOURCES + (WEB[:1] if resume else [])]
    # 繼續訓練時沿用第一輪的同音字表，以保持分類編號一致。
    counts = sum(np.bincount(a, minlength=len(tokens)) for a in datasets[:len(SOURCES)])
    group = defaultdict(list)
    for i, (cid, sid) in enumerate(tokens):
        group[sid].append(i)
    # 每個音節保留訓練資料中最常見的 32 個字。
    chars = ["", "|"]
    remap = {0: 0, 1: 1}
    rows = []
    lut = np.zeros((len(tokens), 3), dtype=np.int64)
    lut[:, 2] = -100
    for sid in range(len(raw["sounds"])):
        row = []
        for i in sorted(group[sid], key=lambda i: -counts[i])[:32]:
            cid = tokens[i][0]
            if len(row) and counts[i] < 3:
                continue
            if cid not in remap:
                remap[cid] = len(chars)
                chars.append(raw["chars"][cid])
            lut[i] = sid, remap[cid], len(row) if sid > 1 else -100
            row.append(remap[cid])
        rows.append(row)
    print("tokens", counts.sum(), "unrepresented", counts[(lut[:, 2]<0) & (np.arange(len(tokens))>1)].sum())
    vocab = dict(chars=chars, sounds=raw["sounds"], candidates=rows)
    # 讓未收錄的字成為分隔。
    lut[lut[:, 0] == 0, :2] = 1
    arrays = [torch.from_numpy(a.view(np.int16).copy()).cuda() for a in datasets]
    return vocab, arrays, torch.tensor(lut, device="cuda")


@torch.no_grad()
def validate(model, samples):
    errors = correct = chars = 0
    for n, items in samples.items():
        syl, ctx, gold = items
        pred = model.table[syl].gather(-1, model(syl, ctx).argmax(-1, keepdim=True)).squeeze(-1)
        diff = (pred != gold) & (gold != 0)
        errors += diff.sum()
        correct += (~diff.any(-1)).sum()
        chars += (gold != 0).sum()
    return int(errors), int(correct), int(chars)


def validation_data(model):
    groups = defaultdict(list)
    for name in ["dev", "devsplit"]:
        for case in dataset(name):
            s, c = model.inputs(case.before, case.sounds)
            target = [0]*(len(s)-len(case.text)) + [model.cid.get(x, -1) for x in case.text]
            groups[len(s)].append((s, c, target))
    return {n: torch.tensor(g, device="cuda").transpose(0, 1).contiguous() for n,g in groups.items()}


def train(args):
    torch.manual_seed(286)
    if not torch.cuda.is_available():
        raise RuntimeError("需要 CUDA，不會改用 CPU 訓練")
    print(torch.__version__, torch.cuda.get_device_name(), torch.cuda.get_device_capability())
    vocab, corpora, lut = data(args.resume)
    model = load(OUT/args.resume).train() if args.resume else Predictor(vocab, args.width)
    assert model.vocab == vocab
    model.cuda()
    print("parameters", sum(p.numel() for p in model.parameters()), "characters", len(model.cid))
    samples = validation_data(model)
    optim = torch.optim.AdamW(model.parameters(), lr=.002, betas=(.9, .98), fused=True)
    best = None
    start = time.monotonic()
    tokens = 0
    # 不同長度的輸入也讓模型學會處理剛打完一個音節的情況。
    batch = args.batch
    mix = [3, 2, 3, 1, 3, 2, 3, 0, 3, 2, 3, 2, 3, 2, 3, 3, 2]
    if args.resume:
        mix = [4, 5, 3, 2, 4, 5, 1, 3, 4, 5, 0, 2, 3, 4, 5, 2, 3]
    for step in range(1, args.steps + 1):
        n = (24, 24, 16, 24, 32, 16, 24, 8)[step % 8]
        if args.resume and step == 3501:
            second = np.fromfile(OUT/(WEB[1]+".u16"), dtype="<i2")
            corpora.append(torch.from_numpy(second).cuda())
        corpus = corpora[min(len(corpora)-1, mix[step % len(mix)])]
        pos = torch.arange(n, device="cuda")[None, :]
        ix = torch.randint(len(corpus)-n, (batch, 1), device="cuda") + pos
        s, c, label = lut[corpus[ix].long()].unbind(-1)
        left = torch.randint(-n, n-2, (batch, 1), device="cuda") > pos
        syl = s.masked_fill(left, 0)
        ctx = c.masked_fill(~left, 0)
        gold = label.masked_fill(left, -100)
        lr = args.lr * min(1., step/400) * (.15 + .85 * (1 + math.cos(math.pi * step/args.steps)) / 2)
        optim.param_groups[0]["lr"] = lr
        optim.zero_grad(set_to_none=True)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits = model(syl, ctx)
            loss = F.cross_entropy(logits.flatten(0, 1), gold.flatten())
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.)
        optim.step()
        tokens += n * batch
        if step in (1, 50) or step % 250 == 0:
            value = float(loss.detach())
            if not math.isfinite(value):
                raise RuntimeError("loss 非有限值")
            elapsed = time.monotonic() - start
            print(f"step {step} loss {value:.4f} lr {lr:.6f} {elapsed:.1f}s {tokens/elapsed:.0f} tokens/s peak {torch.cuda.max_memory_allocated()/1e6:.0f}MB")
        if step % 1000 == 0 or step == args.steps:
            errors, correct, chars = validate(model, samples)
            print("dev", step, "errors", errors, "chars", chars, "correct sentences", correct)
            if best is None or (errors, -correct) < best:
                best = errors, -correct
                model.save(OUT / (args.name+".pt"))
                print("saved", step, best)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--steps", type=int, default=16000)
    p.add_argument("--batch", type=int, default=384)
    p.add_argument("--width", type=int, default=192)
    p.add_argument("--lr", type=float, default=.0025)
    p.add_argument("--name", default="direct")
    p.add_argument("--resume", help="從第一輪的模型加入網頁語料繼續訓練")
    train(p.parse_args())
