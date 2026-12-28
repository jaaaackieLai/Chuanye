"""從自訓權重建立原生選字檔。正常建置只需 data 內的壓縮檔。"""
import argparse
import lzma
import struct
import numpy as np
import torch
from bpmf import encode
import model_archive
from phonetic import OUT, ROOT
from phonetic_net import load
from phonetic_particle import load_particle


@torch.no_grad()
def input_embeddings(net):
    # 待選位置在 Predictor.forward 使用 char[0]。它在初始化時有值。
    # 先併進音節向量，再量化，避免每次按鍵重算。
    sounds = net.sound.weight.clone()
    sounds[2:] += net.context(net.char.weight[0])
    return sounds


def networks(lexical, particles):
    net = load(OUT/lexical)
    particle = load_particle(OUT/particles)
    assert net.sid == particle.sid and net.width == 192
    chars = net.vocab["chars"]
    assert len(chars) < 65536 and len(net.sid) < 65536 and net.table.size(1) == 32
    ids = np.zeros(6160, "<u2")
    for sound, i in net.sid.items():
        if i >= 2:
            ids[encode(sound)] = i
    buf = bytearray(struct.pack("<III", len(net.sid), len(chars), net.sid["ㄉㄜ˙"]))
    buf += ids.tobytes() + np.asarray([ord(c or "\0") for c in chars], "<u4").tobytes()
    buf += net.table.numpy().astype("<u2").tobytes()
    buf += np.log(particle.counts).astype("<f4").tobytes()

    def floats(t):
        buf.extend(t.detach().numpy().astype("<f4").tobytes())

    def matrix(t, dense=False):
        # 一列一個縮放。線性層每八個輸出交錯儲存。字向量則逐列儲存。
        a = t.detach().numpy()
        if dense:
            a = np.pad(a, ((0, -len(a)%8), (0, -a.shape[1]%32)))
        scale = np.maximum(np.abs(a).max(1), 1e-8)/127
        buf.extend(scale.astype("<f4").tobytes())
        weights = np.rint(a/scale[:,None]).clip(-127,127).astype("i1")
        if dense:
            weights = weights.reshape(len(a)//8,8,-1,4).transpose(0,2,1,3)
        buf.extend(weights.tobytes())

    def linear(layer):
        matrix(layer.weight, True)
        bias = np.zeros((len(layer.weight)+7)//8*8, "<f4")
        if layer.bias is not None:
            bias[:len(layer.bias)] = layer.bias.detach().numpy()
        buf.extend(bias.tobytes())

    def norm(layer):
        floats(layer.weight)
        floats(layer.bias)

    matrix(input_embeddings(net))
    matrix(net.char.weight)
    linear(net.context)
    for i, layer in enumerate(net.encoder[:-1]):
        norm(layer.norm)
        if i in (2,4):
            linear(layer.qkv)
            linear(layer.out)
            norm(layer.ff[0])
            linear(layer.ff[1])
            linear(layer.ff[3])
        else:
            linear(layer.fc)
            linear(layer.out)
    norm(net.encoder[-1])
    linear(net.output)
    matrix(particle.emb.weight)
    for i in (0,3,5):
        linear(particle.ff[i])
    return buf


def select_statistics(base, pairs, tri, n_pairs, n_tri):
    # 以語料出現率和相對於退回機率的增益保留記錄。連續三字也要保留前兩字。
    a, b = pairs % 65536, (pairs >> 16) % 65536
    keys = (a << 16) | b
    logp = pairs.view("<f4")[1::2]
    freq = base[a,0] + logp
    gain = logp - base[a,1] - base[b,0]
    if not (0 < n_pairs <= len(pairs) and 0 < n_tri <= len(tri)):
        raise ValueError("保留數必須介於 1 與原表筆數之間")
    importance = freq + 1.25*np.log(np.maximum(.001, gain))
    parent = np.searchsorted(keys, tri >> 32)
    child = np.searchsorted(keys, (tri >> 16) % (1<<32))
    assert np.array_equal(keys[child], (tri >> 16) % (1<<32))
    delta = (tri % 65536).astype(float)/4096
    weight = freq[parent] + logp[child] + delta + 1.35*np.log(delta)
    chosen = np.sort(np.argpartition(weight, -n_tri)[-n_tri:])
    required = np.unique(parent[chosen])
    assert len(required) <= n_pairs
    importance[required] = np.inf
    keep = np.sort(np.argpartition(importance, -n_pairs)[-n_pairs:])
    return pairs[keep], tri[chosen]


def statistics(limits=None):
    raw = np.fromfile(OUT/"pairs.bin", "<u8")
    base = raw[:65536].view("<f4").reshape(-1,2)
    pairs = raw[65536:]
    tri = np.fromfile(OUT/"triples.bin", "<u8")
    if limits:
        pairs, tri = select_statistics(base, pairs, tri, *limits)
    keys = (pairs%65536)<<16 | ((pairs>>16)%65536)
    assert np.all(keys[1:] > keys[:-1])
    # 把三字組依前二字分列。按末字頻率排名，差分通常只需一個位元組。
    prefix = tri>>32
    tail = ((tri>>16)%65536).astype(np.int32)
    rank = np.argsort(-np.bincount(tail, minlength=65536), kind="stable").argsort()
    assert rank[tail].max() < 16384
    order = np.lexsort((rank[tail],prefix))
    cid = rank[tail[order]]
    parent = np.searchsorted(keys, prefix[order])
    assert np.array_equal(keys[parent], prefix[order])
    last = np.r_[parent[1:] != parent[:-1],True]
    gap = np.diff(cid, prepend=0)
    gap[1:][last[:-1]] = cid[1:][last[:-1]]
    value = np.rint((tri[order]%65536)/384).clip(0,127).astype("u1")
    value[last] |= 128
    wide = gap >= 128
    ends = np.cumsum(2+wide.astype(np.int32))
    stream = np.zeros(ends[-1], "u1")
    stream[ends-1] = value
    stream[ends-2-wide] = (gap%128) | (wide.astype(np.int32)<<7)
    stream[ends[wide]-2] = gap[wide]>>7
    # 每 16 個字對共用一個三字組的起點。
    offs = np.zeros(len(pairs)+1, "<u4")
    offs[parent[last]+1] = ends[last]
    np.maximum.accumulate(offs, out=offs)
    logp = pairs.view("<f4")[1::2]
    val = np.rint(-logp*8).clip(0,127).astype("u1")
    val[parent[last]] |= 128
    # 未見字使用同一列。基準分數用定點數儲存。
    active = np.flatnonzero((base[:,0] != -19) | (base[:,1] != 0))
    active = np.union1d(active, np.unique(keys>>16).astype(int))
    lookup = np.zeros(65536, "<u2")
    lookup[active] = np.arange(1,len(active)+1)
    entries = np.vstack([[-19.,0.],base[active]])
    rows = np.r_[0,np.searchsorted(keys>>16,active),len(keys)].astype("<u4")
    assert rows[1] == 0
    # 沒有後接字的列只會用到兩個基準分數。量化後分數相同時共用一列。
    # 每個非空列仍保留原來的起點，字對與三字組的編號不變。
    entries = np.rint(entries*1024).astype("<i2")
    empty = {}
    keep = []
    ids = np.empty(len(entries), "<u2")
    for i, scores in enumerate(entries):
        if rows[i] == rows[i+1]:
            key = tuple(scores)
            if key in empty:
                ids[i] = empty[key]
                continue
            empty[key] = len(keep)
        ids[i] = len(keep)
        keep.append(i)
    lookup = ids[lookup]
    rows = rows[keep + [len(entries)]]
    entries = entries[keep]
    buf = bytearray(struct.pack("<III", len(entries),len(pairs),len(stream)))
    for a in (lookup, rank.astype("<u2"), rows, entries, offs[::16],
              (keys%65536).astype("<u2"), val, stream):
        buf.extend(a.tobytes())
    return buf


def pack(context, output, limits, lexical, particles):
    core = bytearray((OUT/context).read_bytes())
    assert core[:8] == b"CYRR\x01\x00\x00\x00"
    struct.pack_into("<I",core,4,2)
    net = networks(lexical, particles)
    stats = statistics(limits)
    path = OUT/output
    path.write_bytes(core+net+stats)
    print("context",len(core),"networks",len(net),"statistics",len(stats),"total",path.stat().st_size)
    return path


def write_data(rerank, base):
    # 來源檔不含廣義詞庫。build.py 會套用當前的 lexicon.json。
    archives = {}
    for stem, path in (("model", base), ("rerank", rerank)):
        raw = path.read_bytes()
        archive = model_archive.compress(stem, raw)
        if lzma.decompress(archive) != raw:
            raise ValueError(path)
        archives[ROOT/f"data/{stem}.bin.xz"] = archive
    for dest, data in archives.items():
        if not dest.exists() or dest.read_bytes() != data:
            dest.write_bytes(data)
        print(dest, len(data))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write-data", action="store_true", help="更新 data 的兩個壓縮檔")
    parser.add_argument("--base", default="pocket-bi-base.bin", help="未套用廣義詞庫的中文模型")
    parser.add_argument("--context", default="compact-writing-2000.bin")
    parser.add_argument("--output", default="native.bin")
    parser.add_argument("--lexical", default="usage-400.pt")
    parser.add_argument("--particles", default="particles-400.pt")
    stats = parser.add_mutually_exclusive_group()
    stats.add_argument("--limits", type=int, nargs=2, default=(900000, 520000), metavar=("PAIRS", "TRIPLES"))
    stats.add_argument("--full", action="store_const", const=None, dest="limits", help="保留全部統計表")
    args = parser.parse_args()
    path = pack(args.context, args.output, args.limits, args.lexical, args.particles)
    if args.write_data:
        write_data(path, OUT/args.base)
