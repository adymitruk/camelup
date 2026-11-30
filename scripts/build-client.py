#!/usr/bin/env python3
"""Build dist/index.html from web/client-template.html + web/scene3d.js + web/client-controller.js
and copy web/solo.html into dist/.

Run from repo root:
    python3 scripts/build-client.py
"""
import pathlib
import re
import shutil
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
WEB = ROOT / "web"
DIST = ROOT / "dist"
DIST.mkdir(parents=True, exist_ok=True)

TEMPLATE = WEB / "client-template.html"
SCENE3D = WEB / "scene3d.js"
CONTROLLER = WEB / "client-controller.js"
OUT = DIST / "index.html"

html = TEMPLATE.read_text(encoding="utf-8")
scene3d = SCENE3D.read_text(encoding="utf-8")
controller = CONTROLLER.read_text(encoding="utf-8")

if "/*__SCENE3D__*/" not in controller:
    raise SystemExit("placeholder /*__SCENE3D__*/ not found in web/client-controller.js")
if "/*__APP__*/" not in html:
    raise SystemExit("placeholder /*__APP__*/ not found in web/client-template.html")

app = controller.replace("/*__SCENE3D__*/", scene3d)
html = html.replace("/*__APP__*/", app)
OUT.write_text(html, encoding="utf-8")

for marker in ("__SCENE3D__", "__APP__"):
    if marker in html:
        raise SystemExit(f"placeholder left in output: {marker}")

if (WEB / "solo.html").exists():
    shutil.copyfile(WEB / "solo.html", DIST / "solo.html")

scripts = re.findall(r"<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)</script>", html)
if shutil.which("node") and scripts:
    check_file = pathlib.Path("/tmp/camelup-client-check.js")
    check_file.write_text(scripts[-1], encoding="utf-8")
    subprocess.run(["node", "--check", str(check_file)], check=True)
    check_file.unlink(missing_ok=True)
print(f"wrote {OUT} ({len(html)} bytes, inline script {len(scripts[-1])} bytes) — JS syntax OK")
