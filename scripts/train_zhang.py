"""用引擎重播後的錯字與改壞次數微調注音模型。只保留「章」的更新。"""
import argparse
import math
from collections import Counter
from pathlib import Path

import numpy as np
import torch
from torch.nn import functional as F

from phonetic import NORMAL, OUT
from phonetic_net import load
from train_homophone_head import quantized_rows


def training_data(folder):
    """前 40 批供訓練。第 44 至 59 批保留給驗證，不讀入。"""
    edits, decisions = [], []
    offset = 0
    for i in [*range(16), *range(20, 44)]:
        with np.load(folder/f"gradient_{i}.npz") as part:
            x, y = part["edits"], part["raw"]
        if x.shape[1] != 73 or y.shape[1] != 36 or not (np.isfinite(x).all() and np.isfinite(y).all()):
            raise ValueError(f"第 {i} 批重播紀錄格式錯誤")
        x[:, 0] += offset
        offset += len(y)
        edits.append(x)
        decisions.append(y)
    return np.concatenate(edits), np.concatenate(decisions)


def active_chars(model, edits, decisions):
    """依訓練集的混淆次數選出 40 組不共用字或讀音的同音字。"""
    counts = Counter()
    chars = model.vocab["chars"]
    for row in edits:
        i, _, sound, left, right = map(int, row[:5])
        if abs(decisions[i, 0]) > 4 or not decisions[i, 31:33].any():
            continue
        pair = "".join(sorted([chars[left], chars[right]]))
        if len(set(pair.translate(NORMAL))) == 2:
            counts[sound, pair] += 1
    used, selected = set(), []
    for (sound, pair), count in counts.most_common():
        if count < 4 or len(used) == 40:
            break
        if sound not in used and not set(pair).intersection(selected):
            used.add(sound)
            selected.extend(pair)
    if "章" not in selected:
        raise ValueError("訓練紀錄未選出「章」")
    return [model.cid[c] for c in selected]


def score_change(count, rows, keep, edit, hidden, delta):
    """同一決策可以改多個字。加總每個位置的注音分數差。"""
    diff = ((delta[edit] - delta[keep])*hidden).sum(1)
    return delta.new_zeros(count).index_add(0, rows, diff*.805)


def train(folder):
    torch.set_num_threads(2)
    model = load(OUT/"head-zai.pt").requires_grad_(False).cuda()
    x, y = training_data(folder)
    ids = torch.tensor(active_chars(model, x, y), device="cuda")
    rows, keep, edit = [torch.as_tensor(x[:, i], device="cuda", dtype=torch.long) for i in (0, 3, 4)]
    hidden = torch.as_tensor(x[:, 9:].copy(), device="cuda")
    old = model.char.weight
    base = quantized_rows(old)
    diff = ((base[edit] - base[keep])*hidden).sum(1).cpu().numpy()
    np.testing.assert_allclose(diff, x[:, 7] - x[:, 6], atol=.0002)

    data = torch.as_tensor(y, device="cuda")
    gap, prior = data[:, 0], data[:, 30]
    # 改字減去保留的最終錯字、改壞、逐步錯字、首次顯示錯字、整句錯誤。
    cost = data[:, 31:36] @ data.new_tensor([1., 3., .2, .25, .4])
    target = (cost < 0).float()
    torch.manual_seed(5110664)
    left = (torch.randn(64, 16, device="cuda")*.08).requires_grad_()
    right = torch.zeros(16, 64, device="cuda", requires_grad=True)
    local = torch.zeros_like(old[ids], requires_grad=True)
    opt = torch.optim.AdamW([left, right, local], lr=.001, betas=(.9, .99), weight_decay=.005, fused=True)
    boost = torch.rand_like(gap)*.8 + .6
    weights = boost*cost.abs().clamp_max(3.)*torch.exp(-.3*gap.abs())
    guard = 1. + ((prior == target) & (cost != 0)).float()

    def vectors():
        return (old + old @ left @ right).index_add(0, ids, local*.1)

    for step in range(100):
        opt.zero_grad(set_to_none=True)
        opt.param_groups[0]["lr"] = .001*(.6 + .4*math.cos(math.pi*step/100))
        delta = quantized_rows(vectors()) - base
        change = score_change(len(gap), rows, keep, edit, hidden, delta)
        pred = gap + change
        expected = (pred/.25).sigmoid()*cost*boost
        classify = F.binary_cross_entropy_with_logits(pred, target, reduction="none")*weights
        penalty = change.square()*guard
        loss = expected.mean() + .23*classify.mean() + .08*penalty.mean()
        loss = loss + .004*(right.square().mean() + local.square().mean())
        loss.backward()
        opt.step()

    # 只把選定列轉成半精度。其餘列保留 head-zai.pt 的原始精度。
    with torch.no_grad():
        i = model.cid["章"]
        old[i] = vectors()[i].half().float()
    path = OUT/"head-zhang.pt"
    torch.save(dict(width=model.width, vocab=model.vocab, weights=model.cpu().state_dict()), path)
    print(path, len(y), len(x), len(ids))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="本機逐音節重播紀錄目錄")
    train(parser.parse_args().folder)
