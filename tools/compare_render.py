"""Compare bicubic and DLSS renders against a native 4K rendering reference.

Run: python tools/compare_render.py FOLDER
FOLDER contains native.png, input.png (1080p), and dlss.png (4K).
Requires NumPy and Pillow. Outputs JSON with RGB pixel-fidelity metrics.
"""

import argparse
import json
import math
from pathlib import Path

import numpy as np
from PIL import Image


REFERENCE_SIZE = (3840, 2160)
INPUT_SIZE = (1920, 1080)
BACKGROUND = np.array([18, 18, 24], dtype=np.int16)
GRADIENT_PERCENTILE = 80


def load(folder, name, size):
    path = folder / name
    with Image.open(path) as image:
        if image.format != "PNG" or image.size != size:
            raise ValueError(f"{name} must be a {size[0]}x{size[1]} PNG.")
        rgba = np.asarray(image.convert("RGBA"))
    return rgba


def masks(reference, background_tolerance):
    rgb = reference[:, :, :3].astype(np.int16)
    visible = (reference[:, :, 3] != 0) & np.any(rgb != 0, axis=2)
    subject = visible & (np.max(np.abs(rgb - BACKGROUND), axis=2) > background_tolerance)
    if not subject.any():
        raise ValueError("No nonblank subject pixels found in native.png.")

    # Central differences only use fully foreground neighborhoods. This
    # keeps the silhouette against the clear color from dominating detail.
    interior = np.zeros(subject.shape, dtype=bool)
    interior[1:-1, 1:-1] = (
        subject[1:-1, 1:-1]
        & subject[1:-1, :-2]
        & subject[1:-1, 2:]
        & subject[:-2, 1:-1]
        & subject[2:, 1:-1]
    )
    # Promote each channel separately so bright samples do not overflow.
    luminance = (
        rgb[:, :, 0].astype(np.int32) * 54
        + rgb[:, :, 1].astype(np.int32) * 183
        + rgb[:, :, 2].astype(np.int32) * 19
    ).astype(np.float32) / 256
    magnitude = np.zeros(subject.shape, dtype=np.float32)
    magnitude[1:-1, 1:-1] = np.hypot(
        (luminance[1:-1, 2:] - luminance[1:-1, :-2]) * 0.5,
        (luminance[2:, 1:-1] - luminance[:-2, 1:-1]) * 0.5,
    )
    nonflat = magnitude[interior & (magnitude >= 2)]
    threshold = float(np.percentile(nonflat, GRADIENT_PERCENTILE)) if nonflat.size else None
    detail = interior & (magnitude >= threshold) if threshold is not None else np.zeros_like(subject)
    return subject, detail, threshold


def opaque_rgb(rgba):
    rgb = rgba[:, :, :3].copy()
    rgb[rgba[:, :, 3] == 0] = 0
    return rgb


def metrics(reference, candidate, mask):
    count = int(np.count_nonzero(mask))
    if not count:
        return {"pixels": 0, "mae": None, "rmse": None, "psnr_db": None, "exact_match": None}
    difference = reference[mask].astype(np.float32) - candidate[mask]
    mae = float(np.mean(np.abs(difference), dtype=np.float64))
    rmse = float(np.sqrt(np.mean(np.square(difference), dtype=np.float64)))
    return {
        "pixels": count,
        "mae": mae,
        "rmse": rmse,
        "psnr_db": 20 * math.log10(255 / rmse) if rmse else None,
        "exact_match": rmse == 0,
    }


def compare(folder, background_tolerance):
    reference = load(folder, "native.png", REFERENCE_SIZE)
    subject, detail, threshold = masks(reference, background_tolerance)
    reference = opaque_rgb(reference)
    input_rgb = opaque_rgb(load(folder, "input.png", INPUT_SIZE))
    bicubic = np.asarray(Image.fromarray(input_rgb).resize(REFERENCE_SIZE, Image.Resampling.BICUBIC))
    dlss = opaque_rgb(load(folder, "dlss.png", REFERENCE_SIZE))
    results = {}
    for name, mask in (("subject", subject), ("high_gradient_subject", detail)):
        base = metrics(reference, bicubic, mask)
        candidate = metrics(reference, dlss, mask)
        results[name] = {
            "bicubic": base,
            "dlss": candidate,
            "dlss_minus_bicubic": {
                metric: candidate[metric] - base[metric]
                if candidate[metric] is not None and base[metric] is not None else None
                for metric in ("mae", "rmse", "psnr_db")
            },
        }
    return {
        "reference": "native.png",
        "candidate": "dlss.png",
        "baseline": "input.png resized with Pillow bicubic",
        "size": REFERENCE_SIZE,
        "background_rgb": BACKGROUND.tolist(),
        "background_tolerance": background_tolerance,
        "high_gradient_percentile": GRADIENT_PERCENTILE,
        "high_gradient_threshold": threshold,
        "results": results,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--background-tolerance", type=int, default=3, metavar="LEVELS")
    options = parser.parse_args()
    if not 0 <= options.background_tolerance <= 32:
        parser.error("--background-tolerance must be between 0 and 32.")
    try:
        print(json.dumps(compare(options.folder, options.background_tolerance), indent=2, allow_nan=False))
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
