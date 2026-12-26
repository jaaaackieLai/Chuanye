"""固定前 16 名，找出能區分正解的各項權重。只讀開發集。"""
import argparse
import json

import torch
from phonetic import OUT, dataset, NORMAL
from phonetic_eval import combine, build_decoder, infer, load, DEV


def features(args, cases):
    dest = OUT/(args.tag+".json")
    if args.reuse:
        return json.loads(dest.read_text("utf8"))
    build_decoder()
    model = load(OUT/args.net)
    evidence, _ = infer(model, cases, whole_only=True)
    rows, = combine(OUT/args.lm, evidence, [(.5, 0., 1., 1., 1., 1.)], OUT/args.context, args.jobs, features=True)
    dest.write_text(json.dumps(rows, ensure_ascii=False), "utf8")
    return rows


def fit(rows, cases):
    x = torch.zeros(len(rows), 16, 6)
    y = torch.zeros(len(rows), 16, dtype=torch.bool)
    mask = torch.zeros_like(y)
    for i, (sample, case) in enumerate(zip(rows, cases, strict=True)):
        for j, (text, *features) in enumerate(sample):
            x[i, j] = torch.tensor(list(map(float, features)))
            mask[i, j] = True
            y[i, j] = text.translate(NORMAL) == case.text.translate(NORMAL)
    x = x-x[:, :1]
    usable = y.any(1) & ~y.all(1)
    print("cases, oracle, usable", len(cases), int(y.any(1).sum()), int(usable.sum()))
    for cols in ([1,1,1,1,1,1], [1,1,0,1,1,1], [1,1,0,0,0,1], [1,0,0,0,0,1], [1,0,0,1,1,1]):
        active = torch.tensor(cols)
        w = torch.tensor([.5, .25, 0., .3, .3, .6], requires_grad=True)
        optimizer = torch.optim.LBFGS([w], max_iter=50, line_search_fn="strong_wolfe")

        def closure():
            optimizer.zero_grad()
            z = (x @ (w*active)).masked_fill(~mask, -1e6)
            logp = z.log_softmax(1).masked_fill(~y, -1e6).logsumexp(1)
            cost = -logp[usable].mean()+.001*w.square().sum()
            cost.backward()
            return cost
        optimizer.step(closure)
        weights = w.detach()*active
        score = (x @ weights).masked_fill(~mask, -1e6)
        correct = y.gather(1, score.argmax(1, keepdim=True))
        _, phone, common, pair, tri, context = (weights/weights[0]).tolist()
        params = (phone, -common/phone if phone else 0., 1.5, pair, tri/pair if pair else 0., context)
        print("fit", int(correct.sum()), "log loss", round(float(closure().detach()), 4),
              "params", ",".join(f"{v:.3f}" for v in params))


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--net", default="web.pt")
    p.add_argument("--lm", default="small.bin")
    p.add_argument("--context", default="context.bin")
    p.add_argument("--jobs", default=5, type=int)
    p.add_argument("--tag", default="dev-features")
    p.add_argument("--reuse", action="store_true")
    args = p.parse_args()
    torch.set_num_threads(1)
    d, s = map(dataset, DEV)
    rows = features(args, d+s)
    fit(rows, d+s)
    fit(rows[:len(d)], d)
    fit(rows[len(d):], s)
