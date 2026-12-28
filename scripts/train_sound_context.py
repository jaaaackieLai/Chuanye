"""用短句和分段輸入微調注音模型的指定音節。"""
import argparse
from copy import deepcopy
import math
import random

import numpy as np
import torch
from torch.nn import functional as F

from phonetic import NORMAL, OUT, ROOT, corpus, exclude, vocab
from phonetic_data import SOURCES, WEB
from phonetic_net import load
from train_stability import held_out

# 按訓練語料的逐步選字錯誤次數分組。沿用同一批取樣，才能重現比較結果。
GROUPS = [
    "ㄍㄨㄥ ㄅㄨˋ ㄏㄜˊ ㄈㄨˋ ㄨㄟˋ ㄧˇ ㄉㄧˋ ㄐㄧ ㄐㄧˊ ㄓˊ ㄓㄥˋ ㄧ ㄩㄢˊ ㄍㄨㄢ ㄨㄟˊ ㄐㄧㄣˋ",
    "ㄔㄥˊ ㄒㄧㄢˋ ㄑㄧㄢˊ ㄓㄨㄥˋ ㄐㄧㄥ ㄐㄩㄝˊ ㄓˇ ㄧㄤˊ ㄋㄢˊ ㄙ ㄇㄧㄥˊ ㄧㄢˊ ㄧˊ ㄏㄨㄛˋ ㄨˇ ㄅㄠˋ",
    "ㄅㄟˋ ㄧㄡˊ ㄑㄧˋ ㄐㄧㄠˋ ㄕㄜˋ ㄌㄧㄡˊ ㄊㄨˊ ㄈㄥ ㄕㄣ ㄐㄧㄠ ㄅㄧˋ ㄏㄨㄚˋ ㄈㄟ ㄏㄡˋ ㄧㄣ ㄧㄝˋ",
    "ㄩㄝˋ ㄩˊ ㄅㄧㄢˋ ㄐㄧㄢˇ ㄐㄩˋ ㄈㄨˊ ㄐㄧㄝ ㄒㄧˋ ㄩˇ ㄕ ㄐㄧㄡˋ ㄍㄜˋ ㄗˋ ㄩㄥˇ ㄒㄧㄤ ㄨˋ",
    "ㄒㄧ ㄇㄟˇ ㄅㄢ ㄏㄨㄥˊ ㄏㄢˊ ㄧㄚ ㄕㄣˊ ㄕㄨˋ ㄑㄩㄝˋ ㄅㄢˇ ㄐㄧㄥˋ ㄎㄜ ㄩㄢˋ ㄇㄨˋ ㄉㄧㄢˋ ㄓㄣ",
    "ㄅㄢˋ ㄗㄨㄟˋ ㄌㄧㄢˊ ㄨㄢˊ ㄓㄢˋ ㄌㄧㄣˊ ㄍㄢˇ ㄉㄨㄟˋ ㄑㄩㄢˊ ㄨㄢˋ ㄍㄨˇ ㄔㄣˊ ㄆㄧㄥˊ ㄘˊ ㄗˇ ㄕㄚ",
    "ㄊㄞˋ ㄖㄣˋ ㄕˇ ㄕㄡˇ ㄍㄜˊ ㄅㄛˊ ㄇㄟˊ ㄒㄧㄚˋ ㄌㄚ ㄌㄨˋ ㄒㄧˇ ㄒㄧˊ ㄍㄜ ㄒㄧㄠˋ ㄧㄡ ㄨㄤˇ",
    "ㄏㄨㄟˋ ㄓㄨㄥ ㄐㄧㄝˊ ㄓㄨ ㄅㄧㄥˋ ㄖㄨㄥˊ ㄗㄨˇ ㄒㄧㄥˋ ㄉㄠˇ ㄏㄨㄤˊ ㄅㄞˇ ㄐㄧㄠˇ ㄙㄨˋ ㄒㄧㄝˇ ㄌㄨㄥˊ ㄅㄠˇ",
    "ㄈㄟˋ ㄐㄧㄤ ㄧㄚˇ ㄔㄨㄥ ㄧㄢˇ ㄐㄧㄣ ㄒㄧㄢ ㄧㄝˇ ㄍㄡˋ ㄊㄢˊ ㄐㄧㄢ ㄇㄣˊ ㄈㄤˊ ㄌㄢˊ ㄐㄧˇ ㄏㄨˋ",
    "ㄕㄡˋ ㄉㄧㄥˋ ㄍㄨㄢˇ ㄐㄧㄚˋ ㄏㄨㄟˊ ㄈㄢ ㄉㄧˊ ㄉㄤˇ ㄕㄨㄟˋ ㄌㄧㄥˊ ㄉㄥ ㄒㄧㄢˊ ㄌㄧㄢˋ ㄕㄤˋ ㄒㄩㄢˋ ㄓㄠˋ",
]


def samples(model, focus):
    raw = vocab()
    if raw["sounds"] != model.vocab["sounds"]:
        raise ValueError("注音模型與語料的音節編號不同")
    # 保留原同音字表的編號，未收錄的字不計入損失。
    labels = []
    for char, sound in raw["tokens"]:
        index = model.cid.get(raw["chars"][char], 1)
        row = model.vocab["candidates"][sound]
        labels.append((sound, index, row.index(index)) if sound >= 2 and index >= 2 and index in row
                      else (1, 1, -100))
    table = torch.tensor(labels, device="cuda")
    eligible = [model.sid[s] for group in GROUPS for s in group.split() if s in model.sid]
    sound_ids = np.array([s for s, _, _ in labels])
    keep = np.isin(sound_ids, eligible)
    wanted = np.isin(sound_ids, focus)
    chars = np.array([raw["chars"][c] for c, _ in raw["tokens"]])
    held = held_out([*ROOT.glob("tests/phonetic-*.tsv"), *ROOT.glob("tests/articles/stream-*.tsv")])
    blocked = exclude([s for s in held if len(s) >= 4])
    seen = set()
    rng = np.random.default_rng(74329)
    pools = {width: [] for width in (5, 8, 11, 14)}
    for source in WEB + [SOURCES[i] for i in (2, 1, 3, 0)]:
        a = corpus(source)
        start = rng.integers(0, max(1, len(a) - 18_000_000))
        a = a[start:start + 18_000_000]
        for width, rows in pools.items():
            n = (len(a) - 1) // width
            chunks = a[:width*n].reshape(n, width)
            indices = np.flatnonzero((chunks.min(axis=1) > 1) & keep[chunks].any(axis=1))
            rng.shuffle(indices)
            count = 0
            for row in chunks[indices[:25000]]:
                text = "".join(chars[row]).translate(NORMAL)
                if text in seen or text in held or blocked(text):
                    continue
                seen.add(text)
                if wanted[row].any():
                    rows.append(row.copy())
                count += 1
                if count == 12500:
                    break
    print("sampled", len(seen), "selected", list(map(len, pools.values())))
    return [table[torch.tensor(np.array(rows, dtype="int64"), device="cuda")] for rows in pools.values()]


def tune(teacher, pools, ids, rate, steps, penalty, seed):
    model = deepcopy(teacher)
    weight = model.sound.weight.requires_grad_(True)
    mask = torch.zeros(len(weight), device="cuda")
    mask[ids] = 1.
    weight.register_hook(lambda grad: grad * mask[:, None])
    rng = random.Random(seed)
    torch.manual_seed(seed)
    opt = torch.optim.AdamW([weight], lr=rate, betas=(.9, .98), weight_decay=0., fused=True)
    pools = [batch[mask[batch[:, :, 0]].any(1)] for batch in pools]
    print("windows", list(map(len, pools)), "steps", steps)
    for step in range(steps):
        batch = rng.choice(pools)
        s, c, y = batch[torch.randint(len(batch), (128,), device="cuda")].unbind(-1)
        n, width = y.shape
        # 隨機指定已送出的前文。組字區只提供注音，最後一個音節加倍計分。
        before = torch.arange(width, device="cuda")[None, :] < torch.randint(-width, width, (n, 1), device="cuda")
        x = s.masked_fill(before, 0)
        ctx = c.masked_fill(~before, 0)
        target = y.masked_fill(before, -100)
        active = mask[x]
        active[:, -1] *= 2.
        opt.zero_grad(set_to_none=True)
        opt.param_groups[0]["lr"] = rate * (.55 + .45 * math.cos(math.pi * step / steps))
        with torch.autocast("cuda", dtype=torch.bfloat16):
            old = teacher(x, ctx).float()
            z = model(x, ctx).float()
        kl = F.kl_div(z.log_softmax(-1), old.softmax(-1), reduction="none").sum(-1)
        ce = F.cross_entropy(z.transpose(1, 2), target, reduction="none")
        loss = ((ce + penalty * kl) * active).sum() / active.sum().clamp_min(1) + penalty * kl.mean()
        loss.backward()
        torch.nn.utils.clip_grad_norm_([weight], 1., error_if_nonfinite=True)
        opt.step()
    assert torch.equal(weight[mask == 0], teacher.sound.weight[mask == 0])
    return weight.detach()[ids]


def train(extended=False):
    torch.set_num_threads(2)
    teacher = load(OUT/"usage-400.pt").eval().requires_grad_(False).cuda()
    configs = [(3, .00085, 800, 1.7, 93527)]
    if extended:
        configs.extend([(1, .0006, 700, 3., 1129), (7, .00085, 800, 1.7, 93527)])
    groups = [[teacher.sid[s] for s in GROUPS[i].split()] for i, *_ in configs]
    focus = [s for group in groups for s in group]
    assert len(focus) == len(set(focus))
    pools = samples(teacher, focus)
    # 各組從同一份原始權重開始，各自微調後只合併指定的音節向量。
    model = deepcopy(teacher)
    for ids, (_, *params) in zip(groups, configs, strict=True):
        model.sound.weight[ids] = tune(teacher, pools, ids, *params)
    model.save(OUT/("sound-extended.pt" if extended else "sound-context.pt"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--extended", action="store_true", help="分三組微調 48 個音節，輸出 sound-extended.pt")
    train(parser.parse_args().extended)
