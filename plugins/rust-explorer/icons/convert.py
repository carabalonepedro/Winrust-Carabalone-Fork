"""Turns the Material Icon Theme package (npm: material-icon-theme, MIT, see LICENSE) into what src/icons.rs draws.

    python -I convert.py <unpacked package folder> <output folder>

icons.bin: u16 count, u32 offset of each icon, then per icon: u8 shapes; per shape: 4 bytes RGBA, u8 even-odd, u16 number
of operations; per operation: u8 M L C Z and its i16 points, the drawing being 4096 units wide and high.
icons.tsv: "n|e|N|E <tab> file name or extension <tab> icon number", capitals for the light style where it has another icon.
An icon with something this does not know (strokes, clips) is left out: Windows' own icon shows.
"""
import json, math, os, re, struct, sys
import xml.etree.ElementTree as ET

SRC, OUT = sys.argv[1], sys.argv[2]
UNITS = 4096
# kept as Windows shows them: a picture of the content, or the icon of the program the user has for it
WINDOWS = {"image", "svg", "video", "audio", "pdf", "word", "excel", "table", "powerpoint", "zip", "exe", "font", "document", "url", "epub", "disc", "lib", "log", "email", "onenote"}
EXTRA_NAMES = {"cargo.toml": "rust", "cargo.lock": "rust", ".gitkeep": "git", ".gitconfig": "git"}
EXTRA_EXTS = {}


class Unknown(Exception):
    pass


def mul(a, b):
    return (a[0]*b[0]+a[2]*b[1], a[1]*b[0]+a[3]*b[1], a[0]*b[2]+a[2]*b[3], a[1]*b[2]+a[3]*b[3], a[0]*b[4]+a[2]*b[5]+a[4], a[1]*b[4]+a[3]*b[5]+a[5])


def transform(s):
    m = (1, 0, 0, 1, 0, 0)
    for name, args in re.findall(r"(\w+)\s*\(([^)]*)\)", s or ""):
        v = [float(x) for x in re.findall(r"[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?", args)]
        if name == "matrix": t = tuple(v)
        elif name == "translate": t = (1, 0, 0, 1, v[0], v[1] if len(v) > 1 else 0)
        elif name == "scale": t = (v[0], 0, 0, v[1] if len(v) > 1 else v[0], 0, 0)
        elif name == "rotate":
            c, s_ = math.cos(math.radians(v[0])), math.sin(math.radians(v[0]))
            t = (c, s_, -s_, c, 0, 0)
            if len(v) == 3: t = mul(mul((1, 0, 0, 1, v[1], v[2]), t), (1, 0, 0, 1, -v[1], -v[2]))
        elif name == "skewX": t = (1, 0, math.tan(math.radians(v[0])), 1, 0, 0)
        else: raise Unknown(name)
        m = mul(m, t)
    return m


def arc(x1, y1, rx, ry, phi, large, sweep, x2, y2):
    """An SVG arc as cubic curves (the implementation notes of SVG 1.1, F.6)."""
    rx, ry = abs(rx), abs(ry)
    if rx == 0 or ry == 0: return [("L", [(x2, y2)])]
    if (x1, y1) == (x2, y2): return []
    c, s = math.cos(math.radians(phi)), math.sin(math.radians(phi))
    dx, dy = (x1-x2)/2, (y1-y2)/2
    xp, yp = c*dx+s*dy, -s*dx+c*dy
    k = xp*xp/(rx*rx)+yp*yp/(ry*ry)
    if k > 1: rx, ry = rx*math.sqrt(k), ry*math.sqrt(k)
    n = rx*rx*ry*ry-rx*rx*yp*yp-ry*ry*xp*xp
    q = math.sqrt(max(0, n/(rx*rx*yp*yp+ry*ry*xp*xp)))*(-1 if large == sweep else 1)
    cxp, cyp = q*rx*yp/ry, -q*ry*xp/rx
    cx, cy = c*cxp-s*cyp+(x1+x2)/2, s*cxp+c*cyp+(y1+y2)/2
    a = math.atan2((yp-cyp)/ry, (xp-cxp)/rx)
    d = math.atan2((-yp-cyp)/ry, (-xp-cxp)/rx)-a
    if sweep and d < 0: d += 2*math.pi
    if not sweep and d > 0: d -= 2*math.pi
    steps = max(1, math.ceil(abs(d)/(math.pi/2)-1e-9))
    h, out = d/steps, []
    t = 4/3*math.tan(h/4)
    pt = lambda u, v: (c*rx*u-s*ry*v+cx, s*rx*u+c*ry*v+cy)
    for i in range(steps):
        b, e = a+i*h, a+(i+1)*h
        out.append(("C", [pt(math.cos(b)-t*math.sin(b), math.sin(b)+t*math.cos(b)), pt(math.cos(e)+t*math.sin(e), math.sin(e)-t*math.cos(e)), pt(math.cos(e), math.sin(e))]))
    out[-1][1][2] = (x2, y2)
    return out


def path(d):
    pos, n, cmd, ops = 0, len(d), None, []
    x = y = sx = sy = 0.0
    last = None  # second control point of the curve before, for S and T
    num = re.compile(r"[\s,]*([-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?)")
    flag = re.compile(r"[\s,]*([01])")

    def get(r=num):
        nonlocal pos
        m = r.match(d, pos)
        if not m: raise Unknown("number in path")
        pos = m.end()
        return float(m.group(1))

    while True:
        while pos < n and d[pos] in " \t\r\n,": pos += 1
        if pos >= n: return ops
        if d[pos].isalpha(): cmd, pos = d[pos], pos+1
        elif cmd in "Mm": cmd = "L" if cmd == "M" else "l"
        rel, c, kind = cmd.islower(), cmd.upper(), None
        bx, by = (x, y) if rel else (0, 0)
        if c == "Z":
            ops.append(("Z", [])); x, y = sx, sy
        elif c in "ML":
            x, y = bx+get(), by+get()
            ops.append((c, [(x, y)]))
            if c == "M": sx, sy = x, y
        elif c == "H": x = bx+get(); ops.append(("L", [(x, y)]))
        elif c == "V": y = by+get(); ops.append(("L", [(x, y)]))
        elif c in "CS":
            p1 = (bx+get(), by+get()) if c == "C" else ((2*x-last[1][0], 2*y-last[1][1]) if last and last[0] == "C" else (x, y))
            p2 = (bx+get(), by+get()); e = (bx+get(), by+get())
            ops.append(("C", [p1, p2, e])); (x, y), kind = e, ("C", p2)
        elif c in "QT":
            q = (bx+get(), by+get()) if c == "Q" else ((2*x-last[1][0], 2*y-last[1][1]) if last and last[0] == "Q" else (x, y))
            e = (bx+get(), by+get())
            ops.append(("C", [(x+2/3*(q[0]-x), y+2/3*(q[1]-y)), (e[0]+2/3*(q[0]-e[0]), e[1]+2/3*(q[1]-e[1])), e])); (x, y), kind = e, ("Q", q)
        elif c == "A":
            rx, ry, phi, la, sw = get(), get(), get(), get(flag), get(flag)
            e = (bx+get(), by+get())
            ops += arc(x, y, rx, ry, phi, la, sw, *e); x, y = e
        else: raise Unknown(cmd)
        last = kind


def ellipse(cx, cy, rx, ry):
    return [("M", [(cx+rx, cy)])]+arc(cx+rx, cy, rx, ry, 0, 0, 1, cx-rx, cy)+arc(cx-rx, cy, rx, ry, 0, 0, 1, cx+rx, cy)+[("Z", [])]


def rect(x, y, w, h, rx, ry):
    if rx == 0 or ry == 0: return path(f"M{x} {y}h{w}v{h}h{-w}z")
    rx, ry = min(rx, w/2), min(ry, h/2)
    return path(f"M{x+rx} {y}H{x+w-rx}A{rx} {ry} 0 0 1 {x+w} {y+ry}V{y+h-ry}A{rx} {ry} 0 0 1 {x+w-rx} {y+h}H{x+rx}A{rx} {ry} 0 0 1 {x} {y+h-ry}V{y+ry}A{rx} {ry} 0 0 1 {x+rx} {y}z")


NAMED = {"black": (0, 0, 0), "white": (255, 255, 255), "red": (255, 0, 0), "gray": (128, 128, 128), "grey": (128, 128, 128)}


def color(s, grads):
    s = s.strip().lower()
    if s.startswith("url("):  # a gradient: the middle of its colours
        stops = grads.get(s[4:-1].strip("'\" #"))
        if not stops: raise Unknown("gradient")
        return tuple(round(sum(c[i] for c in stops)/len(stops)) for i in range(3))
    if s in NAMED: return NAMED[s]
    h = re.fullmatch(r"#([0-9a-f]{3}|[0-9a-f]{6})", s)
    if h:
        h = h.group(1)
        if len(h) == 3: h = "".join(c*2 for c in h)
        return tuple(int(h[i:i+2], 16) for i in (0, 2, 4))
    r = re.fullmatch(r"rgb\(\s*(\d+)[\s,]+(\d+)[\s,]+(\d+)\s*\)", s)
    if r: return tuple(int(v) for v in r.groups())
    raise Unknown("colour "+s)


def convert(file):
    root = ET.parse(file).getroot()
    tag = lambda e: e.tag.rsplit("}", 1)[-1]
    vb = [float(v) for v in re.split(r"[\s,]+", root.get("viewBox").strip())]
    k = UNITS/max(vb[2], vb[3])
    base = (k, 0, 0, k, -vb[0]*k+(UNITS-vb[2]*k)/2, -vb[1]*k+(UNITS-vb[3]*k)/2)
    href, grads = {}, {}
    for e in root.iter():
        if tag(e).endswith("Gradient"):
            def stop(s):
                st = dict(p.split(":", 1) for p in (s.get("style") or "").split(";") if ":" in p)
                return color(s.get("stop-color") or st.get("stop-color") or "black", {})
            grads[e.get("id").lower()] = [stop(s) for s in e if tag(s) == "stop"]
            href[e.get("id").lower()] = next((v.strip("#").lower() for a, v in e.attrib.items() if a.endswith("href")), None)
    for g in grads:
        t = g
        while t and not grads.get(t): t = href.get(t)
        grads[g] = grads.get(t) if t else None
    shapes = []

    def walk(e, m, st):
        t = tag(e)
        if t in ("defs", "linearGradient", "radialGradient", "title", "desc", "metadata"): return
        st = dict(st)
        own = {a: e.get(a) for a in ("fill", "fill-rule", "fill-opacity", "stroke", "stroke-width", "opacity", "clip-path", "mask", "filter", "display") if e.get(a)}
        own.update({a.strip(): v.strip() for a, v in (p.split(":", 1) for p in (e.get("style") or "").split(";") if ":" in p)})
        if any(own.get(a, "none") != "none" for a in ("clip-path", "mask", "filter")): raise Unknown("clip")
        if own.get("display") == "none": return
        st["alpha"] = st["alpha"]*float(own.get("opacity", 1))
        for a in ("fill", "fill-rule", "fill-opacity", "stroke", "stroke-width"):
            if a in own: st[a] = own[a]
        m = mul(m, transform(e.get("transform")))
        f = lambda a, d=0.0: float((e.get(a) or str(d)).replace("px", ""))
        if t in ("svg", "g"):
            for c in e: walk(c, m, st)
            return
        if t == "path": ops = path(e.get("d") or "")
        elif t == "circle": ops = ellipse(f("cx"), f("cy"), f("r"), f("r"))
        elif t == "ellipse": ops = ellipse(f("cx"), f("cy"), f("rx"), f("ry"))
        elif t == "rect": ops = rect(f("x"), f("y"), f("width"), f("height"), f("rx", f("ry")), f("ry", f("rx")))
        else: raise Unknown(t)
        if st.get("stroke", "none") != "none" and st.get("stroke-width") != "0": raise Unknown("stroke")
        fill = st.get("fill", "black")
        alpha = round(255*st["alpha"]*float(st.get("fill-opacity", 1)))
        if fill in ("none", "transparent") or alpha == 0 or not ops: return
        at = lambda p: tuple(max(-32000, min(32000, round(v))) for v in (m[0]*p[0]+m[2]*p[1]+m[4], m[1]*p[0]+m[3]*p[1]+m[5]))
        shapes.append((color(fill, grads)+(alpha,), st.get("fill-rule") == "evenodd", [(o, [at(p) for p in ps]) for o, ps in ops]))

    walk(root, base, {"alpha": 1.0})
    if not shapes: raise Unknown("empty")
    b = bytearray([len(shapes)])
    for c, eo, ops in shapes:
        b += bytes(c)+struct.pack("<BH", eo, len(ops))
        for o, ps in ops:
            b += o.encode()
            for p in ps: b += struct.pack("<hh", *p)
    return bytes(b)


man = json.load(open(os.path.join(SRC, "dist", "material-icons.json"), encoding="utf-8"))
icons, number, left_out = [], {}, {}


def icon(name):
    if name in WINDOWS: return None
    if name not in number:
        try:
            data = convert(os.path.join(SRC, "dist", man["iconDefinitions"][name]["iconPath"]))
            number[name] = len(icons); icons.append(data)
        except (Unknown, KeyError) as e:
            number[name] = None; left_out[name] = str(e)
    return number[name]


rows = []
for kind, table, extra in (("n", "fileNames", EXTRA_NAMES), ("e", "fileExtensions", EXTRA_EXTS)):
    for letter, src, more in ((kind, man, extra), (kind.upper(), man["light"], {})):
        for key, name in sorted({**src[table], **more}.items()):
            i = icon(name)
            if i is not None and "/" not in key and "\t" not in key: rows.append(f"{letter}\t{key.lower()}\t{i}\n")
rows.append(f"d\t.git\t{icon('folder-git')}\n")
head = struct.pack("<H", len(icons))
at, offs = 2+4*len(icons), b""
for d in icons: offs += struct.pack("<I", at); at += len(d)
open(os.path.join(OUT, "icons.bin"), "wb").write(head+offs+b"".join(icons))
open(os.path.join(OUT, "icons.tsv"), "w", encoding="utf-8", newline="\n").write("".join(rows))
print(len(icons), "icons,", len(rows), "names,", at, "bytes; left out:", left_out)
