"""用獨立語料與解碼器的同音競爭句微調字級語言模型。"""
import argparse
import math
import time

import numpy as np
import torch
from torch.nn import functional as F
from phonetic import OUT, dataset
from phonetic_contrast import rivals
from phonetic_lm import char_ids, restore


def pair_cost(logits, y):
    # 每兩列為原句和競爭句。兩句長度相同。補齊不計分。
    cost = F.cross_entropy(logits.flatten(0, 1), y.flatten(), ignore_index=0,
                           reduction="none").float().view_as(y)
    return cost.sum(-1).view(-1, 2)


def ranking_loss(logits, y):
    pos, neg = pair_cost(logits, y).unbind(-1)
    # 分數 = 負的總交叉熵。偏好原句，並保留預測下一字的能力。
    count = (y[::2] != 0).sum()
    return F.softplus((pos-neg)*.55).mean() + .32*pos.sum()/count


def encode(lines, cid):
    items = []
    for line in lines:
        a, b = line.rstrip().split("\t")
        if len(a) != len(b) or not 1 <= len(a) <= 24:
            raise ValueError("句對長度錯誤")
        vals = [cid.get(c, 1) for c in a+b]
        if 1 in vals:
            continue
        items.append(vals + [0]*(48-len(vals)))
    # 先依長度分組，在 GPU 訓練時減少補齊。
    arr = np.asarray(items, dtype=np.int16)
    n = (arr != 0).sum(1)//2
    groups = []
    for length in (4, 8, 12, 16, 20, 24):
        part = arr[(n <= length) & (n > length-4)]
        if not len(part):
            continue
        size = (part != 0).sum(1)[:, None]//2
        steps = np.arange(length)[None, :]
        a = part[:, :length]*(steps < size)
        b = np.take_along_axis(part, size+steps, axis=1)*(steps < size)
        groups.append(torch.from_numpy(np.stack([a, b], axis=1)).cuda())
    return groups


def inputs(y):
    return F.pad(y[:, :-1], (1, 0), value=2)


@torch.no_grad()
def evaluate(model, batches):
    parts = []
    for group in batches:
        for pairs in group.split(64):
            y = pairs.flatten(0, 1).long()
            with torch.autocast("cuda", dtype=torch.bfloat16):
                logits = model(inputs(y))
            parts.append(pair_cost(logits, y))
    a, b = torch.cat(parts).unbind(-1)
    return float(F.softplus(.55*(a-b)).mean()), int((a >= b).sum()), len(a)


def train(args):
    assert torch.cuda.is_available()
    torch.manual_seed(912)
    rng = np.random.default_rng(912)
    model, chars, start_step = restore(OUT/args.resume)
    model.cuda()
    print(torch.cuda.get_device_name(), args, "from", start_step)
    cid = char_ids(chars)
    with (OUT/"rivals.tsv").open(encoding="utf8") as f:
        groups = encode(f, cid)
    if args.usage:
        with (OUT/args.usage).open(encoding="utf8") as f:
            practice = encode(f, cid)
        sizes = np.asarray(list(map(len,practice)))
        print("usage", sizes, sizes.sum())
        extra = rng.choice(len(practice), args.steps//args.interval, p=sizes/sizes.sum())
    # 開發集只用來選擇權重，不傳給最佳化器。
    dev = encode(rivals([(s.text, "-".join(s.sounds)) for s in dataset("dev")]), cid)
    sizes = np.array(list(map(len, groups)))
    print("groups", sizes, "total", sizes.sum())
    order = rng.choice(len(groups), args.steps, p=sizes/sizes.sum())
    best = evaluate(model, dev)
    print("dev", 0, best)
    model.save(OUT/(args.name+".pt"), chars, 0)
    optim = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=.05, betas=(.9,.98), fused=True)
    start = time.monotonic()
    for step, g in enumerate(order, 1):
        supervised = args.usage and step % args.interval == 0
        batch = practice[extra[step//args.interval-1]] if supervised else groups[g]
        y = batch[torch.randint(len(batch), (args.batch,), device="cuda")].long().flatten(0, 1)
        optim.param_groups[0]["lr"] = args.lr*min(step/250, 1.)*(.55+.45*math.cos(math.pi*step/args.steps))
        optim.zero_grad(set_to_none=True)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits = model(inputs(y))
        if supervised:
            # 練習片段只比較指定用法。其餘字不作為下一字預測的訓練目標。
            positive, negative = pair_cost(logits, y).unbind(-1)
            loss = .5*F.softplus((positive-negative+5.)*.55).mean()
        else:
            loss = ranking_loss(logits, y)
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.)
        optim.step()
        del logits
        if step % 250 == 0 or step == 1:
            value = float(loss.detach())
            if not math.isfinite(value):
                raise ValueError("loss 非有限值")
            print(f"{step} loss {value:.4f} {time.monotonic()-start:.1f}s")
        if step % 500 == 0 or step == args.steps:
            result = evaluate(model, dev)
            print("dev", step, result)
            if args.usage and step % 2000 == 0:
                model.save(OUT/f"{args.name}-{step}.pt", chars, step)
            if result < best:
                model.save(OUT/(args.name+".pt"), chars, step)
                best = result
                print("saved", step)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--name", default="contrast")
    p.add_argument("--usage", nargs="?", const="usage.tsv", help="混入指定的同音練習檔")
    p.add_argument("--interval", type=int, default=7)
    p.add_argument("--resume", default="context.pt")
    p.add_argument("--batch", type=int, default=96)
    p.add_argument("--lr", type=float, default=.00013)
    p.add_argument("--steps", type=int, default=6000)
    train(p.parse_args())
