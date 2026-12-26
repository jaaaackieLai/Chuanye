"""管理廣義詞庫 data/lexicon.json，並在建置時套用到語言模型。

  python scripts/lexicon.py check                          檢查格式、注音與重複
  python scripts/lexicon.py add 詞 [--reading 注音] [--wrong 錯字,...] [--over 同音詞,...]
                                                           [--mistyped 注音,...] [--kind 分類]
  python scripts/lexicon.py apply 原始模型 輸出模型         build.py 會自動執行

欄位
  word      正確的詞
  readings  注音；單字（多音字）則列出單獨使用時的主要讀音，各讀音的比例由程式統計
  wrong     同音的錯字：永遠排在後面
  over      同音且也是對的，但比較少用：沒有前後文時，word 排在它前面
  mistyped  常打錯的注音：打錯也會出現 word
  kind      分類"""
import argparse, collections, itertools, json, math, pathlib, sys

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from bpmf import encode, hash_key, tone_variants
from model_file import SYLLABLES, ModelFile

PATH = pathlib.Path(__file__).resolve().parent.parent / "data/lexicon.json"
BASE = PATH.parent.parent / "build/model-base.bin"
KINDS = ("錯字", "成語", "標準字", "搭配", "多音字", "生活", "科技")
FIELDS = ("word", "readings", "wrong", "over", "mistyped", "kind")
NEW_WORD = -8.0         # 三個字以上的詞，log P 至少這麼高
BONUS = 3.0             # 錯字與成語中有 wrong 的詞：另一種寫法一定是錯的
PREFER = 1.0            # 標準字、搭配、有 over 的詞：另一種寫法也可能是對的，只小幅加分
WRONG = -6.0            # 錯字的懲罰；仍留在候選中，選過就會學起來
MISTYPED = 0.0          # 注音打錯時的加減分；check 會確認這個注音沒有別的詞
MIN_READING = 1e-3      # 單字每個讀音的最低比例


def load() -> list:
    return json.loads(PATH.read_text(encoding="utf-8"))["words"]


def save(words: list):
    """一個詞一行，方便比對差異"""
    words = sorted(words, key=lambda w: KINDS.index(w["kind"]))
    rows = [json.dumps({k: w[k] for k in FIELDS if w.get(k)}, ensure_ascii=False) for w in words]
    PATH.write_text('{\n  "words": [\n    ' + ",\n    ".join(rows) + "\n  ]\n}\n", encoding="utf-8", newline="\n")


class Dictionary:
    """模型的詞典，加上「字 -> 讀音」的反查"""

    def __init__(self, model: ModelFile):
        self.model, self.singles = model, collections.defaultdict(list)
        for s in SYLLABLES:
            for e in model.table.get(hash_key([encode(s)]), ()):
                if len(model.words[e[0]]) == 1: self.singles[model.words[e[0]]].append((s, e))
        for v in self.singles.values(): v.sort(key=lambda x: -x[1][1])

    def readings_of(self, char: str) -> list:
        return [s for s, _ in self.singles.get(char, ())]

    def readings(self, word: str) -> list:
        """詞典中這個詞的讀音，最常用的在前"""
        found = []
        for r in itertools.product(*(self.readings_of(c) for c in word)):
            e = next((e for e in self.model.table.get(hash_key([encode(s) for s in r]), ()) if self.model.words[e[0]] == word), None)
            if e: found.append((e[1], " ".join(r)))
        return [r for _, r in sorted(found, reverse=True)]

    def guess(self, word: str) -> str:
        """由較長的已知詞拼出讀音"""
        out, i = [], 0
        while i < len(word):
            for n in range(min(6, len(word) - i), 0, -1):
                r = self.readings(word[i:i + n]) if n > 1 else self.readings_of(word[i])[:1]
                if r: out.append(r[0]); i += n; break
            else: sys.exit(f"不認得「{word[i]}」，請用 --reading 指定注音")
        return " ".join(out)

    def typeable(self, word: str, reading: str) -> bool:
        s = reading.split()
        return len(s) == len(word) and all(x in self.readings_of(c) for c, x in zip(word, s))


def check(words: list, d: Dictionary) -> list:
    """回傳所有問題；空的表示沒有問題"""
    errors, seen, wrongs = [], {}, {}
    known = {w["word"] for w in words}
    for w in words:
        name = w.get("word", "?")
        def bad(text): errors.append(f"{name}：{text}")
        if set(w) - set(FIELDS) or not w.get("readings"): bad("欄位不正確"); continue
        if w.get("kind") not in KINDS: bad(f"沒有「{w.get('kind')}」這個分類")
        if name in seen: bad("重複")
        seen[name] = w
        for r in w["readings"]:
            if not d.typeable(name, r): bad(f"注音「{r}」和字不符")
        for x in w.get("wrong", ()):
            if x in known: bad(f"錯字「{x}」同時列為正確的詞")
            if x in wrongs: bad(f"錯字「{x}」已屬於「{wrongs[x]}」")
            wrongs[x] = name
            if not any(d.typeable(x, r) for r in w["readings"]): bad(f"錯字「{x}」的注音不同，請改用 mistyped")
        for x in w.get("over", ()):
            if not any(d.typeable(x, r) for r in w["readings"]): bad(f"「{x}」不是同音詞")
        for r in w.get("mistyped", ()):
            s = r.split()
            if len(s) != len(name): bad(f"注音「{r}」的字數不符"); continue
            if not all(d.model.table.get(hash_key([encode(x)])) for x in s): bad(f"注音「{r}」含有打不出來的音")
            other = [d.model.words[e[0]] for e in d.model.table.get(hash_key([encode(x) for x in s]), ())]
            if other: bad(f"注音「{r}」已經是「{other[0]}」")
    return errors


def apply(words: list, d: Dictionary):
    m = d.model
    for w in words:
        word = w["word"]
        if len(word) == 1: continue
        i = m.ids.get(word)
        if i is None: i = m.add_word(word, NEW_WORD if len(word) > 2 else NEW_WORD - 2)
        if w["kind"] in ("標準字", "搭配") or w.get("over"): bonus = PREFER
        else: bonus = BONUS if w.get("wrong") else 0.0
        if bonus and len(word) > 2: m.uni[i] = max(m.uni[i], NEW_WORD)
        weights = {}
        for r in w["readings"]:
            for v, p in tone_variants(word, r, d.readings_of).items(): weights[v] = max(weights.get(v, 0), p)
        for r, p in weights.items():
            entries = m.entries(r)
            mine = next((e for e in entries if e[0] == i), None)
            if mine is None: entries.append(mine := [i, math.log(p)])
            mine[1] += bonus
        for r in weights:
            for e in m.entries(r):
                if m.words[e[0]] in w.get("wrong", ()): e[1] += WRONG
    estimate_readings(d, {w["word"]: w["readings"] for w in words if len(w["word"]) == 1})     # 要在加入打錯的注音之前，免得把它們算成真正的讀音
    for w in words:
        for r in w.get("mistyped", ()): m.entries(r).append([m.ids[w["word"]], MISTYPED])


def estimate_readings(d: Dictionary, main: dict):
    """單字的 P(讀音|字)，不需要人工填寫：詞裡的讀音以詞頻加權統計，單獨使用的次數平分給主要讀音。
    main 是常用多音字 -> 主要讀音；其他字沿用原始模型"""
    m = d.model
    share = collections.defaultdict(collections.Counter)
    codes = {s: encode(s) for v in d.singles.values() for s, _ in v}
    entries = {h: {e[0]: e[1] for e in v} for h, v in m.table.items()}
    M = (1 << 64) - 1
    for i, word in enumerate(m.words):
        if not 1 < len(word) <= 4 or main.keys().isdisjoint(word): continue
        paths = [(0xCBF29CE484222325, ())]                      # 與 bpmf.hash_key 相同的雜湊，逐字延伸以免重算
        for c in word:
            paths = [(((h ^ (codes[s] + 1)) * 0x100000001B3) & M, p + (s,)) for h, p in paths for s, _ in d.singles.get(c, ())]
        found = []
        for h, p in paths:
            h ^= h >> 32; h = (h * 0xD6E8FEB86659FD93) & M; h ^= h >> 32
            e = entries.get(h, {}).get(i)
            if e is not None: found.append((p, math.exp(e)))
        total = sum(p for _, p in found)
        for r, p in found:
            for c, s in zip(word, r): share[c][s] += math.exp(m.uni[i]) * p / total
    for c, top in main.items():
        for s in top: share[c][s] += math.exp(m.uni[m.ids[c]]) / len(top)
        total = sum(share[c].values())
        for s, e in d.singles[c]: e[1] = math.log(max(share[c][s] / total, MIN_READING))


def base_dictionary(src: pathlib.Path = None):
    """還沒套用詞庫的中文模型，預設是 build.py 準備的 build/model-base.bin"""
    return Dictionary(ModelFile((src or BASE).read_bytes()))


def with_lexicon(src: pathlib.Path):
    d = base_dictionary(src)
    words = load()
    errors = check(words, d)
    if errors: sys.exit("data/lexicon.json 有問題：\n  " + "\n  ".join(errors))
    apply(words, d)
    return d


def build(src: pathlib.Path, dst: pathlib.Path, *, compact=False):
    model = with_lexicon(src).model
    blob = model.dump()
    if compact and model.rest[10][-1] < 1 << 20:
        from compact_model import compact as encode_model
        # 讓重排也能識別廣義詞庫中的多字詞。每個詞只保留一次詞號。
        registered = [model.ids[w["word"]] for w in load() if len(w["word"]) >= 2]
        blob = encode_model(blob, registered)
    dst.write_bytes(blob)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--model", type=pathlib.Path, default=BASE, help="原始模型（執行 build.py 後就會有）")
    sub = ap.add_subparsers(dest="command", required=True)
    sub.add_parser("check")
    p = sub.add_parser("add"); p.add_argument("word"); p.add_argument("--kind", choices=KINDS, default="生活")
    p.add_argument("--reading"); p.add_argument("--wrong", default=""); p.add_argument("--over", default=""); p.add_argument("--mistyped", default="")
    p = sub.add_parser("apply"); p.add_argument("src", type=pathlib.Path); p.add_argument("dst", type=pathlib.Path)
    a = ap.parse_args()
    if a.command == "apply": return build(a.src, a.dst)
    words, d = load(), Dictionary(ModelFile(a.model.read_bytes()))
    if a.command == "add":
        w = next((w for w in words if w["word"] == a.word), None)
        if w is None: words.append(w := {"word": a.word, "readings": [a.reading or (d.readings(a.word) or [d.guess(a.word)])[0]], "kind": a.kind})
        elif a.reading and a.reading not in w["readings"]: w["readings"].append(a.reading)
        for k in ("wrong", "over", "mistyped"):
            w[k] = list(dict.fromkeys(w.get(k, []) + [x for x in getattr(a, k).split(",") if x]))
        print(json.dumps(w, ensure_ascii=False))
    errors = check(words, d)
    if errors: sys.exit("\n".join(errors))
    if a.command == "add": save(words)
    print(f"{len(words)} 個詞，沒有問題")


if __name__ == "__main__": main()
