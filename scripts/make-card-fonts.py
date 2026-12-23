#!/usr/bin/env python3
# 用法: python3 scripts/make-card-fonts.py <mona-sans-latin-wdth-normal.woff2>
#
# 年度总结的卡片与海报(crates/wake-core/src/wrapped.rs)用的字:Mona Sans(SIL OFL 1.1,web/ 的
# @fontsource-variable/mona-sans 里那份 latin 可变字体)。resvg 0.46 不认可变字体的轴(只画默认
# 实例),所以按图上用到的字重 / 字宽切成静态实例,只留拉丁字母、数字与常用标点(中文走系统字体)。
#
# Mona Sans 保留了字体名 "Mona"(Reserved Font Name):切过的实例是 OFL 说的 Modified Version,
# 不能再叫这个名字,所以改名 WakeCard;版权声明与许可证原样随字体放在 OFL.txt。
# 依赖 fontTools 与 brotli(读 woff2)。改了字重或字宽就重跑一遍,输出直接写进 assets/fonts
import os
import sys

from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

SRC = sys.argv[1]
OUT = os.path.join(os.path.dirname(__file__), '..', 'crates', 'wake-core', 'assets', 'fonts')

# (字重, 字宽 %):与 wrapped.rs 的 `Face` 一一对应。112% 只给最大的那个数和它的单位;400 只给海报的指标标签
FACES = [(400, 100), (500, 100), (550, 100), (600, 100), (650, 100), (700, 100), (750, 112), (800, 112)]

# 可打印 ASCII + Latin-1 + 几个常用标点(– — ‘ ’ “ ” … −)
UNICODES = list(range(0x20, 0x7F)) + list(range(0xA0, 0x100)) + [
    0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2026, 0x2212]


def family(weight, width):
    return f'WakeCard {weight}' + (' Wide' if width != 100 else '')


def make(weight, width):
    font = TTFont(SRC)
    font = instancer.instantiateVariableFont(font, {'wght': weight, 'wdth': width})
    opts = Options()
    opts.layout_features = ['kern', 'liga', 'calt', 'tnum', 'lnum']
    opts.hinting = False
    opts.name_IDs = [0, 13, 14]  # 版权与许可证;名字下面重写
    opts.notdef_outline = True
    sub = Subsetter(opts)
    sub.populate(unicodes=UNICODES)
    sub.subset(font)

    name = font['name']
    fam = family(weight, width)
    ps = fam.replace(' ', '-')
    for nid, text in [(1, fam), (2, 'Regular'), (3, f'{ps};WakeCard'), (4, fam), (6, ps)]:
        name.setName(text, nid, 3, 1, 0x409)
        name.setName(text, nid, 1, 0, 0)
    for rec in [r for r in name.names if r.nameID in (16, 17, 25)]:
        name.removeNames(nameID=rec.nameID)
    os2 = font['OS/2']
    os2.usWeightClass = weight
    os2.usWidthClass = 5 if width == 100 else 6
    os2.fsSelection = (os2.fsSelection & ~0b1100001) | 0b1000000  # REGULAR
    font['head'].macStyle = 0
    for table in ('STAT', 'MVAR', 'HVAR', 'avar', 'fvar', 'gvar', 'DSIG'):
        if table in font:
            del font[table]
    path = os.path.join(OUT, f'{ps}.ttf')
    font.flavor = None  # 源文件是 woff2,存成 TrueType(fontdb 不认 woff2)
    font.save(path)
    return path, os.path.getsize(path)


if __name__ == '__main__':
    os.makedirs(OUT, exist_ok=True)
    for w, s in FACES:
        path, size = make(w, s)
        print(f'{os.path.basename(path):28s} {size:6d} bytes')
