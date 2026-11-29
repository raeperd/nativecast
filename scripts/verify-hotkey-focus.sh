#!/bin/zsh
# Manual check for what the control commands in app/tests/e2e.rs skip: the
# global shortcut, real keys and IME typing, and the front app staying in front.
# Needs an unlocked screen and scripts/test-e2e.sh to have built the app.
# --post sends the shortcut through System Events instead of asking you to
# press it; the terminal then needs the Accessibility permission.
set -u
cd "$(dirname "$0")/.."
work=$(mktemp -d)
mkdir "$work/extensions"
cat > "$work/extensions/echo.lua" <<'LUA'
return { search = function(q) return { { title = "echo " .. q, copy = q } } end }
LUA
mkfifo "$work/control"
NATIVECAST_CONTROL=1 NATIVECAST_EXTENSIONS_DIR=$work/extensions \
  app/target/debug/nativecast < "$work/control" > "$work/state" 2>/dev/null &
app=$!
exec 3> "$work/control"
trap 'kill $app; rm -rf "$work"' EXIT

state() { : > "$work/state"; echo snapshot >&3; sleep 0.2; cat "$work/state"; }
front() { lsappinfo info -only name "$(lsappinfo front)" | sed 's/.*="//; s/"$//'; }
check() { # label, pattern in the state JSON
  for _ in {1..150}; do state | grep -q -- "$2" && { echo "PASS  $1"; return; }; sleep 0.2; done
  echo "FAIL  $1: $(state)"
}

check "extensions loaded" '"status":"Ready"'
before=$(front)
echo "Front app: $before"
if [[ ${1:-} == --post ]]; then
  osascript -e 'tell application "System Events" to key code 49 using {control down, option down}'
else
  echo "Press Control+Option+Space now."
fi
check "shortcut shows the window with key focus" '"visible":true,"active":true'
[[ $(front) == "$before" ]] && echo "PASS  $before stays the front app" || echo "FAIL  front app is $(front)"
echo "Type 안녕 with the Korean input source."
check "IME typing reaches the search" '"title":"echo 안녕"'
echo "Press Esc."
check "Esc hides the window" '"visible":false'
[[ $(front) == "$before" ]] && echo "PASS  keyboard is back in $before" || echo "FAIL  front app is $(front)"
