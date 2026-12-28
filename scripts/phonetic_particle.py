"""針對 ㄉㄜ˙ 訓練局部同音字分類器。輸入只含周圍已知音節。"""
from collections import defaultdict
import numpy as np
import torch
from torch import nn
from torch.nn import functional as F
from phonetic import OUT, corpus, vocab as read_vocab
from phonetic_data import SOURCES, WEB, EXTRA

LABELS = "的得地"


def windows(words, positions):
    offsets = torch.tensor([-5,-4,-3,-2,-1,1,2,3], device=words.device)
    ix = positions[:, None]+offsets
    z = words[ix.clamp(0, len(words)-1)]
    valid = (ix >= 0) & (ix < len(words)) & (z > 1)
    left = valid[:, :5].flip(1).cumprod(1).flip(1)
    right = valid[:, 5:].cumprod(1)
    return z * torch.cat([left, right], 1)


class Particle(nn.Module):
    def __init__(self, sounds):
        super().__init__()
        self.sid = {s: i for i,s in enumerate(sounds)}
        self.emb = nn.Embedding(len(sounds), 48, padding_idx=0)
        self.ff = nn.Sequential(nn.Linear(48*8+2, 192), nn.GELU(), nn.Dropout(.15),
                                nn.Linear(192, 96), nn.GELU(), nn.Linear(96, 3))

    def forward(self, x):
        z = self.emb(x).flatten(1)
        rep = torch.stack([(x[:, i] == x[:, i-1]) & (x[:, i] != 0) for i in (4, 6)], 1)
        return self.ff(torch.cat([z, rep.to(z.dtype)*4], 1))


def sources(vocab, names):
    tokens = np.array(vocab["tokens"])
    chars = np.array([vocab["chars"][c] for c in tokens[:, 0]])
    labels = np.array([LABELS.find(c) if c and c in LABELS else -1 for c in chars])
    # 地在現有語料幾乎一律標成 ㄉㄧˋ。利用多字詞排除明確的非助詞用法。
    from lexicon import base_dictionary
    dictionary = base_dictionary()
    exclude = defaultdict(set)
    for w in dictionary.model.words:
        if len(w) != 2 or not ("地" in w or "得" in w):
            continue
        rs = dictionary.readings(w)
        for i in range(2):
            if w[i] in "地得" and rs and all(r.split()[i] != "ㄉㄜ˙" for r in rs):
                exclude[w[i],i].add(w[1-i])
    del dictionary
    chunks = []
    for name in names:
        data = corpus(name)
        for k in range(0, len(data), 8_000_000):
            block = data[k:k+8_000_000]
            pos = np.flatnonzero(labels[block] >= 0)
            pos = pos[(pos > 0) & (pos < len(block)-1)]
            gold = labels[block[pos]]
            use = np.ones(len(pos), dtype=bool)
            for (ch, i), other in exclude.items():
                ids = np.flatnonzero(gold == LABELS.index(ch))
                skip = np.isin(chars, list(other))
                use[ids] &= ~skip[block[pos[ids]+1-2*i]]
            x = windows(torch.from_numpy(tokens[block, 1]), torch.from_numpy(pos[use]))
            chunks.append(torch.cat([x, torch.from_numpy(gold[use,None])], 1).short())
        print(name, sum(len(a) for a in chunks))
    return torch.cat(chunks).cuda().long()


def train():
    torch.manual_seed(126)
    torch.set_num_threads(3)
    vocab = read_vocab()
    train = sources(vocab, WEB+[SOURCES[2]])
    dev = sources(vocab, EXTRA[:1])
    model = Particle(vocab["sounds"]).cuda()
    print(torch.cuda.get_device_name(), train[:, -1].bincount(), dev[:, -1].bincount())
    counts = train[:, -1].bincount().tolist()
    opt = torch.optim.AdamW(model.parameters(), lr=.003, fused=True)
    best = float("inf")
    for step in range(1, 6001):
        opt.param_groups[0]["lr"] = .0004+.0026*(1+np.cos(np.pi*step/6000))/2
        batch = train[torch.randint(len(train), (1536,), device="cuda")]
        x, y = batch[:, :-1], batch[:, -1]
        # 包含剛打完助詞，和尚未打完整句的情形。
        x[:, 5:] *= torch.arange(3, device="cuda") < torch.randint(0, 6, (len(x), 1), device="cuda")
        x[:, :5] *= torch.arange(5, device="cuda") >= torch.randint(-6, 5, (len(x), 1), device="cuda")
        opt.zero_grad(set_to_none=True)
        loss = F.cross_entropy(model(x), y)
        loss.backward()
        opt.step()
        if step % 500 == 0:
            model.eval()
            with torch.no_grad():
                y = dev[:, -1]
                z = torch.cat([model(chunk[:, :-1]) for chunk in dev.split(4096)])
                score = float(F.cross_entropy(z, y))
                errors = y[z.argmax(1) != y].bincount(minlength=3)
                print(step, score, errors.tolist())
                if score < best:
                    best = score
                    torch.save(dict(sounds=vocab["sounds"], step=step, counts=counts,
                                    weights={k:v.half().cpu() for k,v in model.state_dict().items()}), OUT/"particle.pt")
            model.train()


def load_particle(path):
    state = torch.load(path, map_location="cpu", weights_only=True)
    model = Particle(state["sounds"])
    model.counts = state.get("counts", [2946295, 230363, 107365])
    model.load_state_dict(state["weights"])
    return model.eval()


def adjust(particle, model, s, logits):
    sid = model.sid["ㄉㄜ˙"]
    i, j = (s == sid).nonzero(as_tuple=True)
    if len(i) == 0:
        return
    assert particle.sid == model.sid
    ids = model.vocab["candidates"][sid]
    assert "".join(model.vocab["chars"][k] for k in ids) == LABELS
    # 每列左右以 0 隔開，不會讀到相鄰樣本。校正一半的訓練類別先驗。
    padded = F.pad(s, (1, 1))
    x = windows(padded.flatten(), i*padded.size(1)+j+1)
    score = particle(x)
    counts = score.new_tensor(particle.counts)
    logits[i,j,:3] = 2*(score-.5*counts.log())


if __name__ == "__main__":
    train()
