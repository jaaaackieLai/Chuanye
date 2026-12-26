"""獨立的因果語言模型。直接輸出川頁內建的 CYRR，訓練和匯出均不載入會意。"""
from pathlib import Path
import runpy
import torch
from torch import nn
from torch.nn import functional as F
import numpy as np


class Block(nn.Module):
    def __init__(self, width):
        super().__init__()
        self.ln1 = nn.LayerNorm(width)
        self.qkv = nn.Linear(width, width*3)
        self.proj = nn.Linear(width, width)
        self.ln2 = nn.LayerNorm(width)
        self.fc1 = nn.Linear(width, width*4)
        self.fc2 = nn.Linear(width*4, width)

    def forward(self, x):
        b, n, d = x.shape
        q, k, v = self.qkv(self.ln1(x)).view(b, n, 3, d//64, 64).permute(2, 0, 3, 1, 4).unbind()
        attn = F.scaled_dot_product_attention(q, k, v, is_causal=True)
        x = x + self.proj(attn.transpose(1, 2).reshape(b, n, d))
        return x + self.fc2(F.gelu(self.fc1(self.ln2(x)), approximate="tanh"))


class LanguageModel(nn.Module):
    def __init__(self, width, layers, vocabulary, context):
        super().__init__()
        self.config = (width, layers, vocabulary, context)
        self.emb = nn.Embedding(vocabulary, width)
        self.pos = nn.Parameter(torch.empty(context, width))
        self.blocks = nn.Sequential(*[Block(width) for _ in range(layers)])
        self.norm = nn.LayerNorm(width)
        nn.init.normal_(self.pos, std=.01)
        nn.init.normal_(self.emb.weight, std=.027)
        for name, p in self.blocks.named_parameters():
            if p.ndim == 2:
                residual = "proj" in name or "fc2" in name
                nn.init.normal_(p, std=.02/(2*layers)**.5 if residual else .02)
            if name.endswith(".bias"):
                nn.init.zeros_(p)

    def hidden(self, ids):
        x = self.emb(ids) + self.pos[:ids.size(1)]
        if torch.is_autocast_enabled("cuda"):
            x = x.to(torch.get_autocast_dtype("cuda"))
        return self.norm(self.blocks(x))

    def forward(self, ids):
        return F.linear(self.hidden(ids), self.emb.weight)

    def save(self, path, chars, step):
        tmp = path.with_suffix(".tmp")
        state = {k: v.detach().cpu().half() for k, v in self.state_dict().items()}
        torch.save(dict(config=self.config, chars=chars, step=step, state=state), tmp)
        tmp.replace(path)


def char_ids(chars):
    """字 → LanguageModel 的 token 編號。0 到 2 是特殊符號，字從 3 開始"""
    return {c: i+3 for i, c in enumerate(chars)}


def restore(path):
    data = torch.load(path, weights_only=True, map_location="cpu")
    model = LanguageModel(*data["config"])
    model.load_state_dict(data["state"])
    return model, data["chars"], data["step"]


def export(path, dest):
    model, chars, step = restore(path)
    d, layers, v, context = model.config
    weights = {k: a.numpy() for k, a in model.state_dict().items()}
    def tensors(key, transpose=False):
        w = weights[key+".weight"]
        return (w.T if transpose else w, weights[key+".bias"])
    blocks = []
    for i in range(layers):
        blocks.append({k: tensors(f"blocks.{i}.{k}", not k.startswith("ln"))
                       for k in ("ln1", "qkv", "proj", "ln2", "fc1", "fc2")})
    state = dict(shape=(layers, d//64, d, context, v), chars=np.array(list(map(ord, chars))),
                 pos=weights["pos"], emb=weights["emb.weight"], ln=tensors("norm"), layers=blocks)
    # 寫入 CYRR 核心。phonetic_pack.py 會再加入注音模型、助詞模型和統計表。
    convert = runpy.run_path(str(Path(__file__).with_name("07_rerank_model.py")))["convert"]
    content = convert(state)
    dest.write_bytes(content)
    print("export", path, step, dest, len(content))


if __name__ == "__main__":
    import sys
    export(*map(Path, sys.argv[1:]))
