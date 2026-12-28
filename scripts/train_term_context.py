"""微調字級模型在專有名詞及同音普通詞之間的分數差。"""
from copy import deepcopy
from itertools import product
import math

import numpy as np
import torch
from torch.nn import functional as F

from phonetic import NORMAL, OUT, ROOT
from phonetic_lm import char_ids, export, restore
from train_contrast import encode, inputs, pair_cost
from train_stability import held_out

# 訓練字、前文、正解、同音競爭寫法、後文。底線表示尚未輸入後文。
PATTERNS = """
昊|演員 主演 新人 電影 找來 最愛 看到 最近支持 我推薦 喜歡 男主角 影迷期待 恭喜 邀請 今天見到 請問 受訪的是 提到 導演選了 男星|陳昊森|陳浩森 陳皓森|_ 主演 演的 拍戲 的海報 上台 演出 接受訪問 的作品
友|我要 幫我 記得 這則貼文 借我 我想 先幫忙 留言區 記得幫忙 底下有人說 這個我要 這條新聞 下面回覆 在這邊 快來 就在這裡 我也要 跟著大家 網友留言 有人寫|留友看|留有看|_ 一下 吧 啊 再回來 的留言
友|至今 至少 至少要 手邊 也 還 我們 已經 希望你 每人 他家 目前 後院 公司 依然|留有|留友|紀錄 空間 餘地 證據 副本 照片 時間
貸|房貸車貸 加上學貸 每月還款 根本 網友自嘲 一身負債 欠款變成 連信貸都算上 理財版熱議 薪水不夠還 卡債加房貸 背債到 這個梗叫 怎麼貸到 貸款族自嘲 這個迷因叫 鄉民戲稱 繳款繳到 薪水全繳貸款了真是|六貸同堂|六代同堂|_ 的梗 的日子 怎麼還 太沉重 了
貸|家族 祖孫 這一家 家中 高齡人瑞 老人家 百歲人瑞 全家 村裡第一戶 族譜 家人團聚 祖厝 全村首例 子孫滿堂 這戶人家 大家族 膝下兒孫 兒孫滿堂 家庭和樂|六代同堂|六貸同堂|_ 的照片 的全家福 真難得 的家族
貸|老爺爺 百歲阿祖 老婦人 曾祖父 曾祖母 老祖母 阿嬤 阿公 九旬阿公 長壽的阿公 高齡的長輩 百歲的外婆 幸福的人瑞 鄰居一大家子 老先生家裡 農曆年全家 再添曾孫 這家人 老宅裡 大年初二 老家過年 第六代出生 喜迎玄孫 古厝住著 恭喜阿公 跨越百年 祖宗祠堂 祖先牌位 子子孫孫 壽宴上全家 村裡的長壽家庭 福氣滿滿 太公高壽 爺爺高壽 人丁興旺 生日宴會 家族聚餐 全家人齊聚一堂|六代同堂|六貸同堂|_ 的 呢 了
貸|自嘲是 講個笑話叫 貸款繳到 還錢還到 網路流行語是 網路笑話 銀行打來說 同事開玩笑說 最近很紅的梗 被戲稱為 新梗叫 有人笑稱 每天被催款 大家開玩笑稱 這首打油詩叫 網路迷因 銀行裡的梗 他苦笑著說 上班族的負債 現代人的壓力 諧音梗 現在流行講 有房又買車 信貸加學貸 身上揹著 太多分期付款 信用卡還不完 我也欠了好多錢 一身卡債 存款歸零還欠錢 貸款利息算起來 新聞說是負債族|六貸同堂|六代同堂|_ 的 呢 了
"""


def pairs():
    held = held_out([*ROOT.glob("tests/phonetic-*.tsv"), *ROOT.glob("tests/articles/stream-*.tsv")])
    held.update(s[:i] for s in list(held) for i in range(4, len(s)))
    result = {}
    for line in PATTERNS.strip().splitlines():
        focus, left, good, other, right = line.split("|")
        for a, b, c in product(left.split(), other.split(), right.split()):
            x = a + good + c.strip("_")
            y = a + b + c.strip("_")
            if x.translate(NORMAL) not in held and y.translate(NORMAL) not in held:
                result.setdefault(focus, {})[x + "\t" + y] = None
    return result


def tune(teacher, cid, data, letters, steps, rate, gap, discount):
    model = deepcopy(teacher)
    rng = np.random.default_rng(3121)
    torch.manual_seed(3121)
    batches = encode([line for c in letters for line in data[c]], cid)
    sizes = np.array(list(map(len, batches)))
    weight = model.emb.weight.requires_grad_(True)
    mask = torch.zeros_like(weight)
    indices = [cid[c] for c in letters]
    mask[indices] = 1
    weight.register_hook(lambda grad: grad * mask)
    opt = torch.optim.AdamW([weight], lr=rate, betas=(.9, .98), weight_decay=0., fused=True)
    print(letters, "pairs", sizes.sum(), "steps", steps)
    for step in range(steps):
        batch = batches[rng.choice(len(batches), p=sizes / sizes.sum())]
        y = batch[torch.randint(len(batch), (32,), device="cuda")].long().flatten(0, 1)
        opt.zero_grad(set_to_none=True)
        opt.param_groups[0]["lr"] = rate * (.55 + .45 * math.cos(math.pi * step / steps))
        x = inputs(y)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            old, raw = teacher(x), model(x)
        pos, neg = pair_cost(raw, y).unbind(-1)
        ref_pos, ref_neg = pair_cost(old, y).unbind(-1)
        kl = F.kl_div(raw.float().log_softmax(-1), old.float().softmax(-1), reduction="none").sum(-1)
        # 廣義詞庫已為「六貸同堂」加分。貸款語境只要求較小的額外增益。
        amount = torch.where((y[::2] == cid["貸"]).any(-1), gap * discount, gap)
        loss = F.smooth_l1_loss((neg - pos) - (ref_neg - ref_pos), amount) + 5. * kl[y != 0].mean()
        loss.backward()
        torch.nn.utils.clip_grad_norm_([weight], 1., error_if_nonfinite=True)
        opt.step()
    return indices, weight.detach()[indices]


def train():
    torch.set_num_threads(2)
    teacher, chars, _ = restore(OUT/"homophones-100.pt")
    teacher.requires_grad_(False).eval().cuda()
    cid = char_ids(chars)
    model = deepcopy(teacher)
    data = pairs()
    # 兩組從同一份權重開始，避免修改一組時影響另一組的基準分數。
    for cfg in [("昊友", 60, .0003, 2., 1.), ("貸", 320, .0012, 8., .3)]:
        indices, rows = tune(teacher, cid, data, *cfg)
        model.emb.weight[indices] = rows
    path = OUT/"term-context.pt"
    model.save(path, chars, 380)
    export(path, path.with_suffix(".bin"))


if __name__ == "__main__":
    train()
