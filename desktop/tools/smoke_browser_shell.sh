#!/usr/bin/env bash
set -euo pipefail

exe="$(realpath "$1")"
captures="$(realpath "$2")"
temp="$(mktemp -d)"
export HOME="$temp/home"
export XDG_DATA_HOME="$temp/data"
export XDG_CONFIG_HOME="$temp/config"
export XDG_CACHE_HOME="$temp/cache"
export XDG_RUNTIME_DIR="$temp/runtime"
export LIBGL_ALWAYS_SOFTWARE=1
export WINIT_UNIX_BACKEND=x11
unset WAYLAND_DISPLAY
mkdir -p "$HOME" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
pid=""
trap 'if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; fi; rm -rf "$temp"' EXIT

launch() {
  "$exe" "$@" >>"$captures/runtime.log" 2>&1 &
  pid=$!
  window="$(timeout 35s xdotool search --sync --onlyvisible --pid "$pid" --name 'AetherFlow Desktop' | head -1)"
  xdotool windowmove "$window" 24 24 windowsize "$window" 1180 760
  # X11 visibility can precede the first actual GPUI frame on a loaded
  # runner. An empty mapped window isn't evidence of a rendered page.
  local attempt colors
  for attempt in $(seq 1 18); do
    if import -window "$window" "$temp/first-frame.png" 2>/dev/null; then
      colors="$(identify -format %k "$temp/first-frame.png")"
      if (( colors > 24 )); then return; fi
    fi
    sleep .6
  done
  echo "Native window did not paint a frame"; return 1
}

snap() {
  import -window "$window" "$captures/$1.png"
  identify "$captures/$1.png"
  convert "$captures/$1.png" -crop 1180x650+0+0 -resize 180% "$temp/ocr.png"
  tesseract "$temp/ocr.png" stdout -l eng+rus --psm 11 2>/dev/null >"$captures/$1.txt"
  convert "$captures/$1.png" -crop 1180x44+0+0 +repage -resize 180% "$temp/top.png"
  tesseract "$temp/top.png" stdout -l eng --psm 7 tsv 2>/dev/null >"$temp/top.tsv"
  awk -F '\t' '$1==5 {printf "%s ",$12} END {print ""}' "$temp/top.tsv"
}

tap() { xdotool mousemove --window "$window" "$1" "$2" click 1; sleep 1; }

# Sparse full-window OCR drops the selected light tab against the dark
# panel. Isolate its actual painted light rectangle before OCR.
selected_inspector_tab() {
  local shot="$1" langs="$2" width box
  width="$(identify -format '%w' "$shot")"
  convert "$shot" -crop "280x220+$((width - 292))+190" +repage "$temp/inspector.png"
  box="$(convert "$temp/inspector.png" -colorspace Gray -threshold 80% \
    -define connected-components:verbose=true -connected-components 4 null: 2>&1 |
    awk '$5=="gray(255)" && $4>=1000 && !found++ {print $2}')"
  test -n "$box"
  convert "$temp/inspector.png" -crop "$box" +repage -resize 330% "$temp/selected-tab.png"
  tesseract "$temp/selected-tab.png" stdout -l "$langs" --psm 7 2>/dev/null
}


launch --reduce-motion
snap projects-en
grep -i 'Projects' "$captures/projects-en.txt"
tap 42 24
snap home-en
grep -i 'Workbench' "$captures/home-en.txt"

# The native click and drag must change the painted top strip. Inspect the
# real text coordinates in the screenshot, not the vector-order test.
label_position() {
  if [[ "$2" == 0 ]]; then cat "$temp/top.tsv"; else
    tesseract "$temp/ocr.png" stdout -l eng --psm 11 tsv 2>/dev/null
  fi | awk -F '\t' -v word="$1" -v low="$2" -v high="$3" '
      tolower($12)==tolower(word) && $8/1.8>=low && $8/1.8<high && !found++ {
        print int(($7+$9/2)/1.8),int(($8+$10/2)/1.8)
      }'
}
read -r x y < <(label_position Workbench 100 450)
tap "$x" "$y"
snap workbench-en

# Open actual geometry through the native Workbench path control. A static OBJ
# fixture proves model/camera retention, not an editable packed texture map.
cat >"$temp/retention-witness.obj" <<'OBJ'
v -1 -1 0
v 2 -1 0
v 0 2 0
v 0 -0.3 1.5
f 1 2 3
f 1 4 2
f 1 3 4
f 2 4 3
OBJ
read -r x y < <(label_position path 48 145)
tap "$x" "$y"
xdotool type --clearmodifiers -- "$temp/retention-witness.obj"
xdotool key Return
sleep 2
snap workbench-model
grep -i 'retention-witness' "$captures/workbench-model.txt"
selected_inspector_tab "$captures/workbench-model.png" eng | grep -i 'Objects'
grep -i 'Materials' "$captures/workbench-model.txt"
read -r x y < <(label_position Oblique 80 380)
tap "$x" "$y"
snap workbench-turned
read -r work_x work_y < <(label_position Workbench 0 47)
tap 42 24
snap workbench-away
tap "$work_x" "$work_y"
snap workbench-returned
grep -i 'retention-witness' "$captures/workbench-returned.txt"
for state in model turned returned; do
  convert "$captures/workbench-$state.png" -crop 520x320+80+275 +repage "rgb:$temp/$state.rgb"
done
if cmp -s "$temp/model.rgb" "$temp/turned.rgb"; then
  echo "Oblique must change rendered model pixels"; exit 1
fi
cmp "$temp/turned.rgb" "$temp/returned.rgb"
echo "Real Workbench geometry and oblique camera survived a native tab switch"

tap 42 24
snap home-second
read -r x y < <(label_position Notebook 100 450)
tap "$x" "$y"
snap tabs-before
read -r note_x note_y < <(label_position Notebook 0 47)
test "$note_x" -gt "$work_x"
xdotool mousemove --window "$window" "$note_x" "$note_y" mousedown 1 \
    sleep 0.12 mousemove --window "$window" "$((note_x - 18))" "$note_y" \
    sleep 0.18 mousemove --window "$window" "$work_x" "$work_y" \
    sleep 0.18 mouseup 1
sleep 1
snap tabs-after
read -r new_note_x y < <(label_position Notebook 0 47)
read -r new_work_x y < <(label_position Workbench 0 47)
test "$new_note_x" -lt "$new_work_x"
echo "Inspected real GPUI tabs before and after native pointer drag"

read -r close_x close_y < <(awk -F '\t' 'tolower($12)=="notebook" && $8/1.8<47 && !found++ {print int(($7+$9)/1.8)+26,int(($8+$10/2)/1.8)}' "$temp/top.tsv")
tap "$close_x" "$close_y"
snap tabs-after-close
test -z "$(label_position Notebook 0 47)"
read -r still_open_x y < <(label_position Workbench 0 47)
test "$still_open_x" -gt 70
echo "Closing one native tab kept the other tab open"

# Create two real native projects and reopen the non-active one from Home
# after restarting. The saved active path and visible destination must agree.
active_project() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["active"])' \
    "$XDG_DATA_HOME/aetherflow-native/project-library.json"
}
crop_label() {
  convert "$captures/$1.png" -crop "$2" +repage -resize 300% "$temp/label.png"
  tesseract "$temp/label.png" stdout -l eng --psm 7 2>/dev/null
}
wait_for_cropped_label() {
  local capture="$1" crop="$2" expected="$3" attempt
  for attempt in $(seq 1 8); do
    import -window "$window" "$captures/$capture.png"
    if crop_label "$capture" "$crop" | grep -Fi "$expected"; then return; fi
    sleep .6
  done
  snap "$capture-failed"
  echo "Expected a painted label: $expected"; return 1
}
new_project() {
  wait_for_cropped_label "projects-before-$1" 126x30+29+138 'New project'
  tap 91 153
  snap "project-entry-$1"
  read -r x y < <(tesseract "$temp/ocr.png" stdout -l eng --psm 11 tsv 2>/dev/null |
    awk -F '\t' '$1==5 && $12 ~ /^Name[.…]+$/ && !found++ {print int(($7+$9/2)/1.8),int(($8+$10/2)/1.8)}')
  tap "$x" "$y"
  xdotool type --clearmodifiers --delay 60 -- "$1"
  xdotool key Return
  for i in $(seq 1 14); do
    local active name
    active="$(active_project 2>/dev/null || true)"
    name="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["name"])' \
        "$active/aetherflow-project.json" 2>/dev/null || true)"
    if [[ "$name" == "$1" ]]; then
      xdotool mousemove --window "$window" 1050 100
      return
    fi
    sleep .5
  done
  echo "Project creation did not select $1"; exit 1
}
tap 42 24
snap home-before-projects
crop_label home-before-projects 193x30+24+145 | grep -Fi 'Open or create a project'
tap 119 159
new_project Harborproof
first="$(active_project)"
new_project Towerproof
second="$(active_project)"
test "$second" != "$first"
old="$pid"
kill "$old"
wait "$old" || true
pid=""
launch --reduce-motion
test "$(active_project)" = "$second"
tap 42 24
snap home-recent-two
read -r x y < <(label_position Harborproof 220 490)
tap "$x" "$y"
test "$(active_project)" = "$first"
snap home-recent-characters
crop_label home-recent-characters 104x29+81+8 | grep -Fi 'Characters'
grep -i 'CHARACTER WORKSPACE' "$captures/home-recent-characters.txt"
echo "Native Home reopened the correct non-active project after restart"

tap 1122 24
snap settings-en
grep -i 'Language' "$captures/settings-en.txt"

# Locate the real text hit target in the captured Settings, not a fixed button position.
read -r x y < <(tesseract "$temp/ocr.png" stdout -l eng+rus --psm 11 tsv 2>/dev/null |
  awk -F '\t' '$12 ~ /Русский/ && !found++ {print int(($7+$9/2)/1.8),int(($8+$10/2)/1.8)}')
tap "$x" "$y"
test "$(cat "$XDG_DATA_HOME/aetherflow-native/interface-language.json")" = '"ru"'
snap settings-ru
grep -i 'Настройки' "$captures/settings-ru.txt"

# Test actual translated inspector tabs, not only the Workbench page title.
russian_position() {
  tesseract "$temp/ocr.png" stdout -l rus+eng --psm 11 tsv 2>/dev/null |
    awk -F '\t' -v needle="$1" -v low="$2" -v high="$3" '
      tolower($12) ~ needle && $8/1.8>=low && $8/1.8<high && !found++ {
        print int(($7+$9/2)/1.8),int(($8+$10/2)/1.8)
      }'
}
tap 42 24
snap home-workbench-ru
read -r x y < <(russian_position '[Мм]астерск' 94 500)
tap "$x" "$y"
snap workbench-empty-ru
read -r x y < <(russian_position 'пути' 48 150)
tap "$x" "$y"
xdotool type --clearmodifiers -- "$temp/retention-witness.obj"
xdotool key Return
sleep 2
xdotool windowsize "$window" 1040 650
sleep 1
snap workbench-model-ru
test "$(identify -format '%wx%h' "$captures/workbench-model-ru.png")" = 1040x650
selected_inspector_tab "$captures/workbench-model-ru.png" rus | grep -Ei 'Об[ъь]екты'
# Scope the language checks to the inspector so the OBJ warning cannot
# satisfy the Materials assertion.
convert "$captures/workbench-model-ru.png" -crop 226x29+745+152 +repage -resize 300% "$temp/ru-inspector-title.png"
tesseract "$temp/ru-inspector-title.png" stdout -l rus --psm 7 2>/dev/null | grep -i 'Инспектор модели'
convert "$captures/workbench-model-ru.png" -crop 160x38+835+258 +repage -resize 330% "$temp/ru-material-tab.png"
tesseract "$temp/ru-material-tab.png" stdout -l rus --psm 7 2>/dev/null | grep -i 'Материалы'
grep -i 'retention-witness' "$captures/workbench-model-ru.txt"
echo "Real Workbench showed translated inspector controls with geometry at 1040x650"


old="$pid"
kill "$old"
wait "$old" || true
pid=""
launch --reduce-motion
snap projects-ru-reopened
grep -i 'Проекты' "$captures/projects-ru-reopened.txt"

# At the minimum test size the narrow native page still exposes its recent
# projects section and lets the user scroll to the last row of Home cards.
xdotool windowsize "$window" 1040 650
sleep 1
tap 42 24
snap home-ru-narrow
test "$(identify -format '%wx%h' "$captures/home-ru-narrow.png")" = 1040x650
grep -i 'Недавние' "$captures/home-ru-narrow.txt"
xdotool mousemove --window "$window" 815 530 click --repeat 12 --delay 50 5
sleep 1
snap home-ru-narrow-scrolled
grep -i 'отч' "$captures/home-ru-narrow-scrolled.txt"
before="$captures/home-ru-narrow.png"
after="$captures/home-ru-narrow-scrolled.png"
for state in before after; do
  convert "${!state}" -crop 750x450+80+95 +repage "rgb:$temp/narrow-$state.rgb"
done
if cmp -s "$temp/narrow-before.rgb" "$temp/narrow-after.rgb"; then
  echo "The narrow Home viewport did not scroll"; exit 1
fi
echo "Real 1040x650 Home showed recents and scrolled to the bottom cards"

# Validate the native Asset Studio entry, empty state and unsaved form at
# the same narrow size. No file picker, provider, or live account is used.
tap 42 24
xdotool mousemove --window "$window" 815 530 click --repeat 18 --delay 40 4
sleep .5
snap asset-home-ru
read -r x y < <(russian_position '^[Аа]ссеты$' 48 630)
tap "$x" "$y"
snap assets-ru
read -r x y < <(russian_position '[Сс]тудия' 48 310)
tap "$x" "$y"
snap asset-studio-ru
grep -Eiq 'сохран[её]нных.*черновик' "$captures/asset-studio-ru.txt"
read -r x y < <(russian_position '[Нн]овая' 48 310)
tap "$x" "$y"
snap asset-studio-new-ru
test "$(identify -format '%wx%h' "$captures/asset-studio-new-ru.png")" = 1040x650
grep -Ei 'Названи[ея].*обязательно' "$captures/asset-studio-new-ru.txt"
grep -Ei 'Референс.*обязательно' "$captures/asset-studio-new-ru.txt"
grep -Ei 'Набор.*объект' "$captures/asset-studio-new-ru.txt"
echo "Native Asset Studio opened its Russian draft form at 1040x650"

# Paste actual UTF-8 through X11, rather than relying on keyboard-layout
# transliteration. Verify the form cannot write anything without a source.
studio_root="$(active_project)"
studio_name='Фонарь'
studio_target='Северный фонарь'
studio_paste() {
  printf '%s' "$1" | xclip -selection clipboard -i -t UTF8_STRING >/dev/null
  xdotool key --clearmodifiers ctrl+v
  sleep .4
  xdotool key Return
  sleep .5
}
# These controls were observed in the preceding 1040x650 frame.
tap 362 222
snap studio-name-dialog-ru
grep -Ei 'Новая задача.*Названи' "$captures/studio-name-dialog-ru.txt"
studio_paste "$studio_name"
tap 368 318
snap studio-target-dialog-ru
grep -Ei 'Новая задача.*Цель' "$captures/studio-target-dialog-ru.txt"
grep -Ei 'Опиши цель' "$captures/studio-target-dialog-ru.txt"
studio_paste "$studio_target"
tap 506 384
tap 406 448
tap 370 575
snap studio-missing-reference-ru
grep -Ei 'Заполни название и цель и выбери референс' "$captures/studio-missing-reference-ru.txt"
test ! -e "$studio_root/asset-studio-jobs.json"
test ! -e "$studio_root/asset-studio-sources"
convert -size 16x16 xc:'#a7c6dc' "$temp/asset-validation-reference.png"
tap 511 537
snap studio-reference-dialog-ru
grep -Ei 'Выбрать референс.*Студии ассетов' "$captures/studio-reference-dialog-ru.txt"
studio_paste "$temp/asset-validation-reference.png"
tap 370 575
for attempt in $(seq 1 14); do
  if [[ -f "$studio_root/asset-studio-jobs.json" ]]; then break; fi
  sleep .5
done
studio_witness() {
  python3 - "$studio_root" "$studio_name" "$studio_target" "$temp/asset-validation-reference.png" "${1:-source}" <<'PY'
import hashlib, json, pathlib, sys
root, name, target, incoming, expected_stage = sys.argv[1:]
root = pathlib.Path(root)
jobs = json.loads((root / 'asset-studio-jobs.json').read_bytes())['drafts']
assert len(jobs) == 1, jobs
draft = jobs[0]
assert (draft['name'], draft['target']) == (name, target), draft
assert (draft['mode'], draft['imageGenerationMode']) == ('prop-set', 'manual'), draft
assert draft.get('stage', 'source') == expected_stage, draft
source = pathlib.Path(incoming)
digest = hashlib.sha256(source.read_bytes()).hexdigest()
assert draft['source']['image']['name'] == source.name, draft
assert draft['source']['image']['sha256'] == digest, draft
home = root / 'asset-studio-sources' / draft['id'] / digest
assert (home / ('original.' + draft['source']['image']['extension'])).read_bytes() == source.read_bytes()
assert hashlib.sha256((home / 'preview.png').read_bytes()).hexdigest() == draft['source']['previewSha256']
print(draft['id'], draft['workflowId'], digest)
PY
}
studio_before="$(studio_witness)"
cp "$studio_root/asset-studio-jobs.json" "$temp/saved-studio-index.json"
snap studio-created-ru
grep -Ei 'ИСХОДНИК' "$captures/studio-created-ru.txt"
old="$pid"
kill "$old"
wait "$old" || true
pid=""
launch --reduce-motion
test "$(active_project)" = "$studio_root"
xdotool windowsize "$window" 1040 650
sleep .8
tap 42 24
snap studio-reopen-home-ru
read -r x y < <(russian_position '^[Аа]ссеты$' 48 630)
tap "$x" "$y"
snap studio-reopen-assets-ru
read -r x y < <(russian_position '[Сс]тудия' 48 310)
tap "$x" "$y"
snap studio-reopen-list-ru
read -r x y < <(russian_position '[Фф]онарь' 90 300)
tap "$x" "$y"
snap studio-reopened-source-ru
grep -Ei 'ИСХОДНИК' "$captures/studio-reopened-source-ru.txt"
grep -Ei 'Северный фонарь' "$captures/studio-reopened-source-ru.txt"
grep -Ei 'Изображения.*вручную' "$captures/studio-reopened-source-ru.txt"
test "$(studio_witness)" = "$studio_before"
cmp "$temp/saved-studio-index.json" "$studio_root/asset-studio-jobs.json"
echo "Native Russian Asset Studio rejected a missing source, then saved and reopened the same manual draft and PNG"

# Follow the real Source -> Composition route, including the no-catalog
# guard, and ensure the generated text preview never changes saved state.
tap 584 129
snap studio-composition-ru
# These two painted labels each occupy a single line. Full-window sparse
# OCR dropped the first letter of the heading and split the guard by word.
studio_ru_line() {
  local screenshot="$1" geometry="$2"
  convert "$captures/$screenshot.png" -crop "$geometry" +repage -resize 300% "$temp/studio-label.png"
  tesseract "$temp/studio-label.png" stdout -l rus --psm 7 2>/dev/null
}
studio_ru_line studio-composition-ru 160x23+305+147 | grep -Ei 'ОМПОНОВКА'
studio_ru_line studio-composition-ru 415x25+305+332 | grep -Ei 'Прими каталог перед переходом к изображениям'
cp "$studio_root/asset-studio-jobs.json" "$temp/studio-composition-before-preview.json"
python3 - "$temp/studio-composition-before-preview.json" <<'PY'
import json, sys
entry, = json.load(open(sys.argv[1]))['drafts']
assert entry['stage'] == 'composition'
PY
# Crop to the content panel, then click the sole wide light action.
convert "$captures/studio-composition-ru.png" -crop 680x230+320+175 +repage \
  -colorspace Gray -threshold 80% -define connected-components:verbose=true \
  -connected-components 4 null: >"$temp/studio-composition-components" 2>&1
box="$(awk '$5=="gray(255)" && $4>=1800 && !found++ {print $2}' "$temp/studio-composition-components")"
[[ "$box" =~ ^([0-9]+)x([0-9]+)\+([0-9]+)\+([0-9]+)$ ]]
tap "$((320 + BASH_REMATCH[3] + BASH_REMATCH[1]/2))" "$((175 + BASH_REMATCH[4] + BASH_REMATCH[2]/2))"
snap studio-composition-preview-ru
grep -Ei 'локальный предпросмотр' "$captures/studio-composition-preview-ru.txt"
cmp "$temp/studio-composition-before-preview.json" "$studio_root/asset-studio-jobs.json"
read -r x y < <(russian_position 'компоновке' 90 200)
tap "$x" "$y"
snap studio-composition-after-preview-ru
studio_ru_line studio-composition-after-preview-ru 160x23+305+147 | grep -Ei 'ОМПОНОВКА'
read -r x y < <(russian_position 'исходнику' 160 500)
tap "$x" "$y"
snap studio-back-to-source-ru
grep -Ei 'ИСХОДНИК' "$captures/studio-back-to-source-ru.txt"
test "$(studio_witness)" = "$studio_before"
cmp "$temp/saved-studio-index.json" "$studio_root/asset-studio-jobs.json"
echo "Native Russian Source and Composition navigation, catalog guard and local preview verified"

# Run the real reference-plan controls in the same disposable Russian project.
# The action finder is limited to the main panel, so navigation or a draft title
# cannot be mistaken for a button. Repaint/read after each click.
studio_plan_click() {
  local name="$1" needle="$2" x y
  snap "$name"
  read -r x y < <(tesseract "$temp/ocr.png" stdout -l rus+eng --psm 11 tsv 2>/dev/null |
    awk -F '\t' -v needle="$needle" '
      $1==5 && $7/1.8>310 && $8/1.8>110 && tolower($12) ~ needle && !found++ {
        print int(($7+$9/2)/1.8),int(($8+$10/2)/1.8)
      }')
  tap "$x" "$y"
}
studio_plan_click studio-plan-off-ru '^включить$'
snap studio-plan-on-ru
# The light primary CTA is painted at x515..734, y237..266 at 1040x650.
studio_ru_line studio-plan-on-ru 230x30+510+237 | grep -Ei 'одготовить.*для плана'
tap 618 252
test -d "$studio_root/asset-studio-reference-inputs"
cp "$studio_root/asset-studio-jobs.json" "$temp/studio-plan-prepared.json"
snap studio-plan-ready-ru
# The same visible primary action becomes Copy after preparation.
studio_ru_line studio-plan-ready-ru 215x30+513+237 | grep -Ei 'копировать.*анализ'
tap 565 252
snap studio-plan-copied-ru
grep -Ei 'скопирован|отправлено' "$captures/studio-plan-copied-ru.txt"
cmp "$temp/studio-plan-prepared.json" "$studio_root/asset-studio-jobs.json"
# Copy and error banners shift the action row down. The import label is
# legible in the full snapshot; locate it again in the current window.
studio_plan_click studio-plan-before-missing-ru '^импортировать$'
snap studio-plan-missing-ru
grep -Ei 'не удалось прочитать|папке подготовленных' "$captures/studio-plan-missing-ru.txt"
cmp "$temp/studio-plan-prepared.json" "$studio_root/asset-studio-jobs.json"
test ! -e "$studio_root/asset-studio-reference-plans"
python3 - "$studio_root" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
draft, = json.loads((root / 'asset-studio-jobs.json').read_text())['drafts']
inputs, = (root / 'asset-studio-reference-inputs' / draft['id']).iterdir()
assert inputs.is_dir() and (inputs / 'request.md').is_file()
sections = [
    "User goals", "Visible evidence", "Assumptions for hidden parts",
    "Modular parts and placements", "Proportions and materials",
    "Storey count, attic, dormers and gables", "Complete hidden exterior",
    "Reuse under current policy", "Props", "Validation landmarks",
]
text = "# Asset reference plan\n\n" + "".join(
    f"## {name}\n" + (
        "- Допущение: скрытый скат симметричен видимому; подтвердить по виду сзади."
        if name == "Assumptions for hidden parts"
        else "Уточнить пропорции по подтверждённому исходнику, не угадывая детали."
    ) + "\n\n"
    for name in sections
)
with (inputs / "plan.md").open("x", encoding="utf-8") as file:
    file.write(text)
PY
studio_plan_click studio-plan-before-import-ru '^импортировать$'
python3 - "$studio_root" <<'PY'
import hashlib, json, sys
from pathlib import Path
root = Path(sys.argv[1])
draft, = json.loads((root / 'asset-studio-jobs.json').read_text())['drafts']
assert draft.get('stage', 'source') == 'source'
plan, = draft['referencePlan']['versions']
digest = plan['digest']
relative = Path(draft['id']) / plan['lineage']
saved = (root / 'asset-studio-reference-plans' / relative / f'{digest}.md').read_bytes()
assert saved == (root / 'asset-studio-reference-inputs' / relative / 'plan.md').read_bytes()
assert hashlib.sha256(saved).hexdigest() == digest
PY
cp "$studio_root/asset-studio-jobs.json" "$temp/studio-plan-accepted.json"
# The Source page also has general open actions; start at the actual word
# "принятый" in the translated reference-plan preview button.
studio_plan_click studio-plan-accepted-ru '^приняты[йи]$'
snap studio-plan-preview-ru
grep -Ei 'текущий исходник|принятая версия' "$captures/studio-plan-preview-ru.txt"
cmp "$temp/studio-plan-accepted.json" "$studio_root/asset-studio-jobs.json"
studio_plan_click studio-plan-preview-before-close-ru '^исходнику$'
snap studio-plan-source-again-ru
grep -Ei 'ИСХОДНИК' "$captures/studio-plan-source-again-ru.txt"
cmp "$temp/studio-plan-accepted.json" "$studio_root/asset-studio-jobs.json"
test "$(studio_witness)" = "$studio_before"
tap 584 129
snap studio-plan-continued-ru
python3 - "$studio_root" <<'PY'
import json, sys
from pathlib import Path
draft, = json.loads((Path(sys.argv[1]) / 'asset-studio-jobs.json').read_text())['drafts']
assert draft['stage'] == 'composition'
assert len(draft['referencePlan']['versions']) == 1
PY
echo "Native Russian Reference Plan prepared, refused missing return, imported exact bytes, previewed, and advanced only on Continue"

# Open and cancel the confirmed native archive review. The Source flow above
# left a real Composition draft with a verified Reference Plan and image.
cp "$studio_root/asset-studio-jobs.json" "$temp/studio-before-archive.json"
# The preview action is in the first header row, immediately after the title.
studio_ru_line studio-plan-continued-ru 112x30+272+73 | grep -Ei 'архив'
tap 321 87
snap studio-archive-confirmation-ru
grep -Ei 'перенести задачу в архив|файлы задачи|подтверди архивацию' "$captures/studio-archive-confirmation-ru.txt"
cmp "$temp/studio-before-archive.json" "$studio_root/asset-studio-jobs.json"
# The sparse OCR misses the short dark Cancel button. Read its own
# painted rectangle and click inside it, away from the adjacent Archive.
studio_ru_line studio-archive-confirmation-ru 62x29+313+288 | grep -Ei 'Отмена'
tap 342 302
snap studio-archive-cancelled-ru
studio_ru_line studio-archive-cancelled-ru 160x23+305+147 | grep -Ei 'ОМПОНОВКА'
cmp "$temp/studio-before-archive.json" "$studio_root/asset-studio-jobs.json"
test "$(studio_witness composition)" = "$studio_before"
echo "Native Russian archive review opened and cancelled without changing the saved draft"

# Exercise the real metadata mutations only on this disposable project.
# Selecting the archived row is separate from restoring it.
tap 321 87
snap studio-archive-reconfirmed-ru
studio_ru_line studio-archive-reconfirmed-ru 105x29+383+288 | grep -Ei 'Архивировать'
tap 432 302
snap studio-archived-list-ru
grep -Ei 'Архив задач|в архиве' "$captures/studio-archived-list-ru.txt"
python3 - "$temp/studio-before-archive.json" "$studio_root/asset-studio-jobs.json" <<'PY'
import json, pathlib, sys
before, after = [json.loads(pathlib.Path(f).read_bytes()) for f in sys.argv[1:]]
assert after.get('drafts', []) == [], after
assert len(after['archivedDrafts']) == 1, after
record = after['archivedDrafts'][0]
assert record['archivedAtUnixMs'] > 0, record
draft = dict(record['draft'])
assert draft.pop('lifecycleGeneration') == 1
assert draft == before['drafts'][0], (draft, before)
PY
# Read the visible archived row by its Cyrillic title and stage. Sparse OCR
# splits the technical ID differently across font hinting and runner builds.
studio_ru_line studio-archived-list-ru 160x29+313+239 | grep -Ei 'Фонарь.*Компоновка'
tap 383 253
snap studio-archive-selected-ru
# The light primary button is omitted by sparse window OCR. Assert its
# own painted label before hitting the exact selected-row control.
studio_ru_line studio-archive-selected-ru 160x29+313+345 | grep -Ei 'Восстановить задачу'
tap 395 359
for attempt in $(seq 1 12); do
  if grep -Eq '"lifecycleGeneration"[[:space:]]*:[[:space:]]*2' "$studio_root/asset-studio-jobs.json"; then break; fi
  sleep .3
done
snap studio-archive-restored-ru
studio_ru_line studio-archive-restored-ru 700x22+310+110 | grep -Ei 'восстановлена'
python3 - "$temp/studio-before-archive.json" "$studio_root/asset-studio-jobs.json" <<'PY'
import json, pathlib, sys
before, after = [json.loads(pathlib.Path(f).read_bytes()) for f in sys.argv[1:]]
assert after.get('archivedDrafts', []) == [], after
assert len(after['drafts']) == 1, after
actual = dict(after['drafts'][0])
assert actual.pop('lifecycleGeneration') == 2, actual
assert actual == before['drafts'][0], (actual, before)
PY
test "$(studio_witness composition)" = "$studio_before"
echo "Native Russian archive and restore preserved the exact draft, workflow, plan binding, original PNG and preview"

# Verify the preference through native Settings without --reduce-motion.
# First explicitly turn motion off; then restart and read both the stored
# Boolean and the visible button. The earlier visual tests used the switch
# solely to keep their screenshot comparisons deterministic.
old="$pid"
kill "$old"
wait "$old" || true
pid=""
rm "$XDG_DATA_HOME/aetherflow-native/interface-language.json"
launch
tap 1122 24
snap motion-settings-en
read -r x y < <(label_position on 75 380)
tap "$x" "$y"
test "$(cat "$XDG_DATA_HOME/aetherflow-native/interface-motion.json")" = false
old="$pid"
kill "$old"
wait "$old" || true
pid=""
launch
tap 1122 24
snap motion-off-reopened
# Full-window OCR can split the two words or drop punctuation. Use the
# button hit position the real Settings screen reported before the click.
motion_crop="150x34+12+$((y - 17))"
crop_label motion-off-reopened "$motion_crop" | grep -Eiq 'Motion[^[:alpha:]]+off'
echo "Native Settings saved motion off and restored it after restart"
