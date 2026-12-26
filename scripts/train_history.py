"""以川頁逐音節輸出微調字級模型。只寫實驗檔，不修改安裝來源。"""
import argparse
import copy
import hashlib
import json
import math
from pathlib import Path

import numpy as np
import torch
from torch.nn import functional as F

from phonetic import NORMAL, OUT, ROOT
from phonetic_lm import char_ids, export, restore
from train_contrast import encode, inputs, pair_cost


def examples(text, snapshots):
    """每個競爭句只取一個實際出現的錯字。保留修正前的錯字作為反例。"""
    if not text or len(text) != len(snapshots):
        raise ValueError("逐音節紀錄與文字長度不符")
    target = text.translate(NORMAL)
    previous = ""
    for i, current in enumerate(snapshots):
        if len(current) != i + 1:
            raise ValueError(f"第 {i+1} 步輸出長度錯誤")
        start = max(0, i - 15)
        prefix = text[start:i+1]

        def pair(j, wrong):
            k = j - start
            return prefix + "\t" + prefix[:k] + wrong + prefix[k+1:]

        for j in range(start, i+1):
            if current[j].translate(NORMAL) == target[j]:
                continue
            if i - j > 3 and current[j] == previous[j]:
                continue
            bad = j < i and previous[j].translate(NORMAL) == target[j]
            yield "protect" if bad else "replay", pair(j, current[j])
        for j in range(start, i):
            if previous[j].translate(NORMAL) != target[j] == current[j].translate(NORMAL):
                yield "repair", pair(j, previous[j])
        previous = current


def batches(folder, cid):
    pools = {k: [] for k in ("replay", "repair", "protect", "live", "extra")}
    remove = str.maketrans("", "", "，。！？、")
    with (folder/"events.jsonl").open(encoding="utf8") as f:
        for line in f:
            source, text, snapshots = json.loads(line)
            if source not in ("notepad", "editor"):
                raise ValueError(source)
            for kind, pair in examples(text, snapshots):
                if source == "notepad":
                    pools["live"].extend([pair.translate(remove)] * (3 if kind == "protect" else 1))
                else:
                    pools[kind].append(pair)
    pools["extra"] = (folder/"extra.tsv").read_text("utf8").splitlines()
    result = {}
    for name, rows in pools.items():
        groups = encode([row for row in rows if len(row.split("\t")[0]) > 1], cid)
        sizes = np.array([len(g) for g in groups])
        result[name] = groups, sizes / sizes.sum()
        print(name, sizes.sum(), flush=True)
    return result


def train(folder, output):
    if not torch.cuda.is_available():
        raise RuntimeError("此實驗需要 CUDA")
    output.mkdir(exist_ok=True, parents=True)
    torch.manual_seed(61422)
    rng = np.random.default_rng(61422)
    model, chars, _ = restore(OUT/"stable-balanced-800.pt")
    model.cuda()
    teacher = copy.deepcopy(model).requires_grad_(False).eval()
    print(torch.cuda.get_device_name())
    data = batches(folder, char_ids(chars))
    opt = torch.optim.AdamW(model.parameters(), lr=.00002, betas=(.9, .98), weight_decay=.05, fused=True)
    margins = dict(repair=6, protect=5, live=4, replay=2, extra=7)
    order = ("live", "extra", "repair", "extra", "extra", "protect", "extra", "replay")
    # 採用原定 1,200 步排程的第 600 步。縮短排程會改變前半段的學習率。
    for step in range(1, 601):
        key = order[step % len(order)]
        groups, probs = data[key]
        group = groups[rng.choice(len(groups), p=probs)]
        y = group[torch.randint(len(group), (32,), device="cuda")].long().flatten(0, 1)
        opt.param_groups[0]["lr"] = .000032 * min(step/60, 1.) * (.55 + .45*math.cos(math.pi*step/1200))
        opt.zero_grad(set_to_none=True)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits = model(inputs(y))
            base = teacher(inputs(y))
        # 用原川頁的分布限制偏移。會意不參與訓練。
        kl = F.kl_div(logits.float().log_softmax(-1), base.float().softmax(-1), reduction="none")
        a, b = pair_cost(logits, y).unbind(1)
        loss = (1.6*kl.sum(-1)[y != 0].mean() + .35*F.softplus((a-b+margins[key])*.55).mean()
                + .15*a.sum()/(y[::2] != 0).sum())
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1., error_if_nonfinite=True)
        opt.step()
        if step % 300 == 0:
            print(step, loss.item(), flush=True)
            path = output/f"reg{step}.pt"
            model.save(path, chars, step)
            export(path, path.with_suffix(".bin"))

    old = (ROOT/"build/rerank.bin").read_bytes()
    core = (OUT/"stable-balanced-800.bin").read_bytes()
    new = (output/"reg600.bin").read_bytes()
    if (old[:8] != b"CYRR\x02\0\0\0" or new[:8] != b"CYRR\x01\0\0\0"
            or len(new) != len(core) or old[8:len(core)] != core[8:]):
        raise ValueError("基礎模型版本或字級模型大小不符")
    packed = old[:8] + new[8:] + old[len(core):]
    (output/"reg600-pack.bin").write_bytes(packed)
    print(len(packed), hashlib.sha256(packed).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, default=ROOT/"build/history/training")
    parser.add_argument("--out", type=Path, default=ROOT/"build/history/repeat")
    args = parser.parse_args()
    train(args.input, args.out)
