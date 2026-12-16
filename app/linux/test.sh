#!/bin/bash
# Tries Swooplet on a real (invisible) desktop: reads an editor, types, presses, scrolls, opens apps, and uses the popup.
# Run: dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" app/linux/test.sh OUT
set -u
out=$1; mkdir -p "$out"; cd "$(dirname "$0")/.."
try=target/release/examples/try; bad=0
ok() { if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1"; bad=$((bad + 1)); fi; }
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
ok "reads the app's name" 'grep -q "^app Mousepad" "$out/editor.txt"'
ok "reads the menus" 'grep -q "menu File > New" "$out/editor.txt"'
ok "reads the text field" 'grep -qE "[0-9]{3} field .*line 1" "$out/editor.txt"'
shot 1-editor
$try key ctrl+Home 2>/dev/null; $try key ctrl+home; $try type "Héllo Wörld, مرحبا 1+1=2 €5 ~tilde~"; $try key enter; $try key ctrl+s; sleep 1
head -1 "$file"
ok "types every letter" '[ "$(head -1 "$file")" = "Héllo Wörld, مرحبا 1+1=2 €5 ~tilde~" ]'
$try scroll bottom; sleep 1; shot 2-bottom; $try scroll top; $try scroll down; sleep 1; shot 3-scrolled
$try click "Edit > Select All"; $try key delete; $try key ctrl+s; sleep 1
ok "uses the menu" '[ "$(wc -c < "$file")" -le 1 ]'
$try window left; sleep 1; shot 4-left
ok "moves the window" '[ "$(xdotool getactivewindow getwindowgeometry --shell | sed -n s/WIDTH=//p)" -le 660 ]'
$try window full; sleep 1; shot 5-full
$try open "Calculator"; sleep 5; $try list 2>&1 | tee "$out/calculator.txt" | head -50; shot 6-calculator
ok "opens a program" 'grep -qi "^app Calculator" "$out/calculator.txt"'
for k in 7 8 9; do $try click $k; done; sleep 1; shot 7-pressed; $try where 8
$try mouse 5; sleep 1; shot 8-mouse
if [ -x "${2:-}" ]; then
  "$2" > "$out/app.log" 2>&1 & app=$!; sleep 8
  "$2" >/dev/null 2>&1; sleep 3; shot 9-popup
  xdotool type "open mousepad"; sleep 1; shot 10-typed; xdotool key Return; sleep 2; shot 11-done; sleep 2
  $try list > "$out/after.txt" 2>&1; ok "the popup opens a program" 'grep -q "^app Mousepad" "$out/after.txt"'
  xdotool search --name "Swooplet" getwindowname %@ 2>/dev/null | sort | uniq -c
  "$2" >/dev/null 2>&1; sleep 2; xdotool type "draw a red circle around file"; xdotool key Return; sleep 3; shot 12-circle
  xdotool type "write Hello there on the screen"; xdotool key Return; sleep 2; shot 13-words
  ps -o rss=,comm= -p $app; kill $app; cat "$out/app.log" | head -40
fi
echo "$bad failed"; exit $bad
