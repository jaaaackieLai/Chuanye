"""用對照練習微調注音與助詞模型。只有對照位置提供額外的監督。"""
import torch
from torch.nn import functional as F
from phonetic import OUT
from phonetic_particle import LABELS, load_particle, windows
from phonetic_net import load
from phonetic_train import data, validation_data, validate
from lexicon import base_dictionary


def practice(net, width):
    lex = base_dictionary()
    first = {ch: readings[0][0] for ch, readings in lex.singles.items() if readings}
    ids, targets, particles = [], [], []
    candidates = net.vocab["candidates"]
    for line in (OUT/"usage.tsv").read_text("utf8").splitlines():
        good, bad = line.split("\t")
        if len(good) > width or not all(ch in first for ch in good):
            continue
        sounds = [first[ch] for ch in good]
        labels = [-100]*width
        for i, (ch, alt) in enumerate(zip(good, bad, strict=True)):
            if ch == alt:
                continue
            if ch in LABELS and alt in LABELS:
                sounds[i] = "ㄉㄜ˙"
                particles.append((len(ids), i, LABELS.index(ch)))
                continue
            if alt in first:
                overlap = set(lex.readings_of(ch)).intersection(lex.readings_of(alt))
                if overlap and sounds[i] not in overlap:
                    sounds[i] = sorted(overlap)[0]
            row = candidates[net.sid[sounds[i]]]
            if net.cid.get(ch) in row:
                labels[i] = row.index(net.cid[ch])
        ids.append([net.sid[s] for s in sounds]+[0]*(width-len(good)))
        targets.append(labels)
    inputs, gold, particle = [torch.tensor(a, device="cuda") for a in (ids, targets, particles)]
    row, pos, label = particle.unbind(1)
    x = windows(inputs.flatten(), row*width+pos)
    use = gold.max(1).values >= 0
    return inputs[use], gold[use], x, label


def train():
    torch.manual_seed(295)
    torch.set_num_threads(2)
    assert torch.cuda.is_available()
    net = load(OUT/"lexical.pt").cuda().train()
    p = load_particle(OUT/"particle.pt").cuda().train()
    s, gold, x, y = practice(net, 16)
    print(torch.cuda.get_device_name(), "practice", len(s), y.bincount())
    vocab, corpora, lookup = data("web.pt")
    assert vocab == net.vocab
    dev = validation_data(net)
    print("dev", 0, validate(net,dev))
    # 保留原語料的助詞分布。從舊模型複製分數，限制少量人工片段造成的漂移。
    teacher = load_particle(OUT/"particle.pt").cuda()
    optim = torch.optim.AdamW([dict(params=net.parameters(),lr=.000065),dict(params=p.parameters(),lr=.00032)], fused=True)
    for step in range(1,801):
        corpus = corpora[(4,3,2,4)[step%4]]
        a = torch.arange(16,device="cuda")[None]
        syl, _, target = lookup[corpus[torch.randint(len(corpus)-16,(192,1),device="cuda")+a].long()].unbind(-1)
        k = torch.randint(len(s),(24,),device="cuda")
        syl[:24] = torch.where(s[k]!=0,s[k],syl[:24])
        target[:24] = gold[k]
        ix = torch.randint(len(x),(192,),device="cuda")
        window = x[ix]
        window[:,5:] *= torch.arange(3,device="cuda") < torch.randint(0,6,(len(ix),1),device="cuda")
        window[:,:5] *= torch.arange(5,device="cuda") >= torch.randint(-5,4,(len(ix),1),device="cuda")
        mix = torch.cat([window, syl[24:,4:12]])
        with torch.no_grad():
            old = teacher(mix)
        optim.zero_grad(set_to_none=True)
        z = p(mix)
        part = F.cross_entropy(z[:len(ix)],y[ix]) + .03*(z-old).square().mean()
        with torch.autocast("cuda",dtype=torch.bfloat16):
            logits = net(syl, torch.zeros_like(syl))
            loss = F.cross_entropy(logits.flatten(0,1), target.flatten()) + .12*F.cross_entropy(logits[:24].flatten(0,1), target[:24].flatten())
        (loss+part).backward()
        torch.nn.utils.clip_grad_norm_(net.parameters(),1.)
        optim.step()
        if step % 200 == 0:
            print(step,float(loss.detach()),float(part.detach()),"dev",validate(net,dev))
            net.save(OUT/f"usage-{step}.pt")
            torch.save(dict(sounds=vocab["sounds"], step=step, counts=p.counts,
                            weights={k:v.half().cpu() for k,v in p.state_dict().items()}), OUT/f"particles-{step}.pt")


if __name__ == "__main__":
    train()
