"""雙向注音編碼器。每個音節只在自己的同音字表上做分類。"""
from pathlib import Path
import torch
from torch import nn
from torch.nn import functional as F


class Neighbours(nn.Module):
    """同時讀取相鄰的兩個音節，左右各補零。"""
    def __init__(self, width):
        super().__init__()
        self.norm = nn.LayerNorm(width)
        self.fc = nn.Linear(width * 3, width * 2)
        self.out = nn.Linear(width * 2, width)

    def forward(self, x):
        z = F.pad(self.norm(x), (0, 0, 1, 1))
        joined = torch.cat([z[:, :-2], z[:, 1:-1], z[:, 2:]], -1)
        return x + self.out(F.gelu(self.fc(joined), approximate="tanh"))


class Attention(nn.Module):
    def __init__(self, width):
        super().__init__()
        self.norm = nn.LayerNorm(width)
        self.qkv = nn.Linear(width, width * 3)
        self.out = nn.Linear(width, width)
        self.ff = nn.Sequential(nn.LayerNorm(width), nn.Linear(width, width * 2),
                                nn.GELU(approximate="tanh"), nn.Linear(width * 2, width))

    def forward(self, x):
        b, n, d = x.shape
        q, k, v = self.qkv(self.norm(x)).view(b, n, 3, d//64, 64).permute(2, 0, 3, 1, 4).unbind()
        update = F.scaled_dot_product_attention(q, k, v).transpose(1, 2).reshape(b, n, d)
        x = x + self.out(update)
        return x + self.ff(x)


class Predictor(nn.Module):
    def __init__(self, vocab, width=192):
        super().__init__()
        self.width = width
        self.vocab = vocab
        self.sid = {s: i for i, s in enumerate(vocab["sounds"])}
        self.cid = {c: i for i, c in enumerate(vocab["chars"])}
        rows = vocab["candidates"]
        size = max(map(len, rows))
        ids = torch.tensor([r + [0]*(size-len(r)) for r in rows])
        self.register_buffer("table", ids, persistent=False)
        self.sound = nn.Embedding(len(self.sid), width, padding_idx=0)
        self.char = nn.Embedding(len(self.cid), 64, padding_idx=0)
        nn.init.normal_(self.char.weight, std=0.12)
        self.context = nn.Linear(64, width, bias=False)
        self.encoder = nn.Sequential(Neighbours(width), Neighbours(width), Attention(width),
                                     Neighbours(width), Attention(width), nn.LayerNorm(width))
        self.output = nn.Linear(width, 64)

    def forward(self, syl, before):
        # 前文使用字向量，待選的部分只使用注音。兩者不共用正解。
        x = self.context(self.char(before))
        x = x + self.sound(syl).to(x.dtype)
        h = self.output(self.encoder(x))
        ids = self.table[syl]
        weights = self.char(ids).to(h.dtype)
        logits = (weights @ h.unsqueeze(-1)).squeeze(-1)
        return logits.masked_fill(ids == 0, -10000.)

    def inputs(self, before, sounds):
        prior = []
        for c in before:
            v = self.cid.get(c, 1)
            if v != 1 or (prior and prior[-1] != 1):
                prior.append(v)
        prior = prior[-min(16, max(0, 40-len(sounds))):] if len(sounds) < 40 else []
        return [0]*len(prior) + [self.sid[s] for s in sounds], prior + [0]*len(sounds)

    @torch.inference_mode()
    def choose(self, before, sounds):
        s, c = self.inputs(before, sounds)
        s, c = [torch.tensor([a], device=self.table.device) for a in (s, c)]
        best = self(s, c).argmax(-1)
        ids = self.table[s].gather(-1, best.unsqueeze(-1)).flatten().tolist()
        return "".join(self.vocab["chars"][j] for j in ids[-len(sounds):])

    def save(self, path):
        state = {k: v.detach().cpu().half() for k, v in self.state_dict().items()}
        tmp = Path(path).with_suffix(".tmp")
        torch.save(dict(width=self.width, vocab=self.vocab, weights=state), tmp)
        tmp.replace(path)


def load(path):
    state = torch.load(path, map_location="cpu", weights_only=True)
    model = Predictor(state["vocab"], state["width"])
    model.load_state_dict(state["weights"])
    return model.eval()
