"""從既有繁中訓練語料擷取少見同音詞的真實上下文，平衡不同詞的出現次數。"""
from collections import defaultdict
from random import Random
import ahocorasick
import numpy as np
from phonetic import OUT, dataset, corpus, vocab as read_vocab
from phonetic_data import SOURCES, WEB, EXTRA
from phonetic_usage import prepare


# 容易混淆的詞。右側只作為左側出現在真實上下文時的競爭選項。
# 雙方都具有常見用法時，也從相反方向取樣。
GROUPS = """
權限 全線
副理 富禮
副總 附總
副手 復手
權利 權力
機率 幾率
畫質 話誌 話至 畫至
音質 音值
畫素 畫訴
畫面 話面
拍照 拍兆
重置 重製
下載 下在
反映 反應
部署 不屬 佈署
解釋器 解釋氣
編譯器 編譯氣
伺服器 伺服氣
瀏覽器 瀏覽氣
機器 機氣
軟體 軟提
模板 模版
泛型 犯行
函式 韓式
介面 界面
程式 城市
儲存 除存
雲端 云端
帳號 賬號
資料 自療
快取 快娶
眉角 沒繳
眉毛 沒毛
標記 標計
公事 公式
收件人 收建人
對象 對向
名義 民意
人事 人士
連結 連接
玩具 完具
試打 是打
試用 適用
驗證 驗正
受苦 瘦苦
受傷 瘦傷
受到 瘦到
遭受 遭瘦
瘦身 受身
瘦了 受了
上線 上限
下線 下限
近視 進士
進食 禁食
應用 硬用
報怨 抱怨
復健 附件
儘管 盡管
濃度 農度
溫度 溫渡
實驗 食鹽
機器人 機氣人
琴聲 禽聲
彈琴 談琴
彈奏 談奏
樂曲 月曲
借期 屆期
借書 屆書
植物 職務
說明 說名
作業 做業
作用 做用
製作 製做
做法 作法
起床 啟床
舞蹈 武導
樹木 數目
溪邊 西邊
溪水 吸水
海邊 海編
化石 話時
種植 重職
嫁到 架到
失主 施主
藥物 要務
吃藥 吃要
用藥 用要
肩膀 肩榜
稻子 道子
奶奶 乃乃
瑜伽 瑜珈
再等 在等
在家 再加
再看 在看
再做 在做
再試 在世
再說 在說
再來 在來
再後來 在後來
再想 在想
豆腐 豆夫
一句 一具
一章 一張
一棵 一顆
一座 一做
一首 一手
"""
def generate():
    vocab = read_vocab()
    readings = defaultdict(set)
    for c, sid in vocab['tokens']:
        readings[vocab['chars'][c]].add(sid)
    terms = defaultdict(set)
    for row in GROUPS.strip().splitlines():
        words = row.split()
        for w in words:
            terms[w].update(x for x in words if x != w and len(w) == len(x) and all(readings[a] & readings[b] for a,b in zip(x,w)))
    automaton = ahocorasick.Automaton()
    for w,others in terms.items():
        if others:
            automaton.add_word(w,(w,sorted(others)))
    automaton.make_automaton()
    codes = np.asarray([ord(vocab["chars"][c]) if c>1 else 124 for c,_ in vocab["tokens"]],dtype="<u4")
    rng = Random(993)
    seen = defaultdict(int)
    groups = defaultdict(list)
    for name in EXTRA[:1]+WEB+[SOURCES[2],SOURCES[3]]:
        data = corpus(name)
        for start in range(0,len(data),1_000_000):
            s = codes[data[start:start+1_000_000]].tobytes().decode("utf-32-le")
            for end,(word,others) in automaton.iter(s):
                i,j=end+1-len(word),end+1
                left=s[max(0,i-rng.randint(3,11)):i].split("|")[-1]
                right=s[j:j+rng.randint(1,7)].split("|")[0]
                if len(left)+len(right)<2:
                    continue
                seen[word]+=1
                k=rng.randrange(seen[word])
                if k>=480:
                    continue
                ex=(left+word+right,left+rng.choice(others)+right)
                if len(groups[word])<480:
                    groups[word].append(ex)
                else:
                    groups[word][k]=ex
        print(name,len(groups),sum(map(len,groups.values())))
    held=[x.text for group in ("dev","devsplit","own","ctx","forum","split","regress","articles") for x in dataset(group)]
    pairs=prepare([ex for group in groups.values() for ex in group],held)
    print("valid",len(pairs))
    (OUT/"domain.tsv").write_text("".join(f"{a}\t{b}\n" for a,b in pairs),"utf8")


if __name__=="__main__":
    generate()
