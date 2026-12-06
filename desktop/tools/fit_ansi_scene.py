#!/usr/bin/env python3
"""Offline fitting of the approved mockup's header onto a finite 5x7 glyph grid.

Usage: python tools/fit_ansi_scene.py APPROVED_MOCKUP.png OBEL_MONO.ttf
Run from desktop/. Requires numpy and Pillow. No reference pixels shipped with the
app: output is an editable table of glyph IDs and a quantized gray ink per cell
plus an atlas shared by all cells. For visual QA pass --preview PATH.
"""
import argparse
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

CELL_W, CELL_H = 5, 7
SOURCE_COLS, SOURCE_ROWS = 170, 26
GRIDS = [(111, 17), (138, 21), (170, 26), (201, 31)]
STEP = 8
SOURCE_X, SOURCE_Y = 760, 0
CHARACTERS = ".:;!+*xXoO0Iil1|/=TtHh#%nNwmW[]{}$@()8YABCDGJKLMPRSUZabcdefgjkpqruvyz2345679░▒▓█"


def candidates(font_path):
    masks = []
    labels = []
    seen = set()

    def add(label, pixels):
        m = np.asarray(pixels, dtype=np.uint8).reshape(CELL_H, CELL_W)
        key = m.tobytes()
        if m.any() and key not in seen:
            masks.append(m)
            labels.append(label)
            seen.add(key)

    font = ImageFont.truetype(font_path, 54)
    for ch in CHARACTERS:
        image = Image.new("L", (40, 70))
        draw = ImageDraw.Draw(image)
        box = font.getbbox(ch)
        width = box[2] - box[0]
        if width <= 0:
            continue
        draw.text(((40 - width) / 2 - box[0], 3), ch, font=font, fill=255)
        small = np.asarray(image.resize((CELL_W, CELL_H), Image.Resampling.BOX))
        for threshold in (48, 101, 153):
            bitmap = (small >= threshold).astype(np.uint8)
            add(ch, bitmap)

    def bitmap(*rows):
        return np.array([[int(v) for v in r] for r in rows], dtype=np.uint8)

    # Reusable terminal glyphs with clear strokes on this physical cell grid.
    for name, template in {
        "thin bar": ("00100",) * 7,
        "double bar": ("01010",) * 7,
        "thin panel": ("01110", "01010", "01010", "01010", "01010", "01010", "01110"),
        "panel mullion": ("11111", "10101", "10101", "11111", "10101", "10101", "11111"),
        "plus": ("00000", "00000", "00100", "01110", "00100", "00000", "00000"),
        "colon": ("00000", "00100", "00000", "00000", "00100", "00000", "00000"),
        "backslash": ("10000", "01000", "01000", "00100", "00010", "00010", "00001"),
        "slash": ("00001", "00010", "00010", "00100", "01000", "01000", "10000"),
        "bar & foot": ("00100", "00100", "00100", "00100", "00100", "01110", "00000"),
        "horizontal": ("00000", "00000", "00000", "11111", "00000", "00000", "00000"),
        "two courses": ("00000", "11111", "00000", "00000", "11111", "00000", "00000"),
        "stipples": ("10101", "01010", "10101", "01010", "10101", "01010", "10101"),
        "close seam": ("11101",) * 7,
        "recess": ("11111", "11111", "11011", "11011", "11011", "11011", "11111"),
        "solid": ("11111",) * 7,
        "upper block": ("11111",) * 4 + ("00000",) * 3,
        "lower block": ("00000",) * 3 + ("11111",) * 4,
        "left block": ("11000",) * 7,
        "right block": ("00011",) * 7,
        "broken column": ("00100", "00100", "00100", "00000", "00100", "00100", "00100"),
        "lancet": ("00100","01010","01010","10001","10001","10001","10001"),
        "capital": ("11111","01110","00100","00100","00100","00100","00100"),
        "left tracery": ("00010","00101","01000","01000","10000","10000","10000"),
        "right tracery": ("01000","10100","00010","00010","00001","00001","00001"),
        "pillar light": ("00010","00010","00010","00110","00100","00100","00100"),
        "stone course": ("11111","10000","10000","10000","10000","10000","11111"),
        "fine bracket": ("01110","01000","01000","01000","01000","01000","01110"),
        "branch": ("10100","10100","01000","01000","00100","00100","00100"),
    }.items():
        m = bitmap(*template)
        add(name, m)
        for dx, dy in ((-1, 0), (1, 0), (0, -1), (0, 1)):
            padded = np.pad(m, 1)
            add(name, padded[1-dy:1-dy+CELL_H, 1-dx:1-dx+CELL_W])
    # One punctuation style at distinct positions, not arbitrary bitmap tiles.
    for x in range(CELL_W):
        for y in range(CELL_H):
            m = np.zeros((CELL_H,CELL_W),dtype=np.uint8)
            m[y,x] = 1
            add("dot", m)
            if y+1<CELL_H:
                m[y+1,x]=1
                add("tick",m)
    return np.array(masks), labels


def target_luminance(path):
    img = np.asarray(Image.open(path).convert("L"), dtype=np.float32)
    y1, x1 = SOURCE_Y + SOURCE_ROWS * CELL_H, SOURCE_X + SOURCE_COLS * CELL_W
    if img.shape[0] < y1 or img.shape[1] < x1:
        raise ValueError("use the approved 1672×941 desktop mockup")
    crop = img[SOURCE_Y:y1, SOURCE_X:x1].copy()
    # Ignore the mock's button; the runtime toolbar supplies its own controls.
    crop[45:105, 1455-SOURCE_X:] = 8.0
    return np.maximum(crop-11.0,0.0)


def reduce_reference(luminance, cols, rows):
    # Fit the symbols at their final size. Resizing strokes downstream would
    # randomly drop one-pixel tracery at 100%, 125%, or 150% display scaling.
    ratio = (cols * CELL_W, rows * CELL_H)
    src = Image.fromarray(luminance.astype(np.uint8))
    return np.asarray(src.resize(ratio, Image.Resampling.LANCZOS), dtype=np.float32)


def fit(target, atlas):
    rows, cols = (target.shape[0]//CELL_H, target.shape[1]//CELL_W)
    samples = target.reshape(rows,CELL_H,cols,CELL_W).transpose(0,2,1,3)
    samples = samples.reshape(rows*cols,CELL_W*CELL_H)
    templates = atlas.reshape(len(atlas),-1).astype(np.float32)
    counts = templates.sum(axis=1)
    dot = samples @ templates.T
    inks = np.clip(np.round((dot / counts)/STEP),0,29)
    amp = inks * STEP
    gain = 2*amp*dot - amp**2*counts - 22.0*counts
    batch=np.arange(len(samples))
    primary = gain.argmax(axis=1)
    base_ink = inks[batch,primary].astype(np.uint8)
    base_ink[(samples.max(axis=1)<24) | (gain[batch,primary]<=0)] = 0

    # A separately fitted high or low stroke deepens the stone without feathering.
    # An accent replaces the underlying ink on its own strokes. It can brighten
    # a ridge or carve a dark seam; the rest of the base character stays intact.
    fitted = templates[primary] * (base_ink[:,None]*STEP)
    err = (samples-fitted)**2
    ideal = np.clip(np.round((samples@templates.T/counts)/STEP),0,29)
    target_power=(samples**2)@templates.T
    target_dot=samples@templates.T
    raw=((ideal*STEP)**2)*counts-2*ideal*STEP*target_dot+target_power
    improvement = err@templates.T - raw -18.0*counts
    secondary=improvement.argmax(axis=1)
    accent_ink=ideal[batch,secondary].astype(np.uint8)
    active=(improvement[batch,secondary]>210.) & (base_ink>0)
    # Choose the very best variant. A grade-zero accent is a deliberate cutout.
    result=np.where((templates[secondary]>0)&active[:,None],accent_ink[:,None]*STEP,fitted)
    return (primary.reshape(rows,cols),base_ink.reshape(rows,cols),
            secondary.reshape(rows,cols),accent_ink.reshape(rows,cols),
            active.reshape(rows,cols),result.reshape(rows,cols,CELL_H,CELL_W)
            .transpose(0,2,1,3).reshape(target.shape))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference")
    parser.add_argument("font")
    parser.add_argument("--preview")
    args = parser.parse_args()
    atlas, labels = candidates(args.font)
    source=target_luminance(args.reference)
    results={}
    used=set()
    for cols,rows in GRIDS:
        target=reduce_reference(source,cols,rows)
        a,b,c,d,active,recon=fit(target,atlas)
        used.update(a[b>0].tolist())
        used.update(c[active].tolist())
        results[(cols,rows)]=(a,b,c,d,active,target,recon)
    used=sorted(used)
    assert len(used)<4096
    remap={g:i+1 for i,g in enumerate(used)}
    assets=Path("assets")
    tiles=["# Reusable 5×7 glyph stroke atlas; seven five-bit hex rows and mnemonic."]
    for i in used:
        bit_rows=["%02X" % sum(int(v)<<(CELL_W-1-x) for x,v in enumerate(r)) for r in atlas[i]]
        tiles.append("".join(bit_rows)+" "+labels[i])
    (assets/"cathedral.glyphs").write_text("\n".join(tiles)+"\n",encoding="utf-8")
    grid=["# Character cells: base ID/ink then accent ID/ink, hex; accent can cut out."]
    for (cols,rows),(a,b,c,d,active,target,recon) in results.items():
        grid.append(f"@{cols}x{rows}")
        for ca,cb,cc,cd,enabled in zip(a,b,c,d,active):
            grid.append("".join((f"{remap[i]:03X}{j:02X}" if j else "00000")+
                                (f"{remap[k]:03X}{m:02X}" if yes else "00000")
                                for i,j,k,m,yes in zip(ca,cb,cc,cd,enabled)))
        if args.preview and cols==138:
            Image.fromarray(np.uint8(np.clip(recon+17,0,255))).save(args.preview)
        print(f"{cols*CELL_W}×{rows*CELL_H}: {len(used)} glyphs, {active.sum()} two-tone cells, fit RMSE {np.mean((recon-target)**2)**.5:.2f}")
    (assets/"cathedral.ansi-grid").write_text("\n".join(grid)+"\n",encoding="utf-8")
if __name__=="__main__":
    main()
