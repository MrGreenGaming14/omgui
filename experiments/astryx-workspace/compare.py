"""Make matching-size native/Astryx contact sheets (requires Pillow)."""
import argparse
from pathlib import Path

from PIL import Image, ImageDraw

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("native", type=Path, help="OMGUI_WORKSPACE_CAPTURE_DIR from tests::visual::workspace::populated_workspace_goldens")
parser.add_argument("astryx", type=Path, help="Output directory from run.sh")
args = parser.parse_args()
for mode in ("light", "dark"):
    for size in ("wide", "narrow"):
        suffix = f"{mode}-{size}.png"
        with (Image.open(args.native / suffix) as native,
              Image.open(args.astryx / f"astryx-{suffix}") as astryx):
            if native.size != astryx.size:
                raise ValueError(f"{suffix}: mismatched viewports {native.size} and {astryx.size}")
            width, height = native.size
            sheet = Image.new("RGB", (2 * width + 8, height + 32), (35, 35, 35))
            sheet.paste(native, (0, 32))
            sheet.paste(astryx, (width + 8, 32))
            draw = ImageDraw.Draw(sheet)
            draw.text((12, 8), "Native Iced", fill="white")
            draw.text((width + 20, 8), "Astryx - offscreen Chromium", fill="white")
            sheet.save(args.astryx / f"compare-{suffix}")
