"""舊版評測。訓練程式不讀取這裡的結果。"""
import argparse
import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from phonetic import ROOT, OUT, dataset, metrics

sys.path.insert(0, str(ROOT))
import build


def collect(data, files=()):
    flags = [] if files else ["--legacy"]
    if not files:
        files = [OUT/"reference/model.bin", OUT/"reference/rerank.bin"]
    for path in files:
        if not path.is_file():
            raise FileNotFoundError(path)
    result = subprocess.run([build.QUICK/"examples/phonetic_baseline.exe", *files, *flags],
        input="".join(x.before+"\t"+"-".join(x.sounds)+"\n" for x in data),
        encoding="utf8", stdout=subprocess.PIPE, check=True)
    output = []
    for row, item in zip(result.stdout.splitlines(), data, strict=True):
        whole, *seq, times = row.split("\t")
        metrics(item.text, seq)
        output.append(dict(whole=whole, seq=seq, us=list(map(int, times.split(",")))))
    return output


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--latency", action="store_true")
    p.add_argument("--articles", action="store_true", help="只評測人工校對的文章")
    p.add_argument("--dev", action="store_true", help="只評測開發集")
    p.add_argument("--native", nargs=2, metavar=("MODEL", "CONTEXT"), help="在同一 Editor 比較兩個自訓模型檔")
    p.add_argument("--tag", default="native")
    args = p.parse_args()
    build.setup()
    build.cargo("build", "quick", "-p", "tools", "--example", "phonetic_baseline")
    OUT.mkdir(exist_ok=True)
    files = [OUT/name for name in args.native] if args.native else []
    if args.native and args.tag == "old":
        raise ValueError("請保留原版評測")
    tag = args.tag if args.native else "old"
    if args.latency:
        data = dataset("dev")[:60] + dataset("devsplit")[:60]
        out = collect(data, files)
        (OUT/f"{tag}-time.json").write_text(json.dumps(out), "utf8")
    else:
        with ThreadPoolExecutor(4) as pool:
            groups = ["articles"] if args.articles else ["own", "ctx", "regress", "forum", "split"]
            for name in ["dev", "devsplit"] if args.dev else groups:
                data = dataset(name)
                chunks = [data[k:k+80] for k in range(0, len(data), 80)]
                out = [v for block in pool.map(lambda chunk: collect(chunk, files), chunks) for v in block]
                errors = [metrics(d.text, r["seq"])[0] for d,r in zip(data, out, strict=True)]
                print(name, len(data), "correct", errors.count(0), "errors", sum(errors), flush=True)
                (OUT/f"{tag}-{name}.json").write_text(json.dumps(out, ensure_ascii=False), "utf8")
