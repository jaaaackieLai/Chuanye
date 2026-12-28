"""同時學習「在、再」的差距，只更新「再」以保留前文中的「在」。"""
import numpy as np
import torch

from phonetic import NORMAL, OUT, ROOT, corpus, exclude, vocab
from phonetic_data import SOURCES, WEB
from phonetic_net import load
from train_homophone_head import features, sample, tune
from train_stability import held_out


# 保留探索時的抽樣順序，各組字向量獨立學習。
SOUNDS = (
    "ㄗㄞˋ ㄉㄜ˙ ㄕˋ ㄏㄜˊ ㄓㄠˋ ㄒㄧㄝˇ ㄏㄟ ㄧˇ ㄧㄡˊ ㄗㄨㄛˋ ㄒㄧㄤˋ ㄧˋ ㄒㄧㄣ ㄧㄡˋ ㄅㄢˇ ㄕˊ ㄓ "
    "ㄐㄧ ㄧ ㄓㄨˋ ㄩˇ ㄒㄧㄥˋ ㄆㄧㄥˊ ㄔㄨㄢˊ ㄑㄧ ㄌㄠˇ ㄍㄨㄥ ㄐㄩ ㄌㄧㄠˋ ㄨˇ ㄌㄧˇ ㄧㄡˇ ㄩˋ "
    "ㄇㄧㄥˊ ㄔㄨ ㄏㄨㄛˋ ㄌㄧㄤˋ ㄑㄧㄥˊ ㄔㄤˊ ㄒㄧㄥ ㄔㄨˋ ㄐㄧㄡˋ ㄧㄠˋ ㄔㄥˊ ㄍㄨˇ ㄉㄧˋ ㄉㄧㄢˋ ㄐㄧㄚ ㄓㄥˋ"
).split()
SOUND = "ㄗㄞˋ"


def calibration_batches(model):
    """在相同語料的訓練區取出目標字後方還有兩個音節的片段。"""
    raw = vocab()
    symbols = np.array([raw["chars"][cid] for cid, _ in raw["tokens"]])
    lut = np.array([sid for _, sid in raw["tokens"]])
    target = lut == model.sid[SOUND]
    held = held_out([*ROOT.glob("tests/phonetic-*.tsv"), *ROOT.glob("tests/articles/stream-*.tsv")])
    blocked = exclude([s for s in held if len(s) >= 4])
    rng = np.random.default_rng(594051)
    for source in WEB + [SOURCES[i] for i in (2, 1, 0)]:
        data = corpus(source)
        data = data[len(data)//5:]
        positions = np.flatnonzero(target[data])
        rng.shuffle(positions)
        for width in (3, 5, 7, 9):
            pool = []
            for i in positions[:15000]:
                if i < width-1 or i+3 > len(data):
                    continue
                row = data[i-width+1:i+3]
                if row.min() < 2:
                    continue
                text = "".join(symbols[row]).translate(NORMAL)
                if text in held or blocked(text):
                    continue
                pool.append(lut[row])
                held.add(text)
                if len(pool) == 512:
                    break
            if pool:
                yield torch.from_numpy(np.stack(pool)).long()


@torch.no_grad()
def projection(model):
    """保留後續音節帶來的分數差，同時限制目標字剛輸入時的分數變動。"""
    last, body = [], []
    for x in calibration_batches(model):
        width = x.size(1)-2
        for after in range(3):
            h = model.output(model.encoder(model.sound(x[:, :width+after])))
            (last if after == 0 else body).append(h[:, width-1])

    def moment(batches):
        values = torch.cat(batches).numpy().astype(np.float64)
        return values.T @ values / len(values)

    print("calibration", sum(len(x) for x in last))
    # 最小平方法。對剛輸入的字施加十倍懲罰，對角項避免矩陣接近奇異。
    a = moment(body) + .03*np.eye(model.char.embedding_dim)
    return np.linalg.solve(a + 10.*moment(last), a)


def int8_row(v):
    """依照封裝的逐列縮放規則往返 INT8。"""
    scale = np.float32(max(np.max(np.abs(v)), 1e-8)/127.)
    return scale*np.rint(v/scale).clip(-127, 127).astype(np.float64)


def train():
    torch.set_num_threads(2)
    model = load(OUT/"head-paired.pt").requires_grad_(False).cuda()
    seed = 9311197
    data = features(model, sample(model, SOUNDS, seed), [SOUND], seed, paired=True)
    print(SOUND, len(data[SOUND][0]))
    ids, vectors = tune(model, data[SOUND], SOUND, "在再", 173205, hard_sounds=SOUNDS)
    learned = dict(zip(ids.tolist(), vectors.half().float().cpu().numpy(), strict=True))
    model.cpu()
    transform = projection(model)
    rows = model.char.weight.numpy()

    def shift(char):
        i = model.cid[char]
        base = int8_row(rows[i])
        return int8_row(base + transform @ (int8_row(learned[i])-base)) - base

    # 把兩個同音字的相對差距移到「再」。不改變「在」讀取前文的結果。
    i = model.cid["再"]
    rows[i] = int8_row(rows[i]) + (shift("再") - shift("在"))
    # 保留單精度的縮放值，避免封裝前再經過一次半精度取整。
    torch.save(dict(width=model.width, vocab=model.vocab, weights=model.state_dict()), OUT/"head-zai.pt")


if __name__ == "__main__":
    train()
