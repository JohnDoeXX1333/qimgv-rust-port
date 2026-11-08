#!/usr/bin/env python3
"""Generate OpenCV goldens for qimgv scalingFilter levels 2 to 4.

Reproduces upstream ImageLib::scaled_CV (qimgv/utils/imagelib.cpp:186-222) with cv2.
Run from this directory: python3 gen_goldens.py
"""
import cv2
import numpy as np

rng = np.random.default_rng(20261108)
h, w = 192, 256
y, x = np.mgrid[0:h, 0:w]
src = np.zeros((h, w, 4), np.uint8)
src[..., 0] = (x * 255 // (w - 1)).astype(np.uint8)
src[..., 1] = (y * 255 // (h - 1)).astype(np.uint8)
src[..., 2] = ((x // 8 + y // 8) % 2 * 200).astype(np.uint8)
src[..., 3] = 255
src[64:128, 96:160, :3] = rng.integers(0, 256, (64, 64, 3), dtype=np.uint8)
src[16:48, 16:48, 3] = 96
cv2.imwrite("source.png", cv2.cvtColor(src, cv2.COLOR_RGBA2BGRA))


def scaled_cv(img, dw, dh, interp, sharpen):
    sw = img.shape[1]
    if dw > sw:
        return cv2.resize(img, (dw, dh), interpolation=interp)
    scale = np.float32(dw) / np.float32(sw)
    if scale < 0.5 and interp != cv2.INTER_NEAREST:
        if interp == cv2.INTER_CUBIC:
            sharpen = 1
        interp = cv2.INTER_AREA
    dst = cv2.resize(img, (dw, dh), interpolation=interp)
    if not sharpen or interp == cv2.INTER_NEAREST:
        return dst
    amount = 0.25 * sharpen
    blurred = cv2.GaussianBlur(dst, (0, 0), 2)
    return cv2.addWeighted(dst, 1.0 + amount, blurred, -amount, 0)


levels = {2: (cv2.INTER_LINEAR, 0), 3: (cv2.INTER_CUBIC, 0), 4: (cv2.INTER_CUBIC, 1)}
sizes = {"down4": (64, 48), "down075": (192, 144), "up2": (512, 384)}
for level, (interp, sharpen) in levels.items():
    for name, (dw, dh) in sizes.items():
        out = scaled_cv(src, dw, dh, interp, sharpen)
        cv2.imwrite(f"level{level}_{name}.png", cv2.cvtColor(out, cv2.COLOR_RGBA2BGRA))
print("opencv", cv2.__version__)
