"""以自然語料微調 ㄉㄜ˙ 助詞模型，保留原類別先驗和模型大小。"""
from copy import deepcopy
import math

import torch
from torch.nn import functional as F

from phonetic import OUT, vocab
from phonetic_data import SOURCES, WEB
from phonetic_particle import load_particle, sources


def train():
    torch.set_num_threads(2)
    teacher = load_particle(OUT / "particles-400.pt").eval().requires_grad_(False).cuda()
    raw = vocab()
    if raw["sounds"] != list(teacher.sid):
        raise ValueError("語料和助詞模型的讀音編號不同")
    data = sources(raw, WEB + [SOURCES[2]])
    print(torch.cuda.get_device_name(), "windows", len(data))
    # 關閉 dropout，讓同一組音節的分數能直接與原模型比較。
    model = deepcopy(teacher).requires_grad_(True)
    torch.manual_seed(724)
    steps = 1200
    batch = 768
    opt = torch.optim.AdamW(model.parameters(), lr=.00007, weight_decay=.01, fused=True)
    for step in range(steps):
        sample = data[torch.randint(len(data), (batch,), device="cuda")]
        x, target = sample[:, :8], sample[:, 8]
        # 組字區左側可能只有幾個音節，右側最多看三個已經輸入的音節。
        x[:, 5:] *= torch.arange(3, device="cuda") < torch.randint(0, 7, (batch, 1), device="cuda")
        x[:, :5] *= torch.arange(5, device="cuda") >= torch.randint(-6, 6, (batch, 1), device="cuda")
        opt.param_groups[0]["lr"] = .00007 * (.6 + .4 * math.cos(math.pi * step / steps))
        opt.zero_grad(set_to_none=True)
        logits = model(x)
        prior = teacher(x)
        kl = F.kl_div(logits.log_softmax(-1), prior.softmax(-1), reduction="batchmean")
        loss = F.cross_entropy(logits, target, reduction="none").mean() + 3 * kl
        loss.backward()
        opt.step()
        if (step + 1) % 200 == 0:
            print(step + 1, loss.item(), flush=True)

    path = OUT / "particle-context.pt"
    torch.save(dict(sounds=list(model.sid), step=steps, counts=model.counts,
                    weights={k: t.half().cpu() for k, t in model.state_dict().items()}), path)
    print(path)


if __name__ == "__main__":
    train()
