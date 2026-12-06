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
COLS, ROWS = 170, 26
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
    y1, x1 = SOURCE_Y + ROWS * CELL_H, SOURCE_X + COLS * CELL_W
    if img.shape[0] < y1 or img.shape[1] < x1:
        raise ValueError("use the approved 1672×941 desktop mockup")
    crop = img[SOURCE_Y:y1, SOURCE_X:x1].copy()
    # Ignore the mock's button; the runtime toolbar supplies its own controls.
    crop[45:105, 1455-SOURCE_X:] = 8.0
    return np.maximum(crop-11.0,0.0)


def fit(target, atlas):
    rows, cols = (target.shape[0]//CELL_H, target.shape[1]//CELL_W)
    samples = target.reshape(rows,CELL_H,cols,CELL_W).transpose(0,2,1,3)
    samples = samples.reshape(rows*cols,CELL_W*CELL_H)
    templates = atlas.reshape(len(atlas),-1).astype(np.float32)
    counts = templates.sum(axis=1)
    dot = samples @ templates.T
    # Solve gray ink under a positive least-squares objective. Quantization
    # preserves readable light and dark planes, while suppressing near-black noise.
    inks = np.clip(np.round((dot / counts)/12.0),0,20)
    amp = inks * 12.0
    gain = 2*amp*dot - amp**2*counts
    # Don't fill a noisy shadow with a faint block just to shave off a few errors.
    gain -= (5.0**2)*counts
    idx = gain.argmax(axis=1)
    hit = inks[np.arange(len(samples)),idx].astype(np.uint8)
    hit[(samples.max(axis=1)<29) | (gain[np.arange(len(samples)),idx]<=0)] = 0
    return idx.reshape(rows,cols),hit.reshape(rows,cols)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference")
    parser.add_argument("font")
    parser.add_argument("--preview")
    args = parser.parse_args()
    atlas, labels = candidates(args.font)
    target=target_luminance(args.reference)
    shape, ink=fit(target,atlas)
    used=sorted(set(shape[ink>0].tolist()))
    remap={g:i+1 for i,g in enumerate(used)}
    assets=Path("assets")
    tiles=["# Glyph stroke atlas, 5×7: seven five-bit hex rows and mnemonic."]
    for i in used:
        bit_rows=["%02X" % sum(int(v)<<(CELL_W-1-x) for x,v in enumerate(r)) for r in atlas[i]]
        tiles.append("".join(bit_rows)+" "+labels[i])
    (assets/"cathedral.glyphs").write_text("\n".join(tiles)+"\n",encoding="utf-8")
    grid=["# Character cells: glyph ID and brightness level (hex), 0000 = blank."]
    for sy, si in zip(shape,ink):
        grid.append("".join(f"{remap[id]:02X}{a:02X}" if a else "0000" for id,a in zip(sy,si)))
    (assets/"cathedral.ansi-grid").write_text("\n".join(grid)+"\n",encoding="utf-8")
    if args.preview:
        composed=atlas[shape].astype(np.float32)*ink[:,:,None,None]*12.0
        result=composed.transpose(0,2,1,3).reshape(target.shape)
        Image.fromarray(np.uint8(np.clip(result+9,0,255))).save(args.preview)
        # Compare downsampled composition rather than raw antialias pixels.
        blur=lambda arr: Image.fromarray(np.uint8(np.clip(arr,0,255))).resize((85,18),Image.Resampling.BOX)
        u,v=np.asarray(blur(target),float),np.asarray(blur(result),float)
        print(f"glyphs: {len(used)}, visible cells: {(ink>0).sum()}, composition correlation: {np.corrcoef(u.ravel(),v.ravel())[0,1]:.3f}")
if __name__=="__main__":
    main()
