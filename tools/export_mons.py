# per mon: the game's battle sprite sheet (12 frames of 36x36 for regular MoNs), normal and sparkly,
# matched to the team builder art by colour (the game stores both under the mon id)
import UnityPy, json, sys, os, collections
from PIL import Image
D = r"C:\Program Files (x86)\Steam\steamapps\common\Monsterpatch\Monsterpatch_Data"
WEB = r"C:\Users\crtra\Downloads\simulation folder\pvp\web"
out = os.path.join(WEB, "mons"); os.makedirs(out, exist_ok=True)
g = json.load(open(r"C:\Users\crtra\Downloads\simulation folder\pvp\data\game_data.json", encoding="utf8"))
ids = sorted({e["id"] for e in g["entries"]})
env = UnityPy.load(D)
tex = collections.defaultdict(list)
for o in env.objects:
    if o.type.name == "Texture2D":
        t = o.read()
        if t.m_Name.isdigit() and int(t.m_Name) in ids:
            tex[int(t.m_Name)].append(t.image.convert("RGBA"))
def code(i): return "L%02d" % (i - 216) if i >= 217 else "%03d" % (i + 1)
def hist(im):
    px = [p[:3] for p in im.getdata() if p[3] > 0]
    n = max(1, len(px)); return [sum(p[k] for p in px) / n for k in range(3)]
info = {}
for i in ids:
    ims = tex.get(i, [])
    if not ims:
        print("no sheet for", i); continue
    sizes = sorted(set(im.size for im in ims))
    ref = {}
    for v in "ns":
        p = os.path.join(WEB, "assets", f"{code(i)}_{v}.png")
        if os.path.exists(p): ref[v] = hist(Image.open(p).convert("RGBA"))
    fw = 36 if ims[0].width % 36 == 0 and ims[0].width // 36 == 4 else ims[0].width // 4
    fh = ims[0].height // 3
    def score(im, v):
        h = hist(im.crop((0, 0, fw, fh))); r = ref[v]; return sum((a - b) ** 2 for a, b in zip(h, r))
    if len(ims) >= 2 and "n" in ref and "s" in ref:
        a, b = ims[0], ims[1]
        if score(a, "n") + score(b, "s") > score(b, "n") + score(a, "s"): a, b = b, a
        pairs = {"n": a, "s": b}
    else:
        pairs = {"n": ims[0]}
    for v, im in pairs.items():
        im.save(os.path.join(out, f"{i}_{v}.png"))
    info[i] = {"fw": fw, "fh": fh, "sheets": len(ims), "size": ims[0].size}
json.dump(info, open(os.path.join(out, "mons.json"), "w"), indent=0)
print(len(info), "mons;", collections.Counter(str(v["size"]) for v in info.values()))
