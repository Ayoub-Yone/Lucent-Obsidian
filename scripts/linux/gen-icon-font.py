"""The icon font of the Linux build: Windows has Segoe Fluent Icons, which may not leave it.

The drawings are Lucide's (ISC license), taken from crates/lucent-app/src/ui/lucide.rs, plus the few below in the same
manner, at the code points the interface asks Segoe's font for. Every stroke becomes an outline: small convex shapes, all
turning the same way, that overlap (the non-zero rule fills them as one). No package needed:
    python3 -I scripts/linux/gen-icon-font.py
"""
import math
import pathlib
import re
import struct

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent
OUT = ROOT / "crates/lucent-render/fonts/LucentIcons.ttf"
EM, GRID, STROKE = 2048, 24.0, 1.7
# Segoe's drawings reach the edges of the em, Lucide's keep a margin.
SCALE = EM / GRID * 1.12

lucide = dict(re.findall(r'\("([a-z0-9-]+)", r#"(.*?)"#\)', (ROOT / "crates/lucent-app/src/ui/lucide.rs").read_text()))


def p(*ds, fill=False):
    return "".join(f'<path d="{d}"{" fill=" + chr(34) + "white" + chr(34) if fill else ""}/>' for d in ds)


HEART = "M20.84 4.61a5.5 5.5 0 0 0-7.78 0L12 5.67l-1.06-1.06a5.5 5.5 0 0 0-7.78 7.78l1.06 1.06L12 21.23l7.78-7.78 1.06-1.06a5.5 5.5 0 0 0 0-7.78z"
BATTERY = '<rect width="16" height="12" x="2" y="6" rx="2"/><path d="M22 10v4"/>'
MIC_OFF = p("M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z", "M19 10v2a7 7 0 0 1-14 0v-2", "M12 19v3", "M3 3l18 18")
arcs = ["M12 20h.01", "M8.5 16.43a5 5 0 0 1 7 0", "M5 12.86a10 10 0 0 1 14 0", "M2 8.82a15 15 0 0 1 20 0"]


def battery(level):
    return BATTERY + (f'<rect width="{1.2 * level:.1f}" height="8" x="4" y="8" rx=".5" fill="only"/>' if level else "")


ICONS = {
    0xE950: "cpu", 0xE964: "memory-stick", 0xE7F4: "gpu", 0xE9CA: "thermometer", 0xE701: "wifi", 0xE839: "ethernet-port", 0xE702: "bluetooth",
    0xE704: "radio-tower", 0xE708: "moon", 0xE706: "sun", 0xE753: "cloud", 0xE945: "zap", 0xED39: "sunrise", 0xE774: "globe", 0xE765: "keyboard",
    0xE720: "mic", 0xE992: "volume", 0xE993: "volume-1", 0xE994: "volume-1", 0xE995: "volume-2", 0xE74F: "volume-x", 0xF5B0: "play-fill",
    0xE7FC: "gamepad-2", 0xF8AE: "pause-fill", 0xF8AC: "skip-back-fill", 0xF8AD: "skip-forward-fill", 0xEC4F: "music", 0xE787: "calendar",
    0xE70B: "sticky-note", 0xE943: "code", 0xE77F: "clipboard", 0xE74D: "trash-2", 0xE718: "pin", 0xE840: "pin", 0xE77A: "pin-off", 0xE7E8: "power",
    0xE710: "plus", 0xE711: "x", 0xE72C: "rotate-cw", 0xE713: "settings", 0xE70E: "chevron-up", 0xE70D: "chevron-down", 0xE721: "search",
    0xE83F: battery(10), 0xEA93: "battery-charging", 0xE8A5: "file", 0xE8B7: "folder", 0xE838: "folder", 0xEDA2: "hard-drive", 0xE88E: "usb",
    0xE81C: "history", 0xE7C1: "flag", 0xE73E: "check", 0xE762: "list", 0xE81E: "layers", 0xE91B: "image", 0xEB9F: "image", 0xE9D9: "activity",
    0xE8D1: "inbox", 0xE8A7: "external-link", 0xE916: "timer", 0xE72E: "lock", 0xE785: "lock-open", 0xE7B3: "eye", 0xED1A: "eye-off",
    0xE8BD: "message-circle", 0xE71D: "layout-grid", 0xE770: "monitor", 0xE977: "monitor", 0xE78B: "app-window", 0xE7A7: "undo-2", 0xE790: "palette",
    0xEB51: p(HEART), 0xEB52: p(HEART, fill=True),
    0xE7C4: '<rect width="14" height="12" x="8" y="9" rx="2"/>' + p("M4 15H3.5A1.5 1.5 0 0 1 2 13.500V5a2 2 0 0 1 2-2h10.500a1.500 1.500 0 0 1 1.500 1.500V5"),
    0xE872: p(*arcs[:2]), 0xE873: p(*arcs[:2]), 0xE874: p(*arcs[:3]),
    0xEC32: p("M10 2v2", "M14 2v2", "M6 2v2", "M16 8a1 1 0 0 1 1 1v8a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1h14a4 4 0 1 1 0 8h-1"),
    0xE734: p("M12 2l3.090 6.260L22 9.270l-5 4.870 1.180 6.880L12 17.770l-6.180 3.250L7 14.140 2 9.270l6.910-1.010z"),
    0xE896: p("M12 15V3", "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4", "M7 10l5 5 5-5"),
    0xECAD: p("M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.500 2 4.900 4 6.500 2 1.600 3 3.500 3 5.500a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.500 2.500 0 0 0 2.500 2.500z"),
    0xEA8F: p("M10.268 21a2 2 0 0 0 3.464 0", "M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .740-1.673C19.410 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326"),
    0xE7ED: p("M10.268 21a2 2 0 0 0 3.464 0", "M17 17H4a1 1 0 0 1-.740-1.673C4.590 13.956 6 12.499 6 8a6 6 0 0 1 .258-1.742", "M2 2l20 20", "M8.668 3.010A6 6 0 0 1 18 8c0 2.687.770 4.653 1.707 6.050"),
    0xE76B: p("M15 18l-6-6 6-6"), 0xE76C: p("M9 18l6-6-6-6"),
    0xE71C: p("M2 5h20", "M6 12h12", "M9 19h6"),
    0xE8C8: '<rect width="14" height="14" x="8" y="8" rx="2"/>' + p("M4 16c-1.100 0-2-.9-2-2V4c0-1.100.9-2 2-2h10c1.100 0 2 .9 2 2"),
    0xE7BA: p("M21.730 18l-8-14a2 2 0 0 0-3.480 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.730-3", "M12 9v4", "M12 17h.01"),
    0xE90F: p("M14.700 6.300a1 1 0 0 0 0 1.400l1.600 1.600a1 1 0 0 0 1.400 0l3.770-3.770a6 6 0 0 1-7.940 7.940l-6.910 6.910a2.120 2.120 0 0 1-3-3l6.910-6.910a6 6 0 0 1 7.940-7.940l-3.760 3.760z"),
    0xEC54: MIC_OFF,
    0xE80F: p("M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8", "M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"),
    0xE772: '<rect width="8" height="13" x="14" y="8" rx="1.500"/>' + p("M10 17H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h13", "M7 21h3", "M18 17h.01"),
    0xE756: p("M4 17l6-6-6-6", "M12 19h8"),
    0xE7EF: p("M20 13c0 5-3.500 7.500-7.660 8.950a1 1 0 0 1-.670-.01C7.500 20.500 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.500-1.200 6.240-2.720a1.170 1.170 0 0 1 1.520 0C14.510 3.810 17 5 19 5a1 1 0 0 1 1 1z"),
    0xE768: p("M6 3l14 9-14 9z"),
    0xE7B8: p("M11 21.730a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.730l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.730z", "M12 22V12", "M3.290 7L12 12l8.710-5"),
    0xE740: p("M15 3h6v6", "M9 21H3v-6", "M21 3l-7 7", "M3 21l7-7"),
    0xE712: "".join(f'<circle cx="{x}" cy="12" r="1.6" fill="only"/>' for x in (5, 12, 19)),
    0xE70F: p("M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.500.830l-1.321 4.352a.500.500 0 0 0 .623.622l4.353-1.320a2 2 0 0 0 .830-.497z", "M15 5l4 4"),
    0xE72A: p("M5 12h14", "M12 5l7 7-7 7"), 0xE72B: p("M19 12H5", "M12 19l-7-7 7-7"),
    0xE7F5: '<rect width="16" height="20" x="4" y="2" rx="2"/><circle cx="12" cy="14" r="4"/>' + p("M12 6h.01"),
    0xE77B: '<circle cx="12" cy="7" r="4"/>' + p("M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2"),
    0xE91F: '<circle cx="12" cy="12" r="9" fill="only"/>',
    0xE8A2: '<circle cx="12" cy="13" r="3"/>' + p("M14.500 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3z"),
    0xE8BE: p("M11 20A7 7 0 0 1 9.800 6.100C15.500 5 17 4.480 19 2c1 2 2 4.180 2 8 0 5.500-4.780 10-10 10z", "M2 21c0-3 1.850-5.360 5.080-6C9.500 14.520 12 13 13 12"),
    0xE8AC: p("M17 22h-1a4 4 0 0 1-4-4V6a4 4 0 0 1 4-4h1", "M7 22h1a4 4 0 0 0 4-4v-1", "M7 2h1a4 4 0 0 1 4 4v1"),
    0xE71B: p("M10 13a5 5 0 0 0 7.540.540l3-3a5 5 0 0 0-7.070-7.070l-1.720 1.710", "M14 11a5 5 0 0 0-7.540-.540l-3 3a5 5 0 0 0 7.070 7.070l1.710-1.710"),
    0xE8EF: '<rect width="16" height="20" x="4" y="2" rx="2"/>' + p("M8 6h8", "M8 11h.01", "M12 11h.01", "M16 11h.01", "M8 15h.01", "M12 15h.01", "M16 15h.01", "M8 19h.01", "M12 19h4"),
}
for n in range(10):
    ICONS[0xE850 + n] = battery(n)

TOKEN = re.compile(r"[A-Za-z]|[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:e[-+]?\d+)?")
COUNT = dict(M=2, L=2, H=1, V=1, C=6, S=4, Q=4, A=7, Z=0)


def numbers(d):
    """The commands of a path with their numbers; an arc's two flags may be glued to what follows."""
    i, out, cmd = 0, [], None
    while i < len(d):
        if d[i] in " ,\n\t":
            i += 1
            continue
        if d[i].isalpha():
            cmd, i = d[i], i + 1
            if cmd in "zZ":
                out.append((cmd, []))
            continue
        args = []
        while len(args) < COUNT[cmd.upper()]:
            while d[i] in " ,\n\t":
                i += 1
            if cmd in "aA" and len(args) in (3, 4):
                args.append(int(d[i]))
                i += 1
                continue
            m = TOKEN.match(d, i)
            args.append(float(m.group()))
            i = m.end()
        out.append((cmd, args))
        cmd = {"m": "l", "M": "L"}.get(cmd, cmd)
    return out


def arc(x0, y0, rx, ry, turn, large, sweep, x, y):
    if rx == 0 or ry == 0 or (x0, y0) == (x, y):
        return [(x, y)]
    f = math.radians(turn)
    c, s = math.cos(f), math.sin(f)
    dx, dy = (x0 - x) / 2, (y0 - y) / 2
    u, v = c * dx + s * dy, -s * dx + c * dy
    k = u * u / rx / rx + v * v / ry / ry
    if k > 1:
        rx, ry = rx * math.sqrt(k), ry * math.sqrt(k)
    n = rx * rx * ry * ry - rx * rx * v * v - ry * ry * u * u
    q = math.sqrt(max(0, n / (rx * rx * v * v + ry * ry * u * u))) * (-1 if large == sweep else 1)
    cu, cv = q * rx * v / ry, -q * ry * u / rx
    cx, cy = c * cu - s * cv + (x0 + x) / 2, s * cu + c * cv + (y0 + y) / 2
    a = math.atan2((v - cv) / ry, (u - cu) / rx)
    b = math.atan2((-v - cv) / ry, (-u - cu) / rx) - a
    if sweep and b < 0:
        b += 2 * math.pi
    if not sweep and b > 0:
        b -= 2 * math.pi
    steps = max(1, math.ceil(abs(b) / (math.pi / 10)))
    pts = [(cx + rx * math.cos(a + b * t / steps) * c - ry * math.sin(a + b * t / steps) * s, cy + rx * math.cos(a + b * t / steps) * s + ry * math.sin(a + b * t / steps) * c) for t in range(1, steps + 1)]
    pts[-1] = (x, y)
    return pts


def lines(d):
    """The path as lists of points."""
    x = y = 0.0
    out, last = [], None
    for cmd, a in numbers(d):
        rel, up = cmd.islower(), cmd.upper()
        ox, oy = (x, y) if rel else (0.0, 0.0)
        if up == "M":
            x, y = a[0] + ox, a[1] + oy
            out.append([(x, y)])
        elif up == "Z":
            x, y = out[-1][0]
            out[-1].append((x, y))
            out.append([(x, y)])
        elif up in "LHV":
            x, y = (a[0] + ox if up != "V" else x), (a[-1] + oy if up != "H" else y)
            out[-1].append((x, y))
        elif up == "A":
            to = (a[5] + ox, a[6] + oy)
            out[-1] += arc(x, y, *a[:5], *to)
            x, y = to
        elif up in "CSQ":
            q = [(a[i] + ox, a[i + 1] + oy) for i in range(0, len(a), 2)]
            if up == "S":
                q.insert(0, (2 * x - last[0], 2 * y - last[1]) if last else (x, y))
            if up == "Q":  # as a cubic one
                (m, e), s = q, (x, y)
                q = [tuple(v + 2 / 3 * (w - v) for v, w in zip(end, m)) for end in (s, e)] + [e]
            (b, c, e), s = q, (x, y)
            for n in range(1, 9):
                t = n / 8
                k = ((1 - t) ** 3, 3 * t * (1 - t) ** 2, 3 * t * t * (1 - t), t**3)
                out[-1].append(tuple(sum(w * v[i] for w, v in zip(k, (s, b, c, e))) for i in (0, 1)))
            last, (x, y) = c, e
            continue
        else:
            raise ValueError(cmd)
        last = None
    return [l for l in out if len(l) > 1]


def clockwise(c):
    return c if sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(c, c[1:] + c[:1])) > 0 else c[::-1]


def shape(tag, a):
    n = lambda k, d=0.0: float(a.get(k, d))
    if tag == "path":
        return lines(a["d"])
    if tag == "circle":
        x, y, r = n("cx"), n("cy"), n("r")
        return lines(f"M{x - r} {y}A{r} {r} 0 1 1 {x + r} {y}A{r} {r} 0 1 1 {x - r} {y}")
    if tag == "line":
        return [[(n("x1"), n("y1")), (n("x2"), n("y2"))]]
    if tag in ("polygon", "polyline"):
        return lines("M" + a["points"] + ("z" if tag == "polygon" else ""))
    if tag == "rect":
        x, y, w, h = n("x"), n("y"), n("width"), n("height")
        r = min(n("rx", a.get("ry", 0)), w / 2, h / 2)
        return lines(f"M{x + r} {y}H{x + w - r}A{r} {r} 0 0 1 {x + w} {y + r}V{y + h - r}A{r} {r} 0 0 1 {x + w - r} {y + h}H{x + r}A{r} {r} 0 0 1 {x} {y + h - r}V{y + r}A{r} {r} 0 0 1 {x + r} {y}")
    raise ValueError(tag)


def outline(svg):
    """The contours of a drawing, on the grid."""
    out, half = [], STROKE / 2
    for tag, attrs in re.findall(r"<(\w+)\s(.*?)/>", svg):
        a = dict(re.findall(r'([\w-]+)="([^"]*)"', attrs))
        for l in shape(tag, a):
            l = [q for i, q in enumerate(l) if i == 0 or math.dist(q, l[i - 1]) > 0.004]
            if a.get("fill", "none") != "none":
                out.append(clockwise(l))
                if a["fill"] == "only":
                    continue
            for x, y in l:
                out.append([(x + half * math.cos(t * math.pi / 6), y + half * math.sin(t * math.pi / 6)) for t in range(12)])
            for (x, y), (u, v) in zip(l, l[1:]):
                k = half / math.dist((x, y), (u, v))
                nx, ny = -(v - y) * k, (u - x) * k
                out.append(clockwise([(x + nx, y + ny), (u + nx, v + ny), (u - nx, v - ny), (x - nx, y - ny)]))
    return out


def glyph(contours):
    pts, ends = [], []
    for c in contours:
        c = [(round(EM / 2 + (x - 12) * SCALE), round(EM / 2 - (y - 12) * SCALE)) for x, y in c]
        c = [q for i, q in enumerate(c) if q != c[i - 1]]
        if len(c) < 3:
            continue
        pts += c
        ends.append(len(pts) - 1)
    xs, ys = [q[0] for q in pts], [q[1] for q in pts]
    box = (min(xs), min(ys), max(xs), max(ys))
    data = struct.pack(">hhhhh", len(ends), *box) + struct.pack(f">{len(ends)}H", *ends) + b"\0\0"
    # On the curve; the first says that contours overlap.
    data += bytes([0x41] + [0x01] * (len(pts) - 1))
    for v in (xs, ys):
        data += struct.pack(f">{len(v)}h", *[b - a for a, b in zip([0] + v, v)])
    return data + b"\0" * (-len(data) % 4), box, len(pts), len(ends)


def table_sum(b):
    b += b"\0" * (-len(b) % 4)
    return sum(struct.unpack(f">{len(b) // 4}I", b)) & 0xFFFFFFFF


codes = sorted(ICONS)
glyphs = [glyph([[(4, 4), (20, 4), (20, 20), (4, 20)]])]
for c in codes:
    d = ICONS[c]
    glyphs.append(glyph(outline(d if d.startswith("<") else lucide[d])))

glyf, loca = b"", [0]
for g, *_ in glyphs:
    glyf += g
    loca.append(len(glyf))
box = (min(g[1][0] for g in glyphs), min(g[1][1] for g in glyphs), max(g[1][2] for g in glyphs), max(g[1][3] for g in glyphs))
n = len(glyphs)
runs = []
for i, c in enumerate(codes):
    if runs and runs[-1][1] == c - 1:
        runs[-1][1] = c
    else:
        runs.append([c, c, i + 1])
seg = [(a, b, (g - a) & 0xFFFF) for a, b, g in runs] + [(0xFFFF, 0xFFFF, 1)]
k = len(seg)
two = 2 ** int(math.log2(k))
sub = struct.pack(">HHHH", k * 2, two * 2, int(math.log2(two)), (k - two) * 2)
sub += struct.pack(f">{k}H", *[s[1] for s in seg]) + b"\0\0" + struct.pack(f">{k}H", *[s[0] for s in seg]) + struct.pack(f">{k}H", *[s[2] for s in seg]) + b"\0\0" * k
sub = struct.pack(">HHH", 4, len(sub) + 6, 0) + sub
names = [(0, "Lucide (ISC License), Lucent Obsidian"), (1, "Lucent Icons"), (2, "Regular"), (3, "Lucent Icons 1"), (4, "Lucent Icons"), (5, "Version 1.0"), (6, "LucentIcons-Regular")]
text, rec = b"", b""
for i, t in names:
    t = t.encode("utf-16-be")
    rec += struct.pack(">HHHHHH", 3, 1, 0x409, i, len(t), len(text))
    text += t
stamp = 3786912000  # one fixed day, so that the same drawings make the same file
tables = {
    b"OS/2": struct.pack(">hHHHhhhhhhhhhhh10s4I4sHHHhhhHHIIhhHHH", EM, 400, 5, 0, 650, 700, 0, 140, 650, 700, 0, 480, 102, 530, 0, b"\0" * 10, 0, 0, 0, 0, b"LCNT", 0x40, codes[0], codes[-1], EM, 0, 0, EM, 0, 1, 0, 0, 0, 0, 0, 0)[:96],
    b"cmap": struct.pack(">HHHHI", 0, 1, 3, 1, 12) + sub,
    b"glyf": glyf,
    b"head": struct.pack(">IIIIHHqqhhhhHHhhh", 0x10000, 0x10000, 0, 0x5F0F3CF5, 0b1011, EM, stamp, stamp, *box, 0, 8, 2, 1, 0),
    b"hhea": struct.pack(">IhhhHhhhhhhhhhhhH", 0x10000, EM, 0, 0, EM, box[0], EM - box[2], box[2], 1, 0, 0, 0, 0, 0, 0, 0, n),
    b"hmtx": b"".join(struct.pack(">Hh", EM, g[1][0]) for g in glyphs),
    b"loca": struct.pack(f">{n + 1}I", *loca),
    b"maxp": struct.pack(">IHHHHHHHHHHHHHH", 0x10000, n, max(g[2] for g in glyphs), max(g[3] for g in glyphs), 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    b"name": struct.pack(">HHH", 0, len(names), 6 + len(rec)) + rec + text,
    b"post": struct.pack(">IIhhIIIII", 0x30000, 0, 0, 0, 1, 0, 0, 0, 0),
}
t = len(tables)
two = 2 ** int(math.log2(t))
head = struct.pack(">IHHHH", 0x10000, t, two * 16, int(math.log2(two)), (t - two) * 16)
at, body, where = 12 + 16 * t, b"", {}
for tag, d in tables.items():
    where[tag] = at + len(body)
    head += struct.pack(">4sIII", tag, table_sum(d), at + len(body), len(d))
    body += d + b"\0" * (-len(d) % 4)
font = bytearray(head + body)
struct.pack_into(">I", font, where[b"head"] + 8, (0xB1B0AFBA - table_sum(bytes(font))) & 0xFFFFFFFF)
OUT.write_bytes(font)
print(f"{OUT.relative_to(ROOT)}: {len(codes)} icons, {len(font) // 1024} KB")
