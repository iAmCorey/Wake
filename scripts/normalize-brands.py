#!/usr/bin/env python3
# 用法: python3 scripts/normalize-brands.py <原图目录> <输出目录>
# 新加一家 agent 的品牌图:原图放进一个目录,在 T 里写它的占比,跑一遍,把输出拷进 crates/wake-core/assets/brands/。
# 规则见 DESIGN.md「品牌 PNG」那条。依赖 Pillow 与 numpy
# 品牌 PNG 归一:按可见图案的最长边缩到目标占比,640×640 居中透明底;白底的先从四角抠掉连通的白色
import sys, os, glob
from collections import deque
import numpy as np
from PIL import Image
SRC, DST = sys.argv[1], sys.argv[2]
T = {'grok-bot':.90,'qwenwork':.90,'finch':.90,'zcode':.88,'kiro':.88,'omp':.88,
     'codebuddy':.90,'workbuddy':.90,'kilo':.88,'opencode':.90,'pi':.78,'kimi':.88,'qoder':.92,
     'cursor':.94,'devin':.94,'doubao-work':.94,'droid':.96,'hermes':.98,'openclaw':.98,
     'antigravity':.94,'gemini':.98,'codex':.98,'grok':.94,'copilot':.98}
# 不透明白底(白色连到四角)的:抠掉
# hermes-light 的脸、领口是白的,经脖子连到下边缘:只抠每一行图案左右两端以外的白(脸夹在头发
# 中间,不在这个范围);openclaw 的白底只连着外面,整片连通的抠掉。workbuddy 的四角也是白的,
# 但猫头的白连到了方块边上,按颜色抠会抠掉猫:按绿色方块量出圆角矩形,外面的透明
KNOCKOUT = {'openclaw': 'flood', 'hermes-light': 'outside_rows', 'workbuddy': 'rounded_tile'}
# 自带白色 / 近白圆角方块的:浅底上方块看不见,只剩里面的图案,按方块归一会显小。这两张是
# 手工去掉方块、按图案放大的成品(Alma 人物内部的白保留,深浅共用一张),脚本不碰它们
HAND_MADE = {'alma', 'craft-agents'}

def rounded_tile(img):
    from PIL import ImageDraw
    p = np.asarray(img).astype(np.int32).copy()
    h, w = p.shape[:2]
    ink = (p[..., :3].min(2) < 235) & (p[..., 3] > 200)
    xs = np.where(ink.sum(0) > 8)[0]; ys = np.where(ink.sum(1) > 8)[0]
    x0, x1, y0, y1 = xs.min(), xs.max() + 1, ys.min(), ys.max() + 1
    # 圆角半径 = 从顶边往下,左边缘第一次贴到方块左边的那一行有多深
    r = 0
    for d in range(0, (y1 - y0) // 2):
        row = np.where(ink[y0 + d])[0]
        if len(row) and row.min() <= x0 + 1:
            r = d
            break
    k = 4
    m = Image.new('L', (w * k, h * k), 0)
    # 往里收 4px:方块边缘抗锯齿的那圈还带着白,留着在深色底上是一道白边
    inset = 4
    ImageDraw.Draw(m).rounded_rectangle(
        ((x0 + inset) * k, (y0 + inset) * k, (x1 - inset) * k - 1, (y1 - inset) * k - 1),
        # 半径比量出来的略大:收进去的矩形角上不能比绿色的圆角更往外
        radius=(r + 2) * k, fill=255)
    m = np.asarray(m.resize((w, h), Image.LANCZOS)).astype(np.int32)
    before = (p[..., 3] > 0).sum()
    p[..., 3] = np.minimum(p[..., 3], m)
    return Image.fromarray(p.astype(np.uint8), 'RGBA'), int(before - (p[..., 3] > 0).sum())

def knockout(img, mode):
    if mode == 'rounded_tile':
        return rounded_tile(img)
    p = np.asarray(img).astype(np.int32).copy()
    h, w = p.shape[:2]
    white = (p[..., :3].min(2) >= 235) & (p[..., 3] > 200)
    if mode == 'outside_rows':
        ink = ~white & (p[..., 3] > 200)
        allowed = np.ones((h, w), bool)
        for y in range(h):
            xs = np.where(ink[y])[0]
            if len(xs):
                allowed[y, xs.min():xs.max() + 1] = False
        white &= allowed
    seen = np.zeros((h, w), bool)
    q = deque()
    for (x, y) in [(0, 0), (w-1, 0), (0, h-1), (w-1, h-1)]:
        if white[y, x]:
            seen[y, x] = True; q.append((x, y))
    while q:
        x, y = q.popleft()
        for dx, dy in ((1,0),(-1,0),(0,1),(0,-1)):
            nx, ny = x+dx, y+dy
            if 0 <= nx < w and 0 <= ny < h and not seen[ny, nx] and white[ny, nx]:
                seen[ny, nx] = True; q.append((nx, ny))
    p[seen, 3] = 0
    # 抗锯齿边:挨着抠掉区域、偏白的像素按白的程度降透明度,免得留一圈白边
    near = np.zeros_like(seen)
    near[1:, :] |= seen[:-1, :]; near[:-1, :] |= seen[1:, :]; near[:, 1:] |= seen[:, :-1]; near[:, :-1] |= seen[:, 1:]
    edge = near & ~seen & (p[..., 3] > 0)
    mn = p[..., :3].min(2)
    soft = edge & (mn > 150)
    p[soft, 3] = np.clip((255 - mn[soft]) * 255 // 105, 0, 255)
    return Image.fromarray(p.astype(np.uint8), 'RGBA'), int(seen.sum())

def bbox(img):
    p = np.asarray(img).astype(int); m = p[..., 3] > 140
    xs = np.where(m.sum(0) > 8)[0]; ys = np.where(m.sum(1) > 8)[0]
    return xs.min(), ys.min(), xs.max() + 1, ys.max() + 1

for f in sorted(glob.glob(os.path.join(SRC, '*.png'))):
    n = os.path.basename(f)[:-4]; k = n.replace('-light', '')
    if k in HAND_MADE:
        print(f'{n:20s} skipped (hand-made, keep crates/wake-core/assets/brands/{n}.png)')
        continue
    img = Image.open(f).convert('RGBA')
    removed = 0
    if n in KNOCKOUT:
        img, removed = knockout(img, KNOCKOUT[n])
    c = img.crop(bbox(img)); w, h = c.size; t = T.get(k, 1.0)
    s = t * 640 / max(w, h)
    c = c.resize((max(1, round(w * s)), max(1, round(h * s))), Image.LANCZOS)
    o = Image.new('RGBA', (640, 640), (0, 0, 0, 0))
    o.paste(c, ((640 - c.width) // 2, (640 - c.height) // 2))
    o.save(os.path.join(DST, n + '.png'), optimize=True)
    print(f'{n:20s} src={Image.open(f).size} crop={w}x{h} target={t} scale={s:.2f} knocked={removed}')
