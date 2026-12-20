"""Render assets/logo.svg into assets/fortress.ico and assets/icon-256.png.

Uses headless Microsoft Edge (or Chrome) as the SVG renderer, so it needs no package.
Run from the repository root: python scripts/make_icons.py [path-to-browser]
"""

import base64
import re
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ICON_SIZES: tuple[int, ...] = (16, 20, 24, 32, 40, 48, 64, 128, 256)
WINDOW_ICON_SIZE: int = 256
# ICO entries store 256 as 0: the size field is one byte.
ICO_FULL_SIZE: int = 256
DEFAULT_BROWSER: Path = Path(
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
)
ROOT: Path = Path(__file__).resolve().parent.parent
LOGO: Path = ROOT / "assets" / "logo.svg"
ICO_OUT: Path = ROOT / "assets" / "fortress.ico"
PNG_OUT: Path = ROOT / "assets" / f"icon-{WINDOW_ICON_SIZE}.png"
DATA_URL: re.Pattern[str] = re.compile(
    r'data-size="(\d+)"[^>]*>data:image/png;base64,([A-Za-z0-9+/=]+)<'
)

PAGE: str = """<!doctype html><html><body><script>
const sizes = %s;
const image = new Image();
image.onload = () => {
  for (const size of sizes) {
    const canvas = document.createElement("canvas");
    canvas.width = size;
    canvas.height = size;
    canvas.getContext("2d").drawImage(image, 0, 0, size, size);
    const out = document.createElement("pre");
    out.dataset.size = String(size);
    out.textContent = canvas.toDataURL("image/png");
    document.body.append(out);
  }
};
image.src = "data:image/svg+xml;base64,%s";
</script></body></html>"""


def render_pngs(browser: Path) -> dict[int, bytes]:
    """Draws the logo at every size in a headless browser and returns the PNG bytes."""
    svg = base64.b64encode(LOGO.read_bytes()).decode("ascii")
    with tempfile.TemporaryDirectory() as folder:
        page = Path(folder) / "render.html"
        page.write_text(PAGE % (list(ICON_SIZES), svg), encoding="utf-8")
        command = [
            str(browser),
            "--headless",
            "--disable-gpu",
            "--virtual-time-budget=3000",
            f"--user-data-dir={folder}",
            "--dump-dom",
            page.as_uri(),
        ]
        dom = subprocess.run(
            command, capture_output=True, text=True, check=True, timeout=60
        ).stdout
    rendered = {
        int(size): base64.b64decode(data) for size, data in DATA_URL.findall(dom)
    }
    missing = set(ICON_SIZES) - rendered.keys()
    if missing:
        message = f"The browser did not render sizes {sorted(missing)}."
        raise RuntimeError(message)
    return rendered


def pack_ico(pngs: dict[int, bytes]) -> bytes:
    """Pack the PNGs as they are into one ICO file (supported since Windows Vista)."""
    sizes = sorted(pngs)
    header = struct.pack("<HHH", 0, 1, len(sizes))
    offset = len(header) + 16 * len(sizes)
    entries = b""
    for size in sizes:
        dimension = 0 if size >= ICO_FULL_SIZE else size
        entries += struct.pack(
            "<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(pngs[size]), offset
        )
        offset += len(pngs[size])
    return header + entries + b"".join(pngs[size] for size in sizes)


def main() -> None:
    """Write the icons, using the browser given as first argument if any."""
    browser = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_BROWSER
    pngs = render_pngs(browser)
    ICO_OUT.write_bytes(pack_ico(pngs))
    PNG_OUT.write_bytes(pngs[WINDOW_ICON_SIZE])
    print(f"Wrote {ICO_OUT.relative_to(ROOT)} and {PNG_OUT.relative_to(ROOT)}.")


if __name__ == "__main__":
    main()
