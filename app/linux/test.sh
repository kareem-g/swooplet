#!/bin/bash
# Tries Swooplet on a real (invisible) desktop: reads an editor, types, presses, scrolls, opens apps, and uses the popup.
# Run: dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" app/linux/test.sh OUT
set -u
out=$1; mkdir -p "$out"; cd "$(dirname "$0")/.."
try=target/release/examples/try; bad=0
# ok NAME TEST; must NAME TEST: without this one, nobody should get the package
ok() { if eval "$2"; then echo "ok    $1"; echo "- works: $1" >> "$out/report.md"; else echo "FAIL  $1"; echo "- **does not work yet:** $1" >> "$out/report.md"; false; fi; }
must() { ok "$@" || bad=$((bad + 1)); }
shot() { $try shot "$out/$1.jpg" 2>/dev/null; }
export XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=XFCE GTK_THEME=Adwaita NO_AT_BRIDGE=0
xfwm4 --compositor=on >/dev/null 2>&1 &
/usr/libexec/at-spi-bus-launcher --launch-immediately >/dev/null 2>&1 &
sleep 3
xsetroot -solid "#3a6ea5"
file=$(mktemp -d)/list.txt; seq -f "line %g" 1 300 > "$file"
$try list > "$out/empty.txt" 2>&1 # switches accessibility on for programs that start now
mousepad "$file" >/dev/null 2>&1 & sleep 5
$try list 2>&1 | tee "$out/editor.txt" | head -60
must "reads the app's name" 'grep -q "^app Mousepad" "$out/editor.txt"'
ok "reads the menus" 'grep -q "menu File > New" "$out/editor.txt"'
ok "reads the text field" 'grep -qE "[0-9]{3} field .*line 1" "$out/editor.txt"'
shot 1-editor
$try key ctrl+Home 2>/dev/null; $try key ctrl+home; $try type "Héllo Wörld, مرحبا 1+1=2 €5 ~tilde~"; $try key enter; $try key ctrl+s; sleep 1
head -1 "$file"
must "types every letter" '[ "$(head -1 "$file")" = "Héllo Wörld, مرحبا 1+1=2 €5 ~tilde~" ]'
$try scroll bottom; sleep 1; shot 2-bottom; $try scroll top; $try scroll down; sleep 1; shot 3-scrolled
$try click "Edit > Select All"; $try key delete; $try key ctrl+s; sleep 1
ok "uses the menu" '[ "$(wc -c < "$file")" -le 1 ]'
size() { xdotool getactivewindow getwindowname getwindowgeometry 2>&1 | tr -s '\n ' ' '; xprop -id "$(xdotool getactivewindow)" _NET_WM_STATE _NET_FRAME_EXTENTS _NET_WM_PID 2>&1 | tr '\n' ' '; xprop -root _NET_WORKAREA; }
size; $try window left; sleep 1; shot 4-left; size
wide() { w=$(xdotool getactivewindow getwindowgeometry --shell | sed -n s/WIDTH=//p); e=$(xprop -id "$(xdotool getactivewindow)" _GTK_FRAME_EXTENTS | sed -n 's/.*= //p' | tr -d ,); set -- $e 0 0; echo $((w - $1 - $2)); } # without its shadow
ok "moves the window" '[ "$(wide)" -le 660 ]'
$try window full; sleep 1; shot 5-full; size
ok "fills the screen" '[ "$(wide)" -ge 1270 ]'
$try window left; sleep 1
$try open "Calculator"; sleep 5; pkill -f gnome-calculator; sleep 1; gnome-calculator > "$out/calculator.log" 2>&1 & sleep 5; $try list 2>&1 | tee "$out/calculator.txt" | head -50; shot 6-calculator
ok "opens a program" 'grep -qi "^app Calculator" "$out/calculator.txt"'
for k in 7 8 9; do $try click $k; done; sleep 1; shot 7-pressed; must "programs survive being pressed" 'pgrep -fx gnome-calculator'; tail -5 "$out/calculator.log"; $try where 8
$try mouse 5; sleep 1; shot 8-mouse
if which soffice >/dev/null; then
  # a spreadsheet: its name, what is selected, its size and its headings, and going to a cell
  d=$(mktemp -d); printf 'Item,Price,Quantity\nmilk,2,3\nbread,4,1\n' > "$d/Budget.csv"; soffice --headless --convert-to ods --outdir "$d" "$d/Budget.csv" >/dev/null 2>&1
  soffice --norestore --nologo "$d/Budget.ods" >/dev/null 2>&1 & for i in $(seq 40); do sleep 1; xdotool search --onlyvisible --class libreoffice >/dev/null 2>&1 && break; done; sleep 5
  $try list 2>&1 | tee "$out/sheet.txt" | head -70; shot 9-sheet
  ok "understands a spreadsheet" 'grep -q "^sheet Budget | selected A1 | data A1:C3 | A Item, B Price, C Quantity" "$out/sheet.txt"'
  echo "in front: $(xdotool getactivewindow getwindowname), has the keyboard: $(xdotool getwindowfocus getwindowname)"
  $try cell B5; $try type 25; $try key enter; sleep 1; shot 9-cell; xdotool key ctrl+Home Right Down Down Down Down ctrl+c; sleep 1
  ok "writes into the right cell" '[ "$(xclip -o -selection clipboard)" = 25 ]'
  pkill -f soffice; sleep 1
fi
if [ -x "${2:-}" ]; then
  RUST_BACKTRACE=1 "$2" > "$out/app.log" 2>&1 & app=$!; sleep 8
  must "the app starts" 'kill -0 $app && ! grep -q panicked "$out/app.log"'
  "$2" >/dev/null 2>&1; sleep 3; shot 9-popup
  pkill -f gnome-calculator; sleep 1; xdotool type "open calculator"; sleep 1; shot 10-typed; xdotool key Return; sleep 2; shot 11-done; sleep 2
  must "the popup opens a program" '[ -n "$(xdotool search --onlyvisible --class xclock)$(xdotool search --onlyvisible --class gnome-calculator)" ]'
  xdotool search --name "Swooplet" getwindowname %@ 2>/dev/null | sort | uniq -c
  "$2" >/dev/null 2>&1; sleep 2; xdotool type "draw a red circle around file"; xdotool key Return; sleep 3; shot 12-circle
  xdotool type "write Hello there on the screen"; xdotool key Return; sleep 2; shot 13-words
  if [ -d /usr/share/swooplet/models ]; then
    # now with the model, which has to understand a sentence that no fixed rule knows
    $try open "Mousepad"; sleep 2; $try window right; sleep 60; size
    "$2" >/dev/null 2>&1; sleep 2; xdotool type "make the window go to the left side"; shot 14-asked; xdotool key Return
    left() { [ "$(xdotool search --onlyvisible --class mousepad getwindowgeometry --shell %@ 2>/dev/null | sed -n s/^X=//p | sort -n | head -1)" -lt 200 ]; }
    t=$SECONDS; until left 2>/dev/null || [ $((SECONDS - t)) -gt 120 ]; do sleep 1; done; echo "the model took $((SECONDS - t)) s (without a graphics chip)"; shot 15-model
    must "the model understands" left
    ps -eo rss=,comm= | grep -E "swooplet|llama|WebKit"
  fi
  kill $app; sleep 4; must "the model ends with the app" '! pgrep -x llama-server'
  grep -v ALSA "$out/app.log" | head -40
fi
echo "$bad important ones failed"; exit $bad
