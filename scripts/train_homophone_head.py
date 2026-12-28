"""固定注音模型的編碼器，分別學習同音字的量化字向量。"""
import argparse
import math
from copy import deepcopy

import numpy as np
import torch
from torch.nn import functional as F

from phonetic import NORMAL, OUT, ROOT, corpus, exclude, vocab
from phonetic_data import SOURCES, WEB
from phonetic_net import load
from train_stability import held_out

# 固定探索時的抽樣順序，重跑時只保留選用的音節。
SOUNDS = "ㄗㄞˋ ㄧˇ ㄒㄧㄣ ㄗㄨㄛˋ ㄒㄧㄤˋ ㄗㄨˇ ㄧㄡˇ ㄍㄨㄥ ㄉㄞˋ ㄅㄢˇ ㄏㄨㄛˋ ㄓ ㄇㄧㄥˊ ㄧㄡˊ ㄘㄞˊ ㄌㄧˇ ㄐㄧㄣˋ ㄕˊ ㄒㄧㄝˇ ㄐㄧ ㄕˋ ㄨˇ ㄧˋ".split()


def sample(model):
    raw = vocab()
    if raw["sounds"] != model.vocab["sounds"]:
        raise ValueError("音節編號不同")
    labels = []
    for char, sound in raw["tokens"]:
        i = model.cid.get(raw["chars"][char], 1)
        row = model.vocab["candidates"][sound]
        labels.append((sound, i, row.index(i)) if sound >= 2 and i >= 2 and i in row else (1, 1, -100))
    keep = np.isin([s for s, _, _ in labels], [model.sid[s] for s in SOUNDS])
    chars = np.array([raw["chars"][c] for c, _ in raw["tokens"]])
    reserved = held_out([*ROOT.glob("tests/phonetic-*.tsv"), *ROOT.glob("tests/articles/stream-*.tsv")])
    blocked = exclude([s for s in reserved if len(s) >= 4])
    pools = {w: [] for w in (5, 8, 11, 14)}
    # 各檔案前五分之一供驗證。排除兩區內重複的完整片段。
    for validation, seed in [(True, 719143), (False, 592092)]:
        rng = np.random.default_rng(seed)
        seen = set()
        for source in WEB + [SOURCES[i] for i in (2, 1, 3, 0)]:
            a = corpus(source)
            boundary = len(a)//5
            a = a[:boundary] if validation else a[boundary:]
            start = rng.integers(0, max(1, len(a)-18_000_000))
            a = a[start:start+18_000_000]
            for width, pool in pools.items():
                n = (len(a)-1)//width
                chunks = a[:width*n].reshape(n, width)
                idx = np.flatnonzero((chunks.min(axis=1) > 1) & keep[chunks].any(axis=1))
                rng.shuffle(idx)
                count = 0
                for row in chunks[idx[:25000]]:
                    text = "".join(chars[row]).translate(NORMAL)
                    if text in seen or text in reserved or blocked(text):
                        continue
                    seen.add(text)
                    if not validation:
                        pool.append(row.copy())
                    count += 1
                    if count == 12500:
                        break
        print("validation" if validation else "training", len(seen))
        reserved.update(seen)
    table = torch.tensor(labels, device="cuda")
    return [table[torch.tensor(np.array(rows, dtype="int64"), device="cuda")] for rows in pools.values()]


@torch.no_grad()
def features(model, pools, sounds):
    torch.manual_seed(592092)
    data = {s: [] for s in sounds}
    for pool in pools:
        width = pool.size(1)
        for batch in pool.split(1024):
            s, c, y = batch.unbind(-1)
            pos = torch.arange(width, device="cuda")[None, :]
            left = pos < torch.randint(-width, width, (len(batch), 1), device="cuda")
            x = s.masked_fill(left, 0)
            # 前文只用國字。組字區只用注音。
            with torch.autocast("cuda", dtype=torch.bfloat16):
                ctx = model.context(model.char(c.masked_fill(~left, 0)))
                h = model.output(model.encoder(ctx + model.sound(x).to(ctx.dtype))).float()
            for sound, rows in data.items():
                mask = (x == model.sid[sound]) & (y >= 0)
                rows.append((h[mask], y[mask], pos.expand_as(x)[mask] == width-1))
    return {s: tuple(torch.cat(a) for a in zip(*rows, strict=True)) for s, rows in data.items()}


def tune(model, features, sound, chars, seed, penalty):
    h, y, last = features
    table = model.table[model.sid[sound]]
    ids = torch.tensor([model.cid[c] for c in chars], device="cuda")
    active = torch.isin(table, ids)
    if active.sum().item() != len(chars):
        raise ValueError(f"{sound} 的同音字表缺少指定字")
    old = model.char.weight[table].detach()
    delta = torch.zeros_like(old, requires_grad=True)
    opt = torch.optim.AdamW([delta], lr=.001, betas=(.9, .98), weight_decay=0., fused=True)
    torch.manual_seed(seed)
    group = SOUNDS.index(sound)
    for step in range(180):
        # 每組獨立算損失，保留探索時同一批次的隨機數。
        select = (torch.rand(len(SOUNDS), 128, device="cuda")[group]*len(h)).long()
        hidden, target = h[select], y[select]
        weight = (1. + 2.*last[select].float()) * active[target]
        opt.zero_grad(set_to_none=True)
        opt.param_groups[0]["lr"] = .001 * (.55 + .45*math.cos(math.pi*step/180))
        w = old + delta * active[:, None]
        # 封裝時每個字向量各用一個 INT8 比例。反向傳播略過取整。
        scale = w.detach().abs().amax(-1, keepdim=True).clamp_min(1e-8)/127
        quant = w + ((w/scale).round().clamp(-127, 127)*scale-w).detach()
        z = (hidden @ quant.T).masked_fill(table == 0, -10000.)
        base = (hidden @ old.T).masked_fill(table == 0, -10000.)
        ce = F.cross_entropy(z, target, reduction="none")
        kl = F.kl_div(z.log_softmax(-1), base.softmax(-1), reduction="batchmean")
        loss = (ce*weight).sum()/weight.sum().clamp_min(1) + penalty*kl
        loss.backward()
        opt.step()
    return table[active], (old + delta.detach())[active]


def train(with_zai):
    torch.set_num_threads(2)
    teacher = load(OUT/"sound-extended.pt").requires_grad_(False).cuda()
    configs = [("ㄉㄞˋ", "帶戴貸代", 88517, .8)]
    if with_zai:
        configs.append(("ㄗㄞˋ", "再在", 89409, 1.5))
    data = features(teacher, sample(teacher), [s for s, *_ in configs])
    model = deepcopy(teacher)
    for sound, *args in configs:
        ids, vectors = tune(teacher, data[sound], sound, *args)
        model.char.weight[ids] = vectors
        print(sound, len(data[sound][0]), len(ids))
        model.save(OUT/("head-dai.pt" if sound == "ㄉㄞˋ" else "head-zaidai.pt"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--with-zai", action="store_true")
    train(parser.parse_args().with_zai)
