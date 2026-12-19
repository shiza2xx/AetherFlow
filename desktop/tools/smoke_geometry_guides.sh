#!/usr/bin/env bash
# Open one generated guide in the real X11 desktop application and accept it.
# The Rust caller created/restored disposable project data through the real API.
set -euo pipefail
exe="$1"; home="$2"; shots="$3"; root="$4"
export HOME="$home/home" XDG_DATA_HOME="$home/data" XDG_CONFIG_HOME="$home/config"
export XDG_CACHE_HOME="$home/cache" XDG_RUNTIME_DIR="$home/runtime"
export LIBGL_ALWAYS_SOFTWARE=1 WINIT_UNIX_BACKEND=x11
unset WAYLAND_DISPLAY
mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR" "$shots"
chmod 700 "$XDG_RUNTIME_DIR"
cp "$root/asset-studio-jobs.json" "$home/untouched.json"
"$exe" --reduce-motion >"$shots/window.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
window="$(timeout 35s xdotool search --sync --onlyvisible --pid "$pid" --name 'AetherFlow Desktop' | head -1)"
xdotool windowmove "$window" 24 24 windowsize "$window" 1040 650
tap() { xdotool mousemove --window "$window" "$1" "$2" click 1; sleep .6; }
snap() {
  import -window "$window" "$shots/$1.png"
  convert "$shots/$1.png" -resize 200% "$home/ocr.png"
  tesseract "$home/ocr.png" stdout -l eng --psm 11 tsv 2>/dev/null > "$shots/$1.tsv"
}
click_label() {
  local checkpoint="$1" needle="$2" try xy aid
  for try in $(seq 1 6); do
    snap "$checkpoint"
    xy="$(python3 - "$shots/$checkpoint.tsv" "$needle" <<'PY'
import csv, re, sys, collections
lines = collections.defaultdict(list)
for row in csv.DictReader(open(sys.argv[1]), delimiter="\t"):
    if row["level"] == "5" and row["text"].strip():
        lines[tuple(row[k] for k in ("block_num","par_num","line_num"))].append(row)
for words in lines.values():
    joined = " ".join(w["text"] for w in words)
    if re.search(sys.argv[2], joined, re.I):
        for w in words:
            if re.search(sys.argv[2].split(" ")[0].lstrip("^("),w["text"],re.I):
                print((int(w["left"])+int(w["width"])//2)//2, (int(w["top"])+int(w["height"])//2)//2)
                sys.exit(0)
        w=words[0]
        print((int(w["left"])+int(w["width"])//2)//2, (int(w["top"])+int(w["height"])//2)//2)
        break
PY
)"
    if read -r x y <<<"$xy" && [[ -n "${y:-}" ]]; then tap "$x" "$y"; return; fi
    if [[ "${3:-}" == scroll ]]; then xdotool mousemove --window "$window" 600 536 click 5; fi
    sleep .5
  done
  echo "Missing native control: $needle"; cat "$shots/$checkpoint.tsv"; return 1
}
# This fresh workspace intentionally starts without a loaded project.
# Open the specific restored row before navigating to the Assets page.
sleep 1
snap 00-projects
xy="$(python3 - "$shots/00-projects.tsv" <<'PY'
import csv, sys
rows = list(csv.DictReader(open(sys.argv[1]), delimiter="\t"))
module = next((r for r in rows if r["level"] == "5" and r["text"] == "Module"), None)
assert module is not None, "Disposable Module project was not listed"
index = int(module["top"])
match = next(r for r in rows if r["level"] == "5" and r["text"] == "Open"
             and int(r["left"]) > 1600 and abs(int(r["top"])-index) < 70)
print((int(match["left"])+int(match["width"])//2)//2, (int(match["top"])+int(match["height"])//2)//2)
PY
)"
read -r x y <<<"$xy"
tap "$x" "$y"
tap 42 24
click_label 01-home '^Assets$'
click_label 02-assets 'Asset Studio'
click_label 03-list 'Return one module'
click_label 04-geometry 'Review saved guides' scroll
click_label 05-saved '^Open$' scroll
cmp "$home/untouched.json" "$root/asset-studio-jobs.json"
click_label 06-preview 'Accept guide' scroll
for try in $(seq 1 15); do
  if grep -q '"decision"[[:space:]]*:[[:space:]]*"accept"' "$root/asset-studio-jobs.json"; then
    snap 07-accepted
    echo "Real 1040x650 Geometry preview and Accept guide clicks recorded the human decision"
    exit 0
  fi
  sleep .5
done
snap 07-blocked
echo "Guide review was never recorded"; cat "$shots/window.log"; exit 1
