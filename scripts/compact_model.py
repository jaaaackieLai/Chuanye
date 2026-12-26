"""中文模型第 3 版。以第 2 版產生發行檔，只需 Python 標準函式庫。"""
from array import array
import struct

MAGIC = 0x315A4431


def compact(blob, registered=()):
    head = list(struct.unpack_from("<8I", blob))
    off = struct.unpack_from("<16Q", blob, 32)
    _, version, vocab, size, entries, count, _, _ = head
    if head[0] != MAGIC or version != 2 or off[14] != len(blob):
        raise ValueError("需要第 2 版中文模型")
    if vocab > 1 << 17:
        raise ValueError("詞彙超過第 3 版的 17 位元上限")

    def view(i, fmt, n):
        return memoryview(blob)[off[i]:off[i]+n*struct.calcsize(fmt)].cast(fmt)

    keys, slots = view(0,"Q",size), view(1,"I",2*size)
    # 按指紋排序，各讀音的詞緊鄰，下一列的起點就是本列終點。
    indices = sorted((i for i,h in enumerate(keys) if h), key=keys.__getitem__)
    offsets = array("I", [0])
    new_entries = bytearray()
    for i in indices:
        start, n = slots[i*2:i*2+2]
        pos = off[2]+8*start
        new_entries.extend(blob[pos:pos+n*8])
        offsets.append(offsets[-1]+n)
    assert offsets[-1] == entries
    head[1], head[3] = 3, len(indices)
    tri = view(10,"I",count+1)
    tb = view(11,"H",count)
    if tri[-1] >= 1 << 20:
        raise ValueError("三連詞超過第 3 版的 20 位元上限")
    # 每 32 個二連詞一組，以位元遮罩標記有三連詞的列。
    ranks, rows = array("I"), array("I")
    for start in range(0,count,32):
        mask = 0
        ranks.append(len(rows))
        for i in range(start,min(start+32,count)):
            if tri[i] != tri[i+1]:
                mask |= 1 << (i-start)
                rows.append(tri[i] | min(4095,(tb[i]+4)//8) << 20)
        ranks.append(mask)
    rows.append(tri[-1])

    def successors(i,n):
        # 高 17 位元存詞號，低 15 位元存 -ln(P)，單位為 1/1024。
        return array("I", ((w<<15) | min(32767, (p+1)//2) for w,p in zip(view(i,"I",n),view(i+1,"H",n))))

    parts = [array("Q",(keys[i] for i in indices)),offsets,new_entries,
             *(blob[off[i]:off[i+1]] for i in (3,4,5)),
             successors(6,count),b"",blob[off[8]:off[9]],blob[off[9]:off[10]],
             rows,ranks,successors(12,tri[-1]),array("I", sorted(set(registered)))]
    data = bytearray(160)
    positions = []
    for part in parts:
        data += bytes(-len(data)%8)
        positions.append(len(data))
        data += part if isinstance(part,(bytearray,bytes)) else part.tobytes()
    struct.pack_into("<8I16Q",data,0,*head,*positions,len(data),len(rows)-1)
    return data
