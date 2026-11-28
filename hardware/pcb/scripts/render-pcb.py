import json, re, math, sys
from PIL import Image, ImageDraw, ImageFont

import os
HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, '..', 'nrf52840 gps tracker', 'pcb', 'PCB1.epcb2')
raw = open(SRC, 'r', encoding='utf-8', errors='ignore').read()
pat = re.compile(r'^(\{.*?\})\|\|(.*?)\|?\s*$')

recs = []
for ln in raw.split('\n'):
    ln = ln.strip()
    if not ln:
        continue
    m = pat.match(ln)
    if not m:
        continue
    try:
        head = json.loads(m.group(1))
    except Exception:
        continue
    body = m.group(2).strip()
    try:
        data = json.loads(body) if body else None
    except Exception:
        data = None
    recs.append((head.get('type'), head.get('id'), data, head))

docs, cur = [], None
for t, i, d, h in recs:
    if t == 'DOCHEAD':
        cur = {'id': (d or {}).get('uuid') if isinstance(d, dict) else None, 'type': (d or {}).get('docType') if isinstance(d, dict) else None, 'objs': {}}
        docs.append(cur)
    elif cur is not None:
        cur['objs'][(t, i)] = d

byid = {d['id']: d for d in docs}
pcb = [d for d in docs if d['type'] == 'PCB'][0]
live = {k: v for k, v in pcb['objs'].items() if v is not None}

# ---------- 组件 + designator ----------
designators = {}
for (t, i), d in live.items():
    if t == 'ATTR' and d.get('key') == 'Designator':
        designators[d.get('parentId')] = d.get('value')

comps = []
for (t, i), d in live.items():
    if t != 'COMPONENT':
        continue
    fp_uuid = None
    for (t2, i2), a in live.items():
        if t2 == 'ATTR' and a.get('parentId') == i and a.get('key') == 'Footprint':
            fp_uuid = a.get('value')
            break
    comps.append({'id': i, 'x': d['x'], 'y': d['y'], 'angle': d.get('angle', 0),
                  'layer': d.get('layerId', 1), 'fp': fp_uuid,
                  'des': designators.get(i, '?')})

# ---------- 焊盘（从封装文档取，按组件变换）----------
def rot(x, y, a):
    r = math.radians(a)
    return x*math.cos(r) - y*math.sin(r), x*math.sin(r) + y*math.cos(r)

pads = []   # (x, y, w, h, shape, layer, th)
for c in comps:
    fp = byid.get(c['fp'])
    if not fp:
        continue
    for (t, i), d in fp['objs'].items():
        if t != 'PAD' or d is None:
            continue
        px, py = rot(d['centerX'], d['centerY'], c['angle'])
        # bottom 面组件镜像
        if c['layer'] == 2:
            px = -px
        x, y = c['x'] + px, c['y'] + py
        p = d.get('defaultPad') or {}
        w = p.get('width', 0) or 0
        h = p.get('height', 0) or 0
        th = d.get('hole') is not None
        pads.append((x, y, w, h, p.get('padType', 'ELLIPSE'), d.get('layerId', 1), th))

# ---------- 走线 / 过孔 / 板框 ----------
tracks = []
for (t, i), d in live.items():
    if t != 'LINE':
        continue
    tracks.append((d['startX'], d['startY'], d['endX'], d['endY'],
                   d.get('width', 10), d.get('layerId', 1), d.get('netName', '')))

vias = []
for (t, i), d in live.items():
    if t != 'VIA':
        continue
    vias.append((d['centerX'], d['centerY'], d.get('viaDiameter', 24), d.get('holeDiameter', 12)))

outline = []
for (t, i), d in live.items():
    if t == 'POLY' and d.get('layerId') == 11:
        path = d.get('path') or []
        nums = [v for v in path if isinstance(v, (int, float))]
        outline = [(nums[k], nums[k+1]) for k in range(0, len(nums)-1, 2)]
        break

print(f'组件={len(comps)} 焊盘={len(pads)} 走线={len(tracks)} 过孔={len(vias)} 板框点={len(outline)}')

# ---------- 渲染 ----------
X0, X1 = -60, 3800
Y0, Y1 = -1240, 60
W = 2400
sc = W / (X1 - X0)
H = int((Y1 - Y0) * sc)
M = 40

def to_px(x, y):
    return M + (x - X0) * sc, M + (Y1 - y) * sc

BG = (18, 18, 22)
COL_TRACK = {1: (220, 60, 60), 2: (70, 110, 235)}
COL_PAD = {1: (235, 200, 90), 2: (140, 190, 255), 12: (200, 200, 200)}
COL_VIA = (120, 220, 120)

def render(layers, title):
    img = Image.new('RGB', (W + 2*M, H + 2*M), BG)
    dr = ImageDraw.Draw(img, 'RGBA')
    # 板框填充
    if outline:
        poly = [to_px(x, y) for x, y in outline]
        dr.polygon(poly, fill=(32, 26, 44), outline=(220, 60, 220))
        dr.line(poly + [poly[0]], fill=(220, 60, 220), width=3)
    # 焊盘
    for x, y, w, h, shape, layer, th in pads:
        if th:
            pass
        elif layer not in layers:
            continue
        cx, cy = to_px(x, y)
        rw, rh = max(w*sc/2, 1), max(h*sc/2, 1)
        col = COL_PAD.get(12 if th else layer, (200, 200, 200))
        dr.ellipse([cx-rw, cy-rh, cx+rw, cy+rh], fill=col)
    # 走线
    for x1, y1, x2, y2, w, layer, net in tracks:
        if layer not in layers:
            continue
        p1, p2 = to_px(x1, y1), to_px(x2, y2)
        dr.line([p1, p2], fill=COL_TRACK.get(layer, (200, 200, 200)), width=max(1, int(w*sc)))
    # 过孔
    for x, y, vd, hd in vias:
        cx, cy = to_px(x, y)
        r = max(vd*sc/2, 2)
        dr.ellipse([cx-r, cy-r, cx+r, cy+r], fill=COL_VIA)
        r2 = max(hd*sc/2, 1)
        dr.ellipse([cx-r2, cy-r2, cx+r2, cy+r2], fill=BG)
    # 位号
    try:
        font = ImageFont.truetype('C:/Windows/Fonts/arial.ttf', 20)
    except Exception:
        font = ImageFont.load_default()
    for c in comps:
        cx, cy = to_px(c['x'], c['y'])
        dr.text((cx+8, cy-8), c['des'], fill=(230, 230, 120), font=font)
    try:
        tfont = ImageFont.truetype('C:/Windows/Fonts/arial.ttf', 30)
    except Exception:
        tfont = font
    dr.text((M, M-34), title, fill=(240, 240, 240), font=tfont)
    return img

top = render({1}, 'TOP  (L1 tracks / pads / vias)')
bot = render({2}, 'BOTTOM  (L2 tracks / pads / vias)')

from datetime import datetime
footer_h = 34
out = Image.new('RGB', (top.width, top.height + bot.height + 20 + footer_h), (10, 10, 12))
out.paste(top, (0, 0))
out.paste(bot, (0, top.height + 20))
_d = ImageDraw.Draw(out)
try:
    _f = ImageFont.truetype('C:/Windows/Fonts/arial.ttf', 18)
except Exception:
    _f = None
_d.text((10, out.height - 26), 'generated from PCB1.epcb2 @d44592e  |  ' + datetime.now().strftime('%Y-%m-%d %H:%M') + '  |  35 components / 148 pads / 376 tracks / 72 vias', fill=(150,150,160), font=_f)
dst = os.path.join(HERE, '..', 'preview-pcb-v2.1.png')
out.save(dst, optimize=True)
print('saved', dst, out.size)
