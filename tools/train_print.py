"""Fit a small 2x print filter from locally rendered random type and rules.

Requires NumPy, Pillow and the local system fonts named below.
Run: python tools/train_print.py --output src/photos/learned/weights.rs
"""

import argparse
from pathlib import Path
import string

import numpy as np
from PIL import Image, ImageDraw, ImageFont


TRAIN_FONTS = ("arial.ttf", "calibrib.ttf", "georgia.ttf", "tahoma.ttf", "cour.ttf")
TEST_FONTS = ("timesi.ttf", "verdana.ttf", "cambria.ttc")
WIDTH, HEIGHT = 120, 80
SCALE = 512
BASE = np.zeros((4, 25))
for phase in range(4):
    dx = 1 if phase % 2 else -1
    dy = 1 if phase // 2 else -1
    BASE[phase, [12, 12 + dx, 12 + dy * 5, 12 + dy * 5 + dx]] = [
        9 / 16, 3 / 16, 3 / 16, 1 / 16
    ]


def example(rng, font, chars, band_width):
    paper = int(rng.integers(155, 246))
    image = Image.new("L", (WIDTH, HEIGHT), paper)
    draw = ImageDraw.Draw(image)
    for y in range(-5, HEIGHT, int(rng.integers(13, 22))):
        size = int(rng.integers(11, 23))
        face = ImageFont.truetype(font, size)
        offset = int(rng.integers(-13, 6))
        ink = int(rng.integers(14, 110))
        text = "".join(rng.choice(chars, size=16))
        draw.text((offset, y), text, font=face, fill=ink)
    for _ in range(int(rng.integers(1, 5))):
        x = int(rng.integers(0, WIDTH))
        y = int(rng.integers(0, HEIGHT))
        ink = int(rng.integers(20, 130))
        if rng.integers(2):
            draw.line([(x, y), (min(x + 25, WIDTH), y)], ink, band_width)
        else:
            draw.line([(x, y), (x, min(y + 22, HEIGHT))], ink, band_width)
    if rng.integers(3) == 0:
        image = image.rotate(float(rng.uniform(-11, 11)), Image.Resampling.BILINEAR, fillcolor=paper)
    truth = np.asarray(image, dtype=np.float64)
    if rng.integers(4) == 0:
        truth = 255 - truth
    source = truth.reshape(HEIGHT // 2, 2, WIDTH // 2, 2).mean(axis=(1, 3))
    noise = rng.normal(0, rng.uniform(0.4, 2.0), source.shape)
    source = np.rint(source + noise).clip(0, 255)
    return source, truth


def samples(source):
    pad = np.pad(source, 2, mode="edge")
    window = np.lib.stride_tricks.sliding_window_view(pad, (5, 5)).reshape(-1, 25)
    center = window[:, 12:13]
    dx = window[:, [8, 13, 18]] - window[:, [6, 11, 16]]
    dy = window[:, [16, 17, 18]] - window[:, [6, 7, 8]]
    xx = (dx * dx).sum(axis=1)
    yy = (dy * dy).sum(axis=1)
    xy = (dx * dy).sum(axis=1)
    flat = xx + yy < 500
    group = np.full(len(center), 4)
    group[xx > 2 * yy] = 0
    group[yy > 2 * xx] = 1
    diagonal = (group == 4) & (xy * xy > 0.25 * xx * yy)
    group[diagonal & (xy >= 0)] = 2
    group[diagonal & (xy < 0)] = 3
    group[flat] = 5
    return window, window - center, group


def target(image):
    return image.reshape(HEIGHT // 2, 2, WIDTH // 2, 2).transpose(0, 2, 1, 3).reshape(-1, 4)


def fit(folder):
    rng = np.random.default_rng(619_442)
    xtx = np.zeros((5, 25, 25))
    xty = np.zeros((5, 25, 4))
    for i in range(250):
        source, truth = example(rng, folder / TRAIN_FONTS[i % len(TRAIN_FONTS)],
                                list(string.ascii_letters[:18] + "01234!., -"), 1 + (i % 4))
        window, residual_input, group = samples(source)
        residual_target = target(truth) - window @ BASE.T
        for g in range(5):
            x = residual_input[group == g]
            y = residual_target[group == g]
            xtx[g] += x.T @ x
            xty[g] += x.T @ y
    return np.rint(np.linalg.solve(xtx + 50_000. * np.eye(25), xty).transpose(0, 2, 1) * SCALE).astype(int)


def predict(window, residual_input, group, weights):
    base = window @ BASE.T
    base = np.floor(base + 0.5)
    output = base.copy()
    for g in range(5):
        selected = group == g
        delta = np.floor(residual_input[selected] @ weights[g].T / SCALE + 0.5)
        output[selected] += np.clip(delta, -20, 20)
    lo = window[:, [6, 7, 8, 11, 12, 13, 16, 17, 18]].min(axis=1)
    hi = window[:, [6, 7, 8, 11, 12, 13, 16, 17, 18]].max(axis=1)
    return base, np.clip(output, lo[:, None], hi[:, None])


def check(folder, weights):
    rng = np.random.default_rng(927_115)
    sums = np.zeros((4, 3))
    counts = np.zeros(4)
    for i in range(90):
        band = i % 4
        source, truth = example(rng, folder / TEST_FONTS[i % len(TEST_FONTS)],
                                list("stuvwxyzSTUVWXYZ56789?;: "), band + 1)
        window, residual_input, group = samples(source)
        bilinear, output = predict(window, residual_input, group, weights)
        cubic = target(np.asarray(Image.fromarray(source.astype(np.uint8)).resize(
            (WIDTH, HEIGHT), Image.Resampling.BICUBIC), dtype=np.float64))
        want = target(truth)
        # Score textured neighborhoods so paper margins cannot hide errors.
        visible = np.ptp(window, axis=1) >= 24
        sums[band] += [np.sum((np.rint(value[visible]) - want[visible]) ** 2)
                       for value in (bilinear, cubic, output)]
        counts[band] += 4 * visible.sum()
    print("Stroke widths 1-4, RMSE (bilinear, bicubic, learned)")
    print(np.round(np.sqrt(sums / counts[:, None]), 3))
    aggregate = np.sqrt(sums.sum(axis=0) / counts.sum())
    print("Aggregate:", aggregate.round(3))
    return aggregate[2] < 0.98 * aggregate[1] and np.all(sums[:, 2] < sums[:, 1])


def write_kernels(path, weights):
    lines = [
        "// Generated by tools/train_print.py. Do not edit coefficients by hand.",
        f"pub(super) const WEIGHT_SCALE: i32 = {SCALE};",
        "pub(super) const WEIGHTS: [[[i16; 25]; 4]; 5] = [",
    ]
    for group in weights:
        lines.append("    [")
        for phase in group:
            lines.append("        [" + ", ".join(str(v) for v in phase) + "],")
        lines.append("    ],")
    lines.append("];")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--font-dir", type=Path, default=Path("C:/Windows/Fonts"))
    cli.add_argument("--output", type=Path, required=True)
    options = cli.parse_args()
    kernels = fit(options.font_dir)
    if not check(options.font_dir, kernels):
        raise SystemExit("Held-out quality did not meet the threshold.")
    write_kernels(options.output, kernels)
