"""從逐音節重播紀錄搜尋改字分數。數值欄位與抽樣方式見 docs/HOMOPHONES.md。"""
import argparse
import math
from pathlib import Path

import numpy as np
import torch


def impacts(delta, sign):
    """delta 是改字減去保留的結果。分開統計淨變化和每筆增加量。"""
    y = sign * delta
    return torch.cat([y, torch.ones_like(y[:, :1]), y.clamp_min(0.)], 1)


def admissible(stats, minimum):
    errors, damage, visible, first, failed, count, added, spoiled, *_ = stats.unbind(-1)
    return ((count >= minimum) & (added == 0) & (spoiled <= 1) & (errors <= 0)
            & (damage <= 0) & (visible <= 0) & (first <= 0) & (failed <= 0) & (errors + damage < 0))


def loss(stats):
    e, r, p, t, s, n, he, hr, hp, ht, hs = stats.unbind(-1)
    penalty = 7*he + 6*hr + hp + ht + 2*hs
    return (3*e + 2*r + .45*p + .5*t + s + .11*n + penalty) / (n+4.).sqrt()


def fit(train, valid, seed, sign, cap, width, slope):
    """每組方向使用訓練資料的分位數作為門檻，驗證資料只用來選擇版本。"""
    rng = np.random.default_rng(seed)
    directions = np.zeros((2048, 25), "f")
    for row in directions:
        cols = rng.choice(range(1, 17), width, replace=False)
        v = rng.standard_normal(width)
        row[cols] = v / np.linalg.norm(v)
    w = torch.as_tensor(directions, device=train.device)
    mean = train[:, :25].mean(0)
    sd = train[:, :25].std(0).clamp_min(.25)

    def project(data):
        x = data[(data[:, 0]*sign <= 0) & (data[:, 0].abs() <= cap + .0001)]
        z = ((x[:, :25] - mean) / sd).clamp(-3., 3.)
        return z @ w.T, x[:, 0].abs(), impacts(x[:, 31:36], sign)

    x, gap, target = project(train)
    y, vgap, vtarget = project(valid)
    q = torch.linspace(.25, .985, 36, device=train.device)
    offsets = x.sort(0).values[(q*(len(x)-1)).long()]

    def evaluate(values, gaps, targets):
        batches = []
        for b in offsets.split(4):
            z = (values.T[None] - b[:, :, None]) * slope
            change = cap * (.5 + .5*z.tanh()).tanh() / math.tanh(1.)
            batches.append((change > gaps).float() @ targets)
        return torch.cat(batches)

    a = evaluate(x, gap, target)
    b = evaluate(y, vgap, vtarget)
    ok = admissible(a, 5) & admissible(b, 2) & (a[:, :, 7] + b[:, :, 7] <= 1)
    scores = (loss(a) + loss(b)).masked_fill(~ok, 1e5)
    for i in scores.flatten().topk(14, largest=False).indices.tolist():
        k, j = divmod(i, len(w))
        if scores[k, j] >= 0:
            break
        weights = w[j] * slope
        active = weights.nonzero().flatten().tolist()
        print("projection", j, "cut", k, "bias", float(-offsets[k, j]*slope), "scale", cap/math.tanh(1.))
        print("column, mean, sd, weight", [(c, float(mean[c]), float(sd[c]), float(weights[c])) for c in active])
        print("train", a[k, j, :6].tolist(), "valid", b[k, j, :6].tolist())


def load(folder, parts):
    rows = np.concatenate([np.load(folder / f"past_{i}.npy") for i in parts])
    if rows.ndim != 2 or rows.shape[1] != 36 or not np.isfinite(rows).all():
        raise ValueError("每筆選擇需要 36 個有限數值")
    return torch.tensor(rows[rows[:, 22:24].sum(1) > 0], device="cuda", dtype=torch.float32)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="本機重播紀錄目錄")
    folder = parser.parse_args().folder
    train = load(folder, [*range(16), *range(20, 44)])
    valid = load(folder, range(44, 60))
    print("train", len(train), "valid", len(valid))
    fit(train, valid, 1120213, -1, .3, 2, 32.)
    fit(train, valid, 1269167, 1, 1., 3, 2.)
