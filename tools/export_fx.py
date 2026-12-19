# export each move's battle-effect frames (MoveScriptableObject.sprites) as one horizontal strip PNG,
# decoding the move objects with the field layout from schema.json (game_data_dump.py's reader)
import json, os, struct, sys
sys.path.insert(0, r"C:\Users\crtra\Downloads\folder 2")
from pathlib import Path
import UnityPy
from PIL import Image
import game_data_dump as gd
D = Path(r"C:\Program Files (x86)\Steam\steamapps\common\Monsterpatch\Monsterpatch_Data")
schema = json.loads(Path(r"C:\Users\crtra\Downloads\folder 2\game_baseline\build_27522909\game_data\schema.json").read_text(encoding="utf-8-sig"))
out = Path(sys.argv[1]); out.mkdir(parents=True, exist_ok=True)
g = UnityPy.load(str(D / "globalgamemanagers.assets"))
script_class = {}
for o in g.objects:
    if o.type.name == "MonoScript":
        try: script_class[o.path_id] = o.read().m_ClassName
        except Exception: pass
fields = {"k": "class", "f": schema["MoveScriptableObject"]}
# keep pptrs raw: patch the pptr reader to return (fid, pid)
orig = gd.read_type
def rt(ty, r, names):
    if ty["k"] == "pptr":
        fid, pid = r.u("<i"), r.u("<q")
        return (fid, pid) if pid else None
    if ty["k"] == "array":
        n = r.u("<i"); e = ty["e"]
        if e["k"] == "prim" and e["p"] in ("u8", "bool", "s8"):
            v = [r.u(gd.PRIM[e["p"]]) for _ in range(n)]; r.align(); return v
        return [rt(e, r, names) for _ in range(n)]
    if ty["k"] == "class":
        return {f["n"]: rt(f["ty"], r, names) for f in ty["f"]}
    return orig(ty, r, names)
info = {}
for fname in ("sharedassets1.assets", "sharedassets0.assets"):
    env = UnityPy.load(str(D / fname))
    sprites = {o.path_id: o for o in env.objects if o.type.name == "Sprite"}
    for o in env.objects:
        if o.type.name != "MonoBehaviour": continue
        d = o.get_raw_data()
        if script_class.get(struct.unpack_from("<q", d, 20)[0]) != "MoveScriptableObject": continue
        r = gd.Reader(d); r.p = 28; r.string()
        v = rt(fields, r, {})
        name = v["moveName"]
        frames = []
        for p in v["sprites"] or []:
            if p and p[0] == 0 and p[1] in sprites:
                frames.append(sprites[p[1]].read().image)
        if not frames:
            info[name] = {"frames": 0}; continue
        w = max(f.width for f in frames); h = max(f.height for f in frames)
        strip = Image.new("RGBA", (w * len(frames), h), (0, 0, 0, 0))
        for i, f in enumerate(frames):
            strip.paste(f, (i * w + (w - f.width) // 2, (h - f.height) // 2))
        strip.save(out / (name.replace(" ", "_") + ".png"))
        info[name] = {"frames": len(frames), "w": w, "h": h, "delayed": bool(v.get("isFrameDelayed")),
                      "audio": v.get("audioClip"), "special": v.get("specialEffect")}
json.dump(info, open(out / "fx.json", "w"), indent=1, sort_keys=True, default=str)
print(len(info), "moves;", sum(1 for x in info.values() if x["frames"]), "with frames")
print(sorted(set((x.get("w"), x.get("h"), x["frames"]) for x in info.values())))
