"""清理語料 -> build/{subs,wiki}.{train,dev,test}.txt；每行一段連續漢字。
用法: 02_corpus.py subs | wiki <part> <nparts> | web <檔案 0/1> <part> <nparts>"""
import gzip, pathlib, re, sys, zlib
ROOT = pathlib.Path(__file__).resolve().parent.parent
FIX = str.maketrans("裏着爲衆綫麽啓喫羣牀峯竈鑑僞", "裡著為眾線麼啟吃群床峰灶鑒偽")
LI = re.compile(r"([這那哪心家屋車城夢手眼嘴房店校夜])里(?!程|長|民|斯|德|亞|拉|昂|昌|奧|茲|克|面積)|(?<![公英海華千百十萬兩幾一二三四五六七八九鄰])里(面|頭|邊)")
CANTO = re.compile("[嘅咗喺啲嚟冇佢哋嗰唔咁]")
RUN = re.compile("[\u4e00-\u9fff]+")
TAG = re.compile(r"\{[^}]*\}|<[^>]*>")
memo = {}
def big5(ch):
    v = memo.get(ch)
    if v is None:
        try: ch.encode("big5"); v = True
        except UnicodeEncodeError: v = False
        memo[ch] = v
    return v
def clean(s):
    s = s.translate(FIX)
    return LI.sub(lambda m: (m.group(1) or "") + "裡" + (m.group(2) or ""), s)
# 兩岸轉換殘留與台灣慣用字；訓練與評測文字使用同一套正規化
NORM = [(re.compile(a), b) for a, b in [
    ("臺", "台"), ("甚麼", "什麼"), ("甚至於", "甚至"), ("註意", "注意"), ("隻是", "只是"), ("隻有", "只有"), ("隻要", "只要"), ("隻能", "只能"), ("准備", "準備"),
    ("周末", "週末"), ("[纔]", "才"), ("頭發", "頭髮"), ("理發", "理髮"), ("胡子", "鬍子"), ("面包", "麵包"), ("制作", "製作"), ("制造", "製造"), ("尸體", "屍體"), ("攜助", "協助"),
    ("(?<=[一二三四五六七八九十這那幾上下兩])周(?=[年天日一二三四五六內前後的了]|$)(?!年)", "週"), ("家伙", "傢伙"), ("放松", "放鬆"), ("輕松", "輕鬆"), ("松了", "鬆了"), ("松開", "鬆開")]]
# 每個字都在 Big5 內、但在台灣正體幾乎不會這樣用的簡體寫法
SIMP = re.compile("[儿么愿并]|(?<![皇太王母天影歌封女國帝])后(?![宮妃羿冠座土稷])|(?<![淳單])于(?!是乎)|(?<![茶])几(?!案)|干(?=[什嘛的掉了活嗎得過杯淨凈燥脆])|[家國心城屋車手眼夜]里(?=$|[的有沒是人])|(?<![海公英鄰千百萬十])里面|怎樣么|云(?=[彩層端霄])|(?<![鬼])丑(?=[陋聞八惡])|余(?=下|生|地)|征(?=求|兆)|采(?=取|用|訪)|系(?=著|上)|咸(?=的|魚)|谷(?=歌)|范(?=圍)|借口|郁(?=悶)|鐘(?=情|愛)|冲|凈|决|况|决|减|凑|沈默")
FIXS = [(re.compile(a), b) for a, b in [("么(?!兒|妹|女|子|叔|弟)", "麼"), ("儿", "兒"), ("愿", "願"), ("并", "並"), ("(?<![皇太王母天影歌封女國帝])后(?![宮妃羿冠座土稷])", "後"),
    ("(?<![淳單姓])于", "於"), ("(?<!茶)几(?!案)", "幾"), ("干(?=[什嘛的掉了活嗎得過])", "幹"), ("干(?=[杯淨凈燥脆])", "乾"), ("余(?=下|生)", "餘"), ("采(?=取|用|訪)", "採"),
    ("征(?=求|兆)", "徵"), ("范(?=圍)", "範"), ("借口", "藉口"), ("(?<=[一二兩三四五六七八九十幾這那每])只(?!是|有|要|能|會|不|想|好)", "隻"), ("沈默", "沉默"), ("凈", "淨")]]
AMB = re.compile("[里干松云谷斗系征制胡咸郁尸丑沖划卷准佣舍困折杰御据愈岳致扎栗朴涂]|冲|决|况|减|凑|(?<=[吃煮碗包])面")
def norm(s):
    s = clean(s)
    for a, b in FIXS: s = a.sub(b, s)
    for a, b in NORM: s = a.sub(b, s)
    return s
def split_of(key):
    h = zlib.crc32(key.encode("utf-8")) % 200
    return "dev" if h == 0 else "test" if h == 1 else "train"
kind = sys.argv[1]
if kind == "subs":
    import random
    raw = [TAG.sub("", l.strip()) for l in gzip.open(ROOT / "third_party/corpus/opensub_zh_TW.txt.gz", "rt", encoding="utf-8", errors="ignore")]
    n = len(raw)
    text = [(clean if "legacy" in sys.argv else norm)(x) for x in raw]
    runs = [RUN.findall(x) for x in text]
    big = [all(big5(c) for r in rs for c in r) for rs in runs]
    mark = [(not b) or bool(SIMP.search(r)) for b, r in zip(big, raw)]
    # 簡體是整部片混入的：前後 100 行內可疑比例超過 4% 就整段捨棄
    acc = [0]
    for m in mark: acc.append(acc[-1] + m)
    dense = [(acc[min(n, i + 101)] - acc[max(0, i - 100)]) / (min(n, i + 101) - max(0, i - 100)) > 0.04 for i in range(n)]
    ok = [bool(r) and b and not CANTO.search(t) for r, b, t in zip(runs, big, text)]
    good = [o and not m and not d for o, m, d in zip(ok, mark, dense)]                       # 情境評測只取完全沒有疑慮的區段
    train = [o and not ((d or m) and AMB.search(t)) for o, m, d, t in zip(ok, mark, dense, text)]
    legacy = "legacy" in sys.argv                                                             # 對照組：v1.0.0 的清理方式，但同樣排除情境句
    # 以 500 行為區塊切出兩組對話情境（A 調整用、B 最終驗證用），其餘訓練
    pool = ["AB"[h] if (h := zlib.crc32(b"blk%d" % (i // 500)) % 30) < 2 else "" for i in range(n)]
    held, rng = set(), random.Random(11)
    for g in "AB":
        idx = [i for i in range(0, n - 6, 6) if all(pool[j] == g and good[j] for j in range(i, i + 6)) and sum(len(x) for j in range(i, i + 6) for x in runs[j]) >= 24]
        rng.shuffle(idx)
        with open(ROOT / f"build/{'legacy' if legacy else 'scene'}.{g}.txt", "w", encoding="utf-8", newline="\n") as f:
            k = 0
            for i in idx:
                key = tuple("".join(runs[j]) for j in range(i, i + 6))
                if key in held: continue
                held.add(key); k += 1
                f.write("\t".join(text[j] for j in range(i, i + 6)) + "\n")
                if k == 4000: break
        print("scenes", g, k, "of", len(idx))
    used = {x for t in held for x in t if len(x) >= 5}          # 其他片重複出現的同一句也不得進訓練
    kept = 0
    with open(ROOT / ("build/legacy.train.txt" if legacy else "build/subs.train.txt"), "w", encoding="utf-8", newline="\n") as f:
        for i in range(n):
            if (ok[i] if legacy else train[i]) and not pool[i] and "".join(runs[i]) not in used: f.write("\n".join(runs[i]) + "\n"); kept += 1
    print("lines", n, "marked", sum(mark), "dense-dropped", sum(dense), "train", kept)
elif kind == "web":
    # 台灣網頁文字 (zh_TW C4)：整份過濾簡體與垃圾內容，句子去重
    import pyarrow.parquet as pq
    fidx, part, nparts = map(int, sys.argv[2:5])
    f = pq.ParquetFile(ROOT / f"third_party/corpus/c4_train-0000{fidx}.parquet")
    SPAM = re.compile("娛樂城|博弈|百家樂|外送茶|援交|情趣|成人|約炮|色情|做愛|無碼|運彩|老虎機|威而鋼|壯陽|當舖|借錢|徵信社|酒店經紀")
    out = {k: open(ROOT / f"build/web{fidx}{part}.{k}.txt", "w", encoding="utf-8", newline="\n") for k in ("train", "dev", "test")}
    seen, chars, docs, kept = set(), 0, 0, 0
    for g in range(part, f.num_row_groups, nparts):
        for t in f.read_row_group(g, columns=["text"]).column(0).to_pylist():
            docs += 1
            if len(SPAM.findall(t)) >= 2: continue
            sents = [x for x in re.split("[。！？!?\n]", t) if x.strip()]
            han = sum(len(x) for x in RUN.findall(t))
            if han < 60 or sum(bool(SIMP.search(x)) or not all(big5(c) for r in RUN.findall(x) for c in r) for x in sents) > 0.05 * len(sents): continue
            kept += 1; o = out[split_of(t[:200])]
            for x in sents:
                if SIMP.search(x) or CANTO.search(x): continue
                runs = RUN.findall(norm(x)); key = hash("".join(runs))
                if not runs or key in seen or sum(map(len, runs)) < 4 or not all(big5(c) for r in runs for c in r): continue
                seen.add(key); o.write("\n".join(runs) + "\n"); chars += sum(map(len, runs))
    print("web", fidx, part, "docs", docs, "kept", kept, "chars", chars)
else:
    import pyarrow.parquet as pq
    part, nparts = int(sys.argv[2]), int(sys.argv[3])
    f = pq.ParquetFile(ROOT / "third_party/corpus/wiki_zhtw_1.parquet")
    out = {k: open(ROOT / f"build/wiki{part}.{k}.txt", "w", encoding="utf-8", newline="\n") for k in ("train", "dev", "test")}
    chars = 0
    for g in range(part, f.num_row_groups, nparts):
        for r in f.read_row_group(g, columns=["id", "text"]).to_pylist():
            o = out[split_of(r["id"])]
            for s in re.split("[。！？\n]", norm(r["text"])):
                runs = RUN.findall(s)
                if runs and all(big5(c) for x in runs for c in x):
                    o.write("\n".join(runs) + "\n"); chars += sum(map(len, runs))
    print("wiki part", part, "chars", chars)
