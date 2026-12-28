"""固定字表和層數，用兩種語境的同音句微調字級 Transformer。"""
import argparse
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

# 每行為兩段前文、正解、競爭寫法、後文。底線代表空字串。
DRILLS = """
這裡以 台南以 小鎮以 當地以 全國以 村子以 本地以 這座島以 這家以 此地以|美食 小吃 陶瓷 水果 夜市 風景 海鮮 烤鴨 紅茶 溫泉|聞名|文明|_
這座 這個 那個 當年的 古老的 歷史上的|史前 埃及 人類 海洋 工業 農業 古代|文明|聞名|_
大家 一起 校園 政府 環保團體 市場 超市 全民 商店 我們 企業 全球|推動 鼓勵 落實 宣導 響應 提倡 加入|減塑|減速 檢肅|_
學校 餐廳 市府 社區 民眾 海洋 環保 全面|_|減塑|減速|行動 政策 生活 措施 計畫 運動 目標 宣言
車子 汽車 司機 機車 列車 前方路口 進入彎道 行車 轉彎 下坡 開車|應該 記得 請 必須 提早 先 逐漸 慢慢|減速|減塑|_
這些 出土的 精美的 一批 彩色的 古代的 手工 傳統 展出 製作 發現 保存 修復 燒製 收藏|_|陶器|淘氣|_ 碎片 上的 花紋 展覽 作品 製作 與瓷器
弟弟 小狗 小朋友 小孩 寶寶 小貓 妹妹 貓咪|真 也太 有點 非常 好 太 特別 相當|淘氣|陶器|_
以前 大學時 高中的時候 她 他 姐姐 爸爸 我曾經 之前 你 他們也|_|留過|流過|頭髮 長髮 短髮 鬍子 長頭髮 瀏海 馬尾
淚水 雨水 汗水 溪水 河水 清水 血液|_|流過|留過|臉上 臉龐 這裡 村子 地面 皮膚 眼角
把 先把 剩下的 那些 這些 我把 媽媽把 回去把 剛買的|麵 菜 雞蛋 肉 飯 青菜 湯圓 餃子 年糕|煮一煮|主義主 煮一主 主一煮|_
快把 等一下把 先把 晚上把 記得把 用熱水把|_|麵|面|煮熟 煮好 放進去 煮一下 煮開 煮到軟 撈起來
公園的 靠背 桌子 長桌 木桌 車廂 還有 新的 涼亭 長椅 花草|_|和座椅|合作以|_ 的 位置 都 上面 旁邊 之間
我們 希望 能夠 和他們 彼此 雙方 團隊 期待|_|合作|和作|愉快 成功 計畫 的機會 方式 以後 順利 關係
緊急 及時 馬上 盡快 立即 陪他 前往 就近 送醫院 及早 及時去|_|就醫|就一|_ 治療 檢查 的時候 以後 看診
你 一個 我們 每人 這次 原本 現在 今天 早上|_|就一|就醫|個 人 台 場 次 班 杯 塊 點
應該 一定 到底 還 能 真的 剛好 裡面 應該還 這裡 可以|_|放得|放的|下 進去 進來 開 下去 下兩個 下這些東西
桌上 這裡 昨天 他 我 旁邊 地上 門口 角落|_|放的|放得|東西 書 包裹 椅子 箱子 那個 花瓶
活動 目的 我的工作 重點 主要 任務 今天 這次 比賽 最大的樂趣|_|是和|適合|朋友 你們 家人 大家 孩子 同事 同學 他 父母
這個地方 這本書 這個遊戲 這首歌 這個課程 這雙鞋|很 非常 比較 特別 最|適合|是和|_
學校 院子 家裡 公園 農民 在陽台 有人 山坡上 以前|_|種了|重了|很多 幾棵 一些 一排 一棵 一片 幾株
感覺 看起來 好像 真的 體重 我又 最近 行李|_|重了|種了|很多 幾公斤 一點 一些 不少
這是 那是 都是 不是 這本是 還有 也是 明明是 應該是|_|我的|我得|_ 那份 位置 包包 朋友 東西 工作 家人
_ 我喜歡 聽過 歌手 新人 恭喜 這次是 邀請 最近聽 我推薦|_|陳嫺靜|陳嫌竟 陳賢靜 陳嫌靜|_ 的 新歌 演出 唱歌 獲獎 專輯 上台
_ 演員 男主角 我喜歡 這次是 電影 邀請 他和 恭喜 主演|_|曾敬驊|曾靜華 曾敬華 曾靜驊|_ 的 演出 拍戲 主演 新戲 受訪 上台
"""


def drills():
    for row in DRILLS.strip().splitlines():
        left, middle, good, bad, right = row.split("|")
        for a, b, neg, c in product(left.split(), middle.split(), bad.split(), right.split()):
            prefix = (a + b).replace("_", "")
            suffix = c.strip("_")
            yield prefix + good + suffix, prefix + neg + suffix


def train(args):
    torch.manual_seed(1281)
    rng = np.random.default_rng(1281)
    model, chars, _ = restore(OUT / "stable-balanced-800.pt")
    model.cuda()
    cid = char_ids(chars)
    held = held_out([ROOT / "tests/phonetic-homophones.tsv", ROOT / "tests/phonetic-transfer.tsv",
                     ROOT / "tests/phonetic-everyday.tsv", ROOT / "tests/phonetic-particles.tsv",
                     *(ROOT / "tests/articles").glob("stream-*.tsv")])
    pairs = [a + "\t" + b for a, b in drills()
             if a.translate(NORMAL) not in held and b.translate(NORMAL) not in held]
    groups = encode(pairs, cid)
    sizes = np.array(list(map(len, groups)))
    print(torch.cuda.get_device_name(), "pairs", sizes, args, flush=True)

    # 輸入與輸出共用字向量。只更新目標列。關閉權重衰減，以免凍結的列跟著改變。
    teacher = deepcopy(model).eval().requires_grad_(False)
    model.requires_grad_(False)
    weights = model.emb.weight.requires_grad_(True)
    active = [cid[c] for c in args.focus]
    mask = torch.zeros_like(weights)
    mask[active] = 1
    weights.register_hook(lambda grad: grad * mask)
    opt = torch.optim.AdamW([weights], lr=args.lr, betas=(.9, .98), weight_decay=0, fused=True)
    for step in range(1, args.steps + 1):
        group = groups[rng.choice(len(groups), p=sizes / sizes.sum())]
        y = group[torch.randint(len(group), (32,), device="cuda")].long().flatten(0, 1)
        decay = .6 + .4 * math.cos(math.pi * step / args.steps)
        opt.param_groups[0]["lr"] = args.lr * min(1., step / 20) * decay
        opt.zero_grad(set_to_none=True)
        x = inputs(y)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits, base = model(x), teacher(x)

        # 除了拉開正解和競爭句的分數，還要限制其他字的機率偏移。
        pos, neg = pair_cost(logits, y).unbind(1)
        kl = F.kl_div(logits.float().log_softmax(-1), base.float().softmax(-1), reduction="none")
        loss = F.softplus((pos - neg + 9.) * .55).mean() + args.keep * kl.sum(-1)[y != 0].mean()
        loss.backward()
        torch.nn.utils.clip_grad_norm_([weights], 1., error_if_nonfinite=True)
        opt.step()
    print(args.steps, float(loss.detach()), flush=True)
    path = OUT / f"{args.name}-{args.steps}.pt"
    model.save(path, chars, args.steps)
    export(path, path.with_suffix(".bin"))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--name", default="homophones")
    p.add_argument("--steps", type=int, default=100)
    p.add_argument("--lr", type=float, default=.0009)
    p.add_argument("--keep", type=float, default=4.)
    p.add_argument("--focus", default="聞塑陶器留煮麵椅醫種嫺敬驊減")
    args = p.parse_args()
    if not args.focus or args.steps < 1:
        p.error("需要指定訓練用字，至少訓練一步")
    train(args)
