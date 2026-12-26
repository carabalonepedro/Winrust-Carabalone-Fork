"""Draws every program's icon from its vector logo. Usage: python tools/icons/make.py <logos.json> <work dir>
Each size is drawn from the vectors (Chrome, headless, transparent page), never shrunk from a bigger one."""
import json, os, struct, subprocess, sys, zlib

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
PLATE = '#3a322e'
ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..'))
CHROME = [r'C:\Program Files\Google\Chrome\Application\chrome.exe', r'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe']
OUT = {
    'winrust': ['app.ico', 'ReShell/app.ico', 'plugins/rs-shell/app.ico'],
    'explorador': ['plugins/rust-explorer/app.ico'],
    'barra': ['plugins/topbar/app.ico'],
    'tarefas': ['plugins/rtaskmgr-win32/app.ico'],
    'busca': ['plugins/rust-search/app.ico'],
    'ajustes': ['plugins/rust-settings/app.ico'],
    'fotos': ['plugins/photoview/app.ico'],
    'mapa': ['plugins/wiztree/app.ico'],
    'limpeza': ['plugins/rs-du/app.ico'],
    'enxugar': ['plugins/debloat/app.ico'],
    'notas': ['plugins/wintools/icons/notepad.ico'],
    'calculadora': ['plugins/wintools/icons/calc.ico'],
    'registro': ['plugins/wintools/icons/regedit.ico'],
    'eventos': ['plugins/wintools/icons/events.ico'],
    'dispositivos': ['plugins/wintools/icons/devices.ico'],
    'discos': ['plugins/wintools/icons/disks.ico'],
    'reprodutor': ['plugins/wintools/icons/player.ico'],
    'acessorios': ['plugins/wintools/icons/hub.ico'],
    'cine': ['plugins/wintools/icons/cine.ico'],
    'avisos': ['plugins/wintools/icons/notify.ico'],
}


def svg(g, s):
    # up to 24 px the plate reaches the edges and the drawing grows 18%: every pixel counts there
    if s <= 24:
        body = f'<rect x="1" y="1" width="46" height="46" rx="9" fill="{PLATE}"/><g transform="translate(-4.32 -4.32) scale(1.18)">{g}</g>'
    else:
        body = f'<rect x="3" y="3" width="42" height="42" rx="9" fill="{PLATE}"/>{g}'
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="{s}" height="{s}" viewBox="0 0 48 48">{body}</svg>'


def decode(path):
    d = open(path, 'rb').read()
    i, z, w, h, kind = 8, b'', 0, 0, 0
    while i < len(d):
        n, t = struct.unpack('>I4s', d[i:i + 8])
        b = d[i + 8:i + 8 + n]
        if t == b'IHDR':
            w, h, depth, kind = struct.unpack('>IIBB', b[:10])
            assert depth == 8 and kind == 6, 'the page must be transparent'
        if t == b'IDAT':
            z += b
        i += 12 + n
    raw, st, prev, rows = zlib.decompress(z), w * 4, bytearray(w * 4), []
    for y in range(h):
        f, r = raw[y * (st + 1)], bytearray(raw[y * (st + 1) + 1:(y + 1) * (st + 1)])
        for x in range(st):
            a, u = (r[x - 4] if x > 3 else 0), prev[x]
            c = prev[x - 4] if x > 3 else 0
            if f == 1: r[x] = (r[x] + a) & 255
            elif f == 2: r[x] = (r[x] + u) & 255
            elif f == 3: r[x] = (r[x] + (a + u) // 2) & 255
            elif f == 4:
                p = a + u - c
                pa, pb, pc = abs(p - a), abs(p - u), abs(p - c)
                r[x] = (r[x] + (a if pa <= pb and pa <= pc else u if pb <= pc else c)) & 255
        rows.append(r)
        prev = r
    return rows


def png(rows, s):
    ch = lambda t, b: struct.pack('>I', len(b)) + t + b + struct.pack('>I', zlib.crc32(t + b))
    return b'\x89PNG\r\n\x1a\n' + ch(b'IHDR', struct.pack('>IIBBBBB', s, s, 8, 6, 0, 0, 0)) + ch(b'IDAT', zlib.compress(b''.join(b'\0' + bytes(r) for r in rows), 9)) + ch(b'IEND', b'')


def bmp(rows, s):
    out = struct.pack('<IiiHHIIiiII', 40, s, s * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    for r in reversed(rows):
        for x in range(0, s * 4, 4):
            out += bytes((r[x + 2], r[x + 1], r[x], r[x + 3]))
    return out + b'\0' * (((s + 31) // 32 * 4) * s)


def main():
    logos, work = json.load(open(sys.argv[1], encoding='utf-8')), os.path.abspath(sys.argv[2])
    names, width = list(OUT), sum(SIZES)
    page = '<style>*{margin:0}body{width:%dpx}div{height:256px;display:flex;align-items:flex-start}svg{flex:none;display:block}</style>' % width
    page += ''.join('<div>' + ''.join(svg(logos[n], s) for s in SIZES) + '</div>' for n in names)
    html, shot = os.path.join(work, 'sheet.html'), os.path.join(work, 'sheet.png')
    open(html, 'w', encoding='utf-8').write(page)
    subprocess.run([next(c for c in CHROME if os.path.exists(c)), '--headless=new', '--disable-gpu', '--hide-scrollbars', '--default-background-color=00000000',
                    '--user-data-dir=' + os.path.join(work, 'prof'), f'--window-size={width},{256 * len(names)}', '--screenshot=' + shot, 'file:///' + html.replace('\\', '/')], check=True, capture_output=True)
    rows = decode(shot)
    for k, n in enumerate(names):
        x, parts = 0, []
        for s in SIZES:
            cut = [r[x * 4:(x + s) * 4] for r in rows[k * 256:k * 256 + s]]
            x += s
            parts.append(png(cut, s) if s >= 64 else bmp(cut, s))
        head, at = struct.pack('<HHH', 0, 1, len(SIZES)), 6 + 16 * len(SIZES)
        for s, b in zip(SIZES, parts):
            head += struct.pack('<BBBBHHII', s & 255, s & 255, 0, 0, 1, 32, len(b), at)
            at += len(b)
        for p in OUT[n]:
            open(os.path.join(ROOT, p), 'wb').write(head + b''.join(parts))
    print(len(names), 'logos,', sum(map(len, OUT.values())), 'icons')


main()
