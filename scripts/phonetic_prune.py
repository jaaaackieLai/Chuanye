"""保留常見、且與低階機率差異大的 n-gram，沿用中文模型格式。"""
import argparse
import array
import numpy as np
from model_file import ModelFile
from phonetic import ROOT, OUT


def compact(limit, triples, output, source=OUT/"reference/model.bin", history=.76):
    m = ModelFile(source.read_bytes())
    bi, bp, ti, tb, tri, tp = [np.asarray(m.rest[k]) for k in (6, 7, 10, 11, 12, 13)]
    ix, uni, back = map(np.asarray, (m.bi_index, m.uni, m.backoff))
    uni[0] = -2.0
    origin = np.repeat(np.arange(len(uni), dtype=np.int32), np.diff(ix))
    logp = bp.astype(np.float32)/-2048
    # 以條件機率、前一詞的頻率與退回單詞時的機率差來估計影響。
    gain = np.maximum(.001, logp - back[origin] - uni[bi])
    score = history*uni[origin] + logp + np.log(gain)
    retain = np.zeros(len(bi), dtype=bool)
    retain[np.argpartition(score, -limit)[-limit:]] = True
    retain[origin == 0] = True
    home = np.repeat(np.arange(len(bi), dtype=np.int32), np.diff(ti))
    log3 = tp.astype(np.float32)/-2048
    score3 = .72*(uni[origin[home]] + logp[home]) + log3 + np.log(np.maximum(.001, log3 - uni[tri]))
    score3[~retain[home]] = -np.inf
    keep = np.zeros(len(tri), dtype=bool)
    if triples:
        ids = np.argpartition(score3, -triples)[-triples:]
        keep[ids[np.isfinite(score3[ids])]] = True
    # 將移除的機率質量按低階分布分配。
    removed = ~retain
    mass = np.exp(logp[removed])-np.exp(back[origin[removed]]+uni[bi[removed]])
    back[:] = np.log(np.clip(np.exp(back)+np.bincount(origin[removed], weights=mass, minlength=len(uni)), .0001, 1))
    removed3 = ~keep
    mass3 = np.bincount(home[removed3], weights=np.exp(log3[removed3]), minlength=len(bi))
    lam = np.minimum(1, np.exp(tb.astype(float)/-2048)+mass3)
    tri_counts = np.bincount(home[keep], minlength=len(bi))[retain]
    uni[0] = np.log(1e-12)
    m.bi_index = array.array("I", np.r_[0, np.cumsum(np.bincount(origin[retain], minlength=len(uni)))].astype("<u4"))
    m.n_bigrams = int(retain.sum())
    m.rest = {6: bi[retain], 7: bp[retain], 10: np.r_[0, np.cumsum(tri_counts)].astype("<u4"),
              11: np.rint(-2048*np.log(lam[retain])).astype("<u2"), 12: tri[keep], 13: tp[keep]}
    blob = m.dump()
    output.write_bytes(blob)
    print(output, len(blob), m.n_bigrams, int(keep.sum()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bi", type=int, default=1200000)
    parser.add_argument("--tri", type=int, default=800000)
    parser.add_argument("--out", default="small.bin")
    parser.add_argument("--source", default="phonetic/reference/model.bin")
    parser.add_argument("--history", type=float, default=.76)
    args = parser.parse_args()
    compact(args.bi, args.tri, OUT/args.out, ROOT/"build"/args.source, args.history)
