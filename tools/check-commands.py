"""Fails if the command list drifts between build.rs, capabilities, main.rs and what the UI invokes."""
import json, re, sys
root = "/home/claude/parrot-clone"
build = set(re.findall(r'"(desktop_[a-z_]+)"', open(f"{root}/src-tauri/build.rs").read()))
caps = {p for p in json.load(open(f"{root}/src-tauri/capabilities/default.json"))["permissions"] if p.startswith("allow-desktop-")}
caps = {c[len("allow-"):].replace("-", "_") for c in caps}
main_src = open(f"{root}/src-tauri/src/main.rs").read()
handler = set(re.findall(r'^\s+(desktop_[a-z_]+),$', main_src.split("generate_handler![")[1], re.M))
defined = set(re.findall(r'(?:async )?fn (desktop_[a-z_]+)\(', main_src))
ui = set(re.findall(r'"(desktop_[a-z_]+)"', open(f"{root}/ui/app.js").read()))
ok = True
for name, a, b in [("build.rs vs capability", build, caps), ("build.rs vs handler", build, handler), ("handler vs defined fns", handler, defined)]:
    if a != b:
        ok = False; print(f"MISMATCH {name}: only-left={sorted(a-b)} only-right={sorted(b-a)}")
if ui - build:
    ok = False; print("UI calls undeclared commands:", sorted(ui - build))
print(f"{len(build)} commands; UI uses {len(ui)}; unused by UI: {sorted(build-ui)}")
sys.exit(0 if ok else 1)
