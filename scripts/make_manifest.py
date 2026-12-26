"""產生 dist/update.txt（格式見 crates/update/src/lib.rs）。"""
import hashlib, pathlib
ROOT = pathlib.Path(__file__).resolve().parent.parent
ver = (ROOT / "VERSION").read_text().strip(); b = (ROOT / f"dist/Chuanye-Setup-{ver}.exe").read_bytes()
(ROOT / "dist/update.txt").write_text(f"version={ver}\nsize={len(b)}\nsha256={hashlib.sha256(b).hexdigest()}\n", encoding="ascii", newline="\n")
print((ROOT / "dist/update.txt").read_text())
