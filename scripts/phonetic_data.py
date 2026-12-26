"""從公開繁中語料產生注音與正解。只在標音時讀取川頁的詞庫。"""
import gzip
import argparse
import json
import re
from hashlib import sha256
import numpy as np
import ahocorasick
from lexicon import with_lexicon
from phonetic import CORPUS, ROOT, OUT, dataset, exclude

SOURCES = ["dcard.json", "PTT_Corpus_board_38_count_20_None_no_ai_max_50.json",
           "subs.gz", "ppt_pretrain.json"]
WEB = ["train-00000-of-00031-3f39a102ab83d07c.parquet", "train-00001-of-00031-11e67f9621ccfa66.parquet"]
EXTRA = ["train-00000-of-00001.parquet", "PTT_Corpus_board_38_count_20_greedy_mode_no_ai_max_50.json"]
OTHER = re.compile("[^一-鿿]+")
SIMPLIFIED = re.compile("[这们为个过说对没时吗发进让从还后边应该开实与华点里觉头样两问动现给么见长当听]".replace("后", "").replace("里", ""))
NORMAL = str.maketrans("裏着爲衆綫麽啓喫羣牀峯僞臺", "裡著為眾線麼啟吃群床峰偽台")


def dictionary():
    d = with_lexicon(ROOT / "build/model-base.bin")
    # 0 是補齊，1 是分隔。每一個讀音有獨立的同音字表。
    sounds = ["", "|"]
    chars = ["", "|"]
    entries = [("", 0, 0), ("|", 1, 1)]
    table = {}
    for ch, readings in d.singles.items():
        for s, e in readings:
            table.setdefault(s, []).append((d.model.uni[e[0]] + e[1], ch))
    cid = {c: i for i, c in enumerate(chars + sorted(d.singles))}
    chars = list(cid)
    for sound, group in sorted(table.items()):
        sounds.append(sound)
        for _, c in sorted(group, reverse=True):
            entries.append((sound, cid[c], len(sounds)-1))
    tid = {(chars[c], s): i for i, (s, c, _) in enumerate(entries)}
    default = {ch: tid[ch, rs[0][0]] for ch, rs in d.singles.items()}
    lookup = np.ones(65536, dtype=np.uint16)
    for ch, code in default.items():
        if ord(ch) < len(lookup):
            lookup[ord(ch)] = code
    overrides = ahocorasick.Automaton()
    for w in d.model.words:
        if not 2 <= len(w) <= 5 or not all(c in default for c in w):
            continue
        if not any(len(d.singles[c]) > 1 for c in w):
            continue
        readings = d.readings(w)
        if not readings:
            continue
        ids = [tid[c, s] for c, s in zip(w, readings[0].split())]
        # 保留可以阻止跨詞套用錯誤讀音的詞。
        if any(i != default[c] for c, i in zip(w, ids)):
            overrides.add_word(w, ids)
    overrides.make_automaton()
    assert len(entries) < 65536
    vocab = dict(chars=chars, sounds=sounds, tokens=[(c, s) for _, c, s in entries])
    path = OUT/"vocab.json"
    encoded = json.dumps(vocab, ensure_ascii=False)
    if path.exists() and path.read_text("utf8") != encoded:
        raise ValueError("詞庫不同，不能混用兩種字表")
    if not path.exists():
        path.write_text(encoded, "utf8")
    print("chars, sounds, tokens, overrides", len(chars), len(sounds), len(entries), len(overrides))
    return lookup, overrides


def documents(path):
    if path.suffix == ".parquet":
        import pyarrow.parquet as pq
        field = "content" if path.name == EXTRA[0] else "text"
        for batch in pq.ParquetFile(path).iter_batches(4096, columns=[field]):
            for doc in batch.column(0).to_pylist():
                if doc and not re.search("娛樂城|百家樂|博弈|老虎機|外送茶|色情|徵信社", doc):
                    yield from re.split("[。！？\n]", doc)
    elif path.suffix == ".gz":
        with gzip.open(path, "rt", encoding="utf8", errors="ignore") as f:
            yield from f
    elif path.name == "ppt_pretrain.json":
        with path.open(encoding="utf8") as f:
            for line in f:
                key, _, value = line.strip().partition(":")
                if key == '"text"':
                    text = json.loads(value.rstrip(","))
                    yield text.split("內文:")[-1]
    else:
        for row in json.loads(path.read_text("utf8")):
            yield "，".join(row.get(k, "") for k in ("instruction", "output", "question", "answer"))


def prepare(web, extra=False):
    OUT.mkdir(exist_ok=True)
    # 短答案需連同前文比對，避免因單字題排除所有包含該字的文章。
    held = ["不過當爺爺說他瞎了的時候"]
    for name in "dev devsplit forum split own ctx regress".split():
        for case in dataset(name):
            held.append(case.text if len(case.text) >= 4 else case.before + case.text)
    held.extend(line.split("\t")[0] for line in (ROOT/"tests/articles/zh.tsv").read_text("utf8").splitlines() if not line.startswith("#"))
    blocked = exclude([OTHER.sub("", s) for s in held])
    lookup, overrides = dictionary()
    seen = set()
    if extra:
        seen.update(hash(OTHER.sub("", s.translate(NORMAL))) for s in documents(CORPUS/SOURCES[1]))
    for filename in EXTRA if extra else WEB if web else (SOURCES[0], SOURCES[1], SOURCES[3], SOURCES[2]):
        source = CORPUS / filename
        if not source.exists() or not source.stat().st_size:
            raise FileNotFoundError(source)
        if filename == "ppt_pretrain.json" and source.stat().st_size != 849499346:
            raise ValueError("PTT 下載不完整")
        dest = OUT / (filename + ".u16")
        n = dropped = 0
        digest = sha256()
        with source.open("rb") as f:
            while chunk := f.read(1 << 20):
                digest.update(chunk)
        with dest.with_suffix(".tmp").open("wb") as writer:
            group = []
            def flush():
                text = "|".join(group) + "|"
                ids = lookup[np.frombuffer(text.encode("utf-16le"), "<u2")]
                for end, tokens in overrides.iter_long(text):
                    ids[end+1-len(tokens):end+1] = tokens
                writer.write(ids.tobytes())
                group.clear()
            for raw in documents(source):
                text = OTHER.sub("|", raw.translate(NORMAL)).strip("|")
                clean = text.replace("|", "")
                if len(clean) < 3 or SIMPLIFIED.search(clean):
                    continue
                if blocked(clean) or hash(clean) in seen:
                    dropped += 1
                    continue
                seen.add(hash(clean))
                group.append(text)
                n += len(clean)
                if len(group) >= 8192:
                    flush()
            if group:
                flush()
        if not n:
            raise ValueError(filename)
        dest.with_suffix(".tmp").replace(dest)
        print(filename, digest.hexdigest(), "characters", n, "excluded or duplicates", dropped, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--web", action="store_true")
    parser.add_argument("--extra", action="store_true")
    args = parser.parse_args()
    prepare(args.web, args.extra)
