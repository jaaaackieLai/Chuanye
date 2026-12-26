"""用獨立同音句對微調川頁的字級模型。原文與競爭句都只看到當前音節。"""
import argparse
import math
import random
import re
import time
from itertools import product
from pathlib import Path

import numpy as np
import torch
from torch.nn import functional as F

from phonetic import NORMAL, OUT, ROOT, dataset
from phonetic_lm import char_ids, export, restore
from train_contrast import encode, inputs, pair_cost, ranking_loss


# 每列為前文、原詞、同音競爭詞、後文。保留競爭詞在不同情境下的正確用法。
CONTRASTS = """
寄出前請 下載後請 麻煩 幫忙 可否 請他 請同事 記得 等下 幫忙再 可以再 請先 請重新 晚點再 收到後再 拜託 先把照片存好再 回去再 有空再|傳|船|原圖 原本的照片 原始檔 原稿 原件 原來的資料 原版圖片 原檔案 文件 附件 給大家 一份過來 照片
輪 渡 客 漁 貨 小 木 運輸 這艘 那艘 一艘 一條|船|傳|離港 開了 上的人 停在港口 靠岸 的位置 上面
所有 這些 聘請 培訓 招募 本國 外籍 資深 海上救援 全體|船員|傳原|上岸 休假 下船 報到 受傷 獲救 名單
轉寄後 請 你能不能 之後 我會 晚上 改天 下週 有時間就 等收到通知 到時候 下載完 確認完畢 回到公司 明早 明天 回來|再|在|傳一次 傳圖片 傳給他 寄一份 一起吃飯 出發 打電話 聯絡 回覆 試一次 補上 拿過來 說一遍 通知我
他一直 現在 剛才 同事 大家 從前 目前 朋友 還 正|在|再|傳送資料 傳球 打電話 開會 工作 排隊 說話 回信 辦公室
麻煩 工人 幾個人 合力 一起 請人 幫忙 找人 兩人 大家合力 需要人手來|抬|台|桌子 沙發 家具 箱子 冰箱 進去 上樓 出來 到樓上 到樓下 一下
前面 那邊 我們 以前 昨天 想要 還是 一起 之前 平常 都是 過去 想 先 剛才 別忘了|坐|做|哪個位置 哪一排 哪班車 末班車 後座 前排 捷運 火車 客運 車子 旁邊 下來
我們 朋友 大家 你們 你 他 小朋友 老師 下班 週末 昨天|做|坐|功課 運動 報告 生意 家事 計畫 工作 實驗
加了 少放 加點 廚房裡的 這包 買一包 倒入 撒上 放點 加一匙 放一些|鹽|言|和胡椒 調味 就好 進鍋裡 太多了 巴 水
記者 廠商 用戶 作者 主持人 觀眾 我們 希望大家 可以 現場 先 提供 免費 歡迎|試打|是打|新機 文字 看看 這款 輸入法 一下 幾個字
圖書 借書 本書 雜誌 期刊 一般圖書 這本小說 本次 可以延長 圖書館規定 每冊|借期|戒騎|是一個月 是兩週 是多久 最多 可以延長 已滿 到期
充分混合後 實驗時 配製 杯中的 加入 透明的 稀釋 取出 倒入 這瓶 酸性|溶液|融業|顏色 體積 兩滴 中 之後 放涼 混合物
使用 選了 這兩 折斷一 送他一 我有一 買了一 借我一 這 那 另一|支|隻|筆 手機 球拍 鉛筆 雨傘 牙刷 毛筆
看見一 養了一 這 那 另外一 找到一 有一|隻|支|小狗 黑貓 鳥 老鼠 蝴蝶
幾天前 後來 早年 畢業後 姐姐 妹妹 她 決定 女兒 親戚 去年|嫁到|架到|外地 台中 南部 北部 海外 山區 國外
粗心 這封信 他把包裹 你有沒有 竟然 不要 地址寫錯就會 是不是 不小心 又|寄錯|記錯|地址 收件人 人了 信箱 包裹 信件
他可能 我一定 應該是 不小心 我好像 千萬別 不能 肯定是|記錯|寄錯|時間 名字 日期 號碼 價錢 順序
寫好之後請 我打算 我要 打算再 請幫忙 麻煩你 我們需要 請大家 之後請 請記住 今天就|寄一封|記憶風|信 電子郵件 通知 邀請函 郵件
我還 他還 希望 能夠 儘量 需要 嘗試 無法 必須 應該|記憶|寄意|這個單字 所有內容 大量資訊 新的詞彙 一串數字 那個畫面
我們 今天 他 你 爸爸 每天 姊姊 大家 早點 可以 能不能|叫|覺|醒我 醒他 一輛車 一份餐 大家回來
你也 可能 讓人 令人 大家 都 開始 我一直|覺得|叫得|合理 正常 開心 方便 有用 無聊 很累
全部 這份工作 新計畫 詳細內容 活動內容 教學 暫時 改成 接下來|由|游|大家處理 學校安排 老師負責 公司提供 他決定 我來做
員工 外出 工作時 操作時 請大家 必須 記得 要求 進門前 進場前|戴|帶|眼鏡 安全帽 口罩 手套 帽子 手錶 頭盔
在家 在外面 在公司 在學校 在這裡 在圖書館|待|呆|一會兒 了一天 半天 一整天 三個月 一段時間
第一步 怎麼 然後 開始 先 學習 練習 數學 題目 再 直接 請你 這一步|列式|烈士|子 計算 解答 說明 就知道 求解 比較快
安靜 小心 慢慢 仔細 悄悄 默默 輕輕 靜靜 耐心|地|的|聽著 觀察 等待 走開 看書 想著 站著 說話
"""


def drills():
    for line in CONTRASTS.strip().splitlines():
        left, good, bad, right = line.split("|")
        for a, b in product(left.split(), right.split()):
            yield a + good + b, a + bad + b


def held_out(paths):
    refs = [x.text for name in ("dev", "devsplit", "own", "ctx", "forum", "split", "regress", "articles")
            for x in dataset(name)]
    for p in [ROOT/"tests/phonetic-fresh.tsv", *paths]:
        for line in p.read_text("utf8").splitlines():
            if line and not line.startswith("#"):
                refs.extend(re.findall("[一-鿿]+", line.split("\t")[0]))
    return {s.translate(NORMAL) for s in refs}


def examples(held, seed):
    spans = {s[i:i+5] for s in held for i in range(len(s)-4)}
    rng = random.Random(seed)

    def allowed(s):
        s = s.translate(NORMAL)
        return s not in held and not any(s[i:i+5] in spans for i in range(len(s)-4))

    def lines(name):
        with (OUT/name).open(encoding="utf8") as f:
            for line in f:
                yield line.strip().split("\t")

    def accepted(a, b):
        return len(a) == len(b) and 2 <= len(a) <= 24 and a.translate(NORMAL) != b.translate(NORMAL) and allowed(a) and allowed(b)

    # 對比第一次出現分歧的音節，以及後方一到三個音節。讓需要後文的修正也參與訓練。
    for kind, source in (("general", lines("rivals.tsv")), ("domain", lines("domain.tsv")),
                         ("writing", lines("writing.tsv")), ("practice", drills())):
        pairs = {}
        for a, b in source:
            if kind == "general" and rng.random() > .28:
                continue
            if not accepted(a, b):
                continue
            i = next(i for i, (c, d) in enumerate(zip(a, b)) if c != d)
            ends = [len(a)] if kind == "general" else []
            if kind == "general":
                ends.append(min(len(a), i+1+rng.randint(1, 3)))
            else:
                ends.extend(range(i+1, min(i+4, len(a))+1))
            for j in ends:
                if accepted(a[:j], b[:j]):
                    pairs[a[:j] + "\t" + b[:j]] = None
        yield kind, pairs


def train(args):
    if not torch.cuda.is_available():
        raise RuntimeError("需要 CUDA")
    torch.manual_seed(args.seed)
    rng = np.random.default_rng(args.seed)
    model, chars, _ = restore(OUT/"compact-writing-2000.pt")
    model.cuda()
    print(torch.cuda.get_device_name(), args, flush=True)
    cid = char_ids(chars)
    batches = {}
    for kind, pairs in examples(held_out(args.exclude), args.seed):
        groups = encode(pairs, cid)
        sizes = np.array([len(g) for g in groups])
        print(kind, int(sizes.sum()), flush=True)
        batches[kind] = (groups, sizes / sizes.sum())

    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, betas=(.9,.98), weight_decay=.05, fused=True)
    start = time.monotonic()
    for step in range(1, args.steps+1):
        kind = ("practice", "general", "domain", "general", "writing", "general", "practice", "general")[step % 8]
        groups, probs = batches[kind]
        group = groups[rng.choice(len(groups), p=probs)]
        y = group[torch.randint(len(group), (args.batch,), device="cuda")].long().flatten(0, 1)
        opt.param_groups[0]["lr"] = args.lr * min(step/120, 1.) * (.55+.45*math.cos(math.pi*step/args.steps))
        opt.zero_grad(set_to_none=True)
        with torch.autocast("cuda", dtype=torch.bfloat16):
            logits = model(inputs(y))
        if kind == "general":
            loss = ranking_loss(logits, y)
        else:
            # 用原文和競爭句在末字之前的差異數近似改字風險。這裡沒有使用實打歷史。
            edits = (y[::2, :-1] != y[1::2, :-1]) & (y[::2, 1:] != 0)
            margin = 4. + 1.5 * edits.sum(1).clamp(max=3)
            a, b = pair_cost(logits, y).unbind(1)
            loss = .45 * F.softplus((a-b+margin)*.55).mean()
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1., error_if_nonfinite=True)
        opt.step()
        del logits
        if step % 200 == 0:
            print(step, kind, round(float(loss.detach()), 4), round(time.monotonic()-start, 1), flush=True)
        if step % 800 == 0 or step == args.steps:
            path = OUT/f"{args.name}-{step}.pt"
            model.save(path, chars, step)
            export(path, path.with_suffix(".bin"))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--name", default="stable-balanced")
    p.add_argument("--steps", type=int, default=1600)
    p.add_argument("--batch", type=int, default=64)
    p.add_argument("--lr", type=float, default=.000045)
    p.add_argument("--seed", type=int, default=9202)
    p.add_argument("--exclude", type=Path, nargs="+", required=True)
    train(p.parse_args())
