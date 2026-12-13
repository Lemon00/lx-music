"""Render the editable SVG into PNGs and Windows ICO; needs Pillow and librsvg."""
from pathlib import Path
import argparse
import shutil
import subprocess
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
SIZES = (16, 24, 32, 48, 64, 128, 256, 512)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--renderer', default=shutil.which('rsvg-convert'))
    parser.add_argument('--resource-compiler', default=shutil.which('glib-compile-resources'))
    args = parser.parse_args()
    if not args.renderer:
        parser.error('Install librsvg/rsvg-convert or pass --renderer <path>')
    if not args.resource_compiler:
        parser.error('Install glib-compile-resources or pass --resource-compiler <path>')
    icons = ROOT / 'resources/icons'
    for size in (*SIZES, 1024):
        output = (icons / f'hicolor/{size}x{size}/apps/org.lxmusic.gtk.png'
                  if size != 1024 else icons / 'icon.png')
        output.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run([args.renderer, '-w', str(size), '-h', str(size),
                        '-o', str(output), str(icons / 'icon.svg')], check=True)
    scalable = icons / 'hicolor/scalable/apps/org.lxmusic.gtk.svg'
    scalable.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(icons / 'icon.svg', scalable)
    with Image.open(icons / 'icon.png') as source:
        source.save(icons / 'icon.ico', sizes=[(s, s) for s in SIZES if s <= 256])
    with Image.open(icons / 'icon.ico') as ico:
        assert ico.ico.sizes() == {(s, s) for s in SIZES if s <= 256}
    subprocess.run([args.resource_compiler, str(icons / 'icons.gresource.xml'),
                    '--sourcedir', str(icons), '--target', str(icons / 'icons.gresource')], check=True)
    print('Generated SVG, 1024px master, 8 theme PNG sizes and 7-frame Windows ICO')


if __name__ == '__main__':
    main()
