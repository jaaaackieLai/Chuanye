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
PAIRED_SOUNDS = (
    "ㄒㄧㄥˊ ㄑㄧㄥ ㄔㄤˊ ㄊㄧˊ ㄑㄧˊ ㄗˋ ㄌㄧˋ ㄐㄧˋ ㄧㄥ ㄏㄨㄟˋ ㄉㄠˋ ㄅㄧˋ ㄓˋ ㄒㄧㄢˋ ㄋㄟˋ ㄗㄨㄥ "
    "ㄅㄨˋ ㄊㄨˊ ㄍㄨㄢ ㄐㄧㄥ ㄐㄧㄥˋ ㄒㄧㄤ ㄉㄧˋ ㄐㄧㄢ ㄎㄜˋ ㄓˊ ㄨㄟˋ ㄈㄨˋ ㄔㄥˊ ㄌㄧㄡˊ ㄒㄩ ㄐㄧㄝˊ "
    "ㄐㄩˋ ㄌㄧㄢˊ ㄐㄧㄚ ㄕ ㄐㄧˊ ㄍㄜ ㄅㄧㄠ ㄔㄨㄥˊ ㄓㄥˋ ㄑㄧㄢ ㄇㄟˇ ㄐㄧㄝ ㄉㄧㄢˋ ㄐㄧㄠ ㄒㄧ ㄏㄨㄚˋ "
    "ㄐㄧㄢˋ ㄕㄡˋ ㄧㄢˊ ㄌㄨˋ ㄕㄥ ㄉㄨˋ ㄧㄤˊ ㄙ ㄓㄨˋ ㄔㄨㄢˊ"
).split()


def sample(model, sounds, training_seed):
    raw = vocab()
    if raw["sounds"] != model.vocab["sounds"]:
        raise ValueError("音節編號不同")
    labels = []
    for char, sound in raw["tokens"]:
        i = model.cid.get(raw["chars"][char], 1)
        row = model.vocab["candidates"][sound]
        labels.append((sound, i, row.index(i)) if sound >= 2 and i >= 2 and i in row else (1, 1, -100))
    keep = np.isin([s for s, _, _ in labels], [model.sid[s] for s in sounds])
    chars = np.array([raw["chars"][c] for c, _ in raw["tokens"]])
    reserved = held_out([*ROOT.glob("tests/phonetic-*.tsv"), *ROOT.glob("tests/articles/stream-*.tsv")])
    blocked = exclude([s for s in reserved if len(s) >= 4])
    pools = {w: [] for w in (5, 8, 11, 14)}
    # 各檔案前五分之一供驗證。排除兩區內重複的完整片段。
    for validation, seed in [(True, 719143), (False, training_seed)]:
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
def features(model, pools, sounds, seed, paired):
    def encode(syllables, before):
        ctx = model.context(model.char(before))
        return model.output(model.encoder(ctx + model.sound(syllables).to(ctx.dtype))).float()

    torch.manual_seed(seed)
    data = {s: [] for s in sounds}
    for pool in pools:
        width = pool.size(1)
        for batch in pool.split(1024):
            s, c, y = batch.unbind(-1)
            pos = torch.arange(width, device="cuda")[None, :]
            left = pos < torch.randint(-width, width, (len(batch), 1), device="cuda")
            x = s.masked_fill(left, 0)
            # 前文只用國字。組字區只用注音。
            before = c.masked_fill(~left, 0)
            with torch.autocast("cuda", dtype=torch.bfloat16):
                if paired:
                    prev = F.pad(encode(x[:, :-1], before[:, :-1]), (0, 0, 0, 1))
                h = encode(x, before)
            for sound, rows in data.items():
                mask = (x == model.sid[sound]) & (y >= 0)
                row = (h[mask], y[mask], pos.expand_as(x)[mask] == width-1)
                rows.append((*row, prev[mask]) if paired else row)
    return {s: tuple(torch.cat(a) for a in zip(*rows, strict=True)) for s, rows in data.items()}


def paired_loss(z, base, prev_z, prev_base, target, last, active, *, boost=.5, keep=1., penalty=4.):
    # 前一步還沒有最後一個音節。它不參與前一步的損失。
    correct = (prev_base.argmax(-1) == target) & ~last
    now_right = base.argmax(-1) == target
    was = prev_base.softmax(-1).gather(1, target[:, None]).squeeze(1)
    now = base.softmax(-1).gather(1, target[:, None]).squeeze(1)
    # 原模型前一步選對，但多輸入一個音節後降低正解分數時，加重這筆損失。
    weight = (1. + boost*last.float()) * (.5 + .5*active)
    weight *= 1. + 8.*correct*(was-now).clamp_min(0)
    ce = F.cross_entropy(z, target, reduction="none")
    prev_ce = F.cross_entropy(prev_z, target, reduction="none")
    kl = F.kl_div(z.log_softmax(-1), base.softmax(-1), reduction="none").sum(-1)
    prev_kl = F.kl_div(prev_z.log_softmax(-1), prev_base.softmax(-1), reduction="none").sum(-1)
    preserve = (correct*prev_ce + now_right*ce)*.5
    dist = (kl + .5*prev_kl*(~last) + .125*keep*preserve) * (1. + keep*(now_right & last))
    return (ce*weight).sum()/weight.sum().clamp_min(1) + penalty*dist.mean()


def quantized_rows(w):
    """模擬封裝時逐列量化到 INT8。反向傳播略過取整。"""
    rows = w.detach()
    peak = rows.abs().amax(-1, keepdim=True).clamp_min(1e-8)
    # CUDA 的單精度常數除法可能先取倒數。只對每列的峰值用雙精度除法，
    # 再轉回封裝程式使用的 float32，避免半格處的量化值相差 1。
    scale = (peak.double()/127).float()
    quant = (rows/scale).round().clamp(-127, 127)*scale
    return quant + (w - rows)


def tune(model, features, sound, chars, seed, penalty=None, *, hard_sounds=None):
    h, y, last, *previous = features
    sounds, steps, rate = (PAIRED_SOUNDS, 340, .00075) if previous else (SOUNDS, 180, .001)
    if hard_sounds:
        sounds, steps, rate = hard_sounds, 160, .0005
    table = model.table[model.sid[sound]]
    ids = torch.tensor([model.cid[c] for c in chars], device="cuda")
    active = torch.isin(table, ids)
    if active.sum().item() != len(chars):
        raise ValueError(f"{sound} 的同音字表缺少指定字")
    old = model.char.weight[table].detach()
    loss_args = {}
    if hard_sounds:
        # 額外抽樣原本改壞的字與預測不確定的字。
        now = (h @ old.T).masked_fill(table == 0, -10000.)
        prev = (previous[0] @ old.T).masked_fill(table == 0, -10000.)
        damaged = (now.argmax(1) != y) & (prev.argmax(1) == y) & ~last
        prob = now.softmax(-1).gather(1, y[:, None]).squeeze(1)
        uncertain = (prob > .1) & (prob < .9)
        hard = torch.cat([torch.where(damaged)[0].repeat(3), torch.where(uncertain)[0]])
        if not len(hard):
            raise ValueError(f"{sound} 沒有可用的困難樣本")
        loss_args = dict(boost=1., keep=3., penalty=.8)
    delta = torch.zeros_like(old, requires_grad=True)
    opt = torch.optim.AdamW([delta], lr=rate, betas=(.9, .98), weight_decay=0., fused=True)
    torch.manual_seed(seed)
    group = sounds.index(sound)
    for step in range(steps):
        # 每組獨立算損失，保留探索時同一批次的隨機數。
        select = (torch.rand(len(sounds), 128, device="cuda")[group]*len(h)).long()
        if hard_sounds:
            draw = (torch.rand(len(sounds), 32, device="cuda")[group]*len(hard)).long()
            select[:32] = hard[draw]
        hidden, target = h[select], y[select]
        opt.zero_grad(set_to_none=True)
        opt.param_groups[0]["lr"] = rate * (.55 + .45*math.cos(math.pi*step/steps))
        w = old + delta * active[:, None]
        quant = quantized_rows(w)
        z = (hidden @ quant.T).masked_fill(table == 0, -10000.)
        base = (hidden @ old.T).masked_fill(table == 0, -10000.)
        if previous:
            prev = previous[0][select]
            prev_z = (prev @ quant.T).masked_fill(table == 0, -10000.)
            prev_base = (prev @ old.T).masked_fill(table == 0, -10000.)
            loss = paired_loss(z, base, prev_z, prev_base, target, last[select], active[target], **loss_args)
        else:
            weight = (1. + 2.*last[select].float()) * active[target]
            ce = F.cross_entropy(z, target, reduction="none")
            kl = F.kl_div(z.log_softmax(-1), base.softmax(-1), reduction="batchmean")
            loss = (ce*weight).sum()/weight.sum().clamp_min(1) + penalty*kl
        loss.backward()
        opt.step()
    return table[active], (old + delta.detach())[active]


def train(with_zai=False, paired=False):
    torch.set_num_threads(2)
    if paired:
        source, sounds, seed = "head-dai.pt", PAIRED_SOUNDS, 3089571
        configs = [("ㄎㄜˋ", "課客克刻", 649489), ("ㄏㄨㄚˋ", "話畫化", 649489)]
    else:
        source, sounds, seed = "sound-extended.pt", SOUNDS, 592092
        configs = [("ㄉㄞˋ", "帶戴貸代", 88517, .8)]
        if with_zai:
            configs.append(("ㄗㄞˋ", "再在", 89409, 1.5))
    teacher = load(OUT/source).requires_grad_(False).cuda()
    data = features(teacher, sample(teacher, sounds, seed), [s for s, *_ in configs], seed, paired)
    model = deepcopy(teacher)
    for sound, *args in configs:
        ids, vectors = tune(teacher, data[sound], sound, *args)
        model.char.weight[ids] = vectors
        print(sound, len(data[sound][0]), len(ids))
        if not paired:
            model.save(OUT/("head-dai.pt" if sound == "ㄉㄞˋ" else "head-zaidai.pt"))
    if paired:
        # 一起訓練競爭字。逐音節比較後，還原會改壞其他語境或無改善的向量。
        for char in "課克":
            i = teacher.cid[char]
            model.char.weight[i].copy_(teacher.char.weight[i])
        original = load(OUT/"sound-extended.pt")
        model.char.weight[model.cid["貸"]].copy_(original.char.weight[original.cid["貸"]].detach())
        model.save(OUT/"head-paired.pt")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--with-zai", action="store_true")
    mode.add_argument("--paired", action="store_true", help="從 head-dai.pt 接續訓練前後兩步，輸出 head-paired.pt")
    train(**vars(parser.parse_args()))
