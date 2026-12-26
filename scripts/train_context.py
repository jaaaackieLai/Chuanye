"""在 GPU 從隨機權重訓練川頁的字級語言模型。"""
import argparse
import math
import time
import numpy as np
import torch
from torch.nn import functional as F
from phonetic import OUT, dataset, corpus, vocab
from phonetic_data import SOURCES, WEB
from phonetic_lm import LanguageModel, char_ids, restore


def data(vocab_size, chars=None):
    raw = vocab()
    tok = np.array(raw["tokens"])[:, 0]
    files = [corpus(name) for name in SOURCES+WEB]
    if chars is None:
        count = sum(np.bincount(f, minlength=len(tok)) for f in files)
        freq = np.bincount(tok, weights=count, minlength=len(raw["chars"]))
        freq[:2] = 0
        top = (-freq).argsort()[:vocab_size-4]
        chars = "".join(sorted(raw["chars"][i] for i in top))
    mapping = char_ids(chars)
    mapping["|"] = vocab_size-1
    lut = np.array([mapping.get(c, 1) for c in raw["chars"]], dtype=np.int16)[tok]
    corpora = [torch.from_numpy(lut[f]).cuda() for f in files]
    print("samples", [len(x) for x in corpora])
    return chars, corpora, mapping


def dev_batches(mapping, context):
    # 只讀開發集。不接觸舊版分數與評測組。
    rows = []
    for name in ("dev", "devsplit"):
        for item in dataset(name):
            text = [mapping.get(c, 1) for c in item.text]
            before = [mapping.get(c, 1) for c in item.before]
            ids = [2] + before + text
            labels = [-100]*len(before) + text
            assert len(labels) <= context
            rows.append([ids[:-1]+[0]*(context-len(labels)), labels+[-100]*(context-len(labels))])
    return torch.tensor(rows, device="cuda").split(96)


@torch.no_grad()
def validate(model, batches):
    total = torch.zeros((), device="cuda")
    length = 0
    for batch in batches:
        with torch.autocast("cuda", dtype=torch.bfloat16):
            z = model(batch[:, 0])
        y = batch[:, 1]
        total += F.cross_entropy(z.flatten(0, 1), y.flatten(), reduction="sum")
        length += (y != -100).sum()
    return float(total/length)


def train(args):
    torch.manual_seed(20261225)
    assert torch.cuda.is_available()
    print(torch.__version__, torch.cuda.get_device_name(), args)
    if args.resume:
        model, chars, _ = restore(OUT/args.resume)
        assert model.config == (args.width, args.layers, args.vocab, args.length)
    else:
        model, chars = LanguageModel(args.width, args.layers, args.vocab, args.length), None
    model.cuda()
    chars, corpora, mapping = data(args.vocab, chars)
    dev = dev_batches(mapping, args.length)
    print("parameters", sum(p.numel() for p in model.parameters()))
    optim = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=.08, betas=(.9,.97), fused=True)
    # 網頁與論壇長文提供前文。字幕與短對話提高口語比例。
    mix = [4, 3, 2, 5, 3, 1, 4, 2, 3, 0, 5, 2, 3, 4, 1, 2, 5, 3, 0, 2, 3, 5, 4]
    best = float("inf")
    n = args.length
    pos = torch.arange(n + 1, device="cuda")[None]
    start = time.monotonic()
    for step in range(1, args.steps+1):
        corpus = corpora[mix[step % len(mix)]]
        first = torch.randint(len(corpus)-n-1, (args.batch, 1), device="cuda")
        seq = corpus[first+pos].long()
        # 部分短句另起一段。其餘保留分隔記號與前文。
        seq[:, 0] = 2
        x, y = seq[:, :-1], seq[:, 1:].contiguous()
        frac = max(0., (step/args.steps-.15)/.85)
        lr = args.lr*min(step/args.warmup, 1.)*(.12+.88*math.cos(math.pi*.5*frac)**2)
        optim.param_groups[0]["lr"] = lr
        optim.zero_grad(set_to_none=True)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits = model(x)
        # 逐字計算交叉熵，最後以 FP32 取平均。
        loss = F.cross_entropy(logits.flatten(0,1), y.flatten(), reduction="none").float().mean()
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.)
        optim.step()
        del logits
        if step in (1, 25, 100) or step % 250 == 0:
            value = float(loss.detach())
            if not math.isfinite(value):
                raise ValueError("loss 非有限值")
            elapsed = time.monotonic()-start
            print(f"{step} loss {value:.4f} lr {lr:.6f} {elapsed:.1f}s {step*args.batch*n/elapsed:.0f} tok/s peak {torch.cuda.max_memory_allocated()/1e6:.0f} MB")
        if step % 2000 == 0 or step == args.steps:
            val = validate(model, dev)
            print("dev NLL", step, val)
            if val < best:
                model.save(OUT/(args.name+".pt"), chars, step)
                best = val
                print("saved", step)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--width", type=int, default=320)
    p.add_argument("--vocab", type=int, default=8192)
    p.add_argument("--layers", type=int, default=6)
    p.add_argument("--length", type=int, default=32)
    p.add_argument("--batch", type=int, default=96)
    p.add_argument("--steps", type=int, default=40000)
    p.add_argument("--lr", type=float, default=.0013)
    p.add_argument("--warmup", type=int, default=600)
    p.add_argument("--name", default="context")
    p.add_argument("--resume")
    train(p.parse_args())
