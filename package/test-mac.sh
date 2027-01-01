#!/bin/bash
# Tries the finished Mac app: opens it, downloads a small model, chats, and quits. For a test Mac, not your own:
# it uses a data folder of its own but closes every running MyAI.
set -uo pipefail
cd "$(dirname "$0")/.."
out=target/mac/test; rm -rf "$out"; mkdir -p "$out"
site=http://127.0.0.1:8640
bad=0
check() { if [ "$2" = yes ]; then echo "ok    $1"; else echo "WRONG $1"; bad=1; fi; }
has() { grep -q "$1" <<< "$2" && echo yes || echo no; }
ask() { curl -s -m 30 -H "Origin: $site" "$@"; }

# Install from the disk image, as a person would.
hdiutil attach -quiet -nobrowse -mountpoint "$out/image" dist/MyAI-Mac.dmg
cp -R "$out/image/MyAI.app" "$out/MyAI.app"
hdiutil detach -quiet "$out/image"
open -n --env MYAI_HOME="$PWD/$out/data" "$out/MyAI.app"
for _ in $(seq 60); do [ -n "$(ask $site/api/state)" ] && break; sleep 1; done
check "the app starts and answers" "$(has loaded "$(ask $site/api/state)")"
ask $site/api/models > "$out/models.json"
python3 - "$out/models.json" <<'P'
import json, sys
d = json.load(open(sys.argv[1]))
print("computer:", json.dumps(d.get("profile", d.get("computer", "")))[:600])
print("models that run:", len(d["models"]))
P
sleep 4
screencapture -x "$out/start.png" && echo "picture of the start taken"
osascript -e 'tell application "System Events" to get name of every menu bar item of menu bar 1 of process "MyAI"' 2>&1 | head -1

# A small model of about 400 MB: the first call says what is missing, the second agrees to it.
model='"id":"'${MODEL:-Qwen/Qwen3-0.6B-GGUF}'","quant":"'${QUANT:-Q8_0}'"'
first=$(ask -d "{$model}" $site/api/start); echo "first: ${first:0:400}"
need=$(python3 -c 'import json,sys; d=json.loads(sys.argv[1]); print((d.get("ask") or d).get("need", 0))' "$first")
ask -d "{$model,\"agreed\":$need}" $site/api/start | head -c 300; echo
for _ in $(seq 200); do s=$(ask $site/api/state); [ "$(has '"job":null' "$s")" = yes ] && break; sleep 2; done
echo "state: ${s:0:700}"
check "a model is loaded" "$(has '"running":{' "$s")"
answer=$(ask -m 120 -d '{"messages":[{"role":"user","content":"Say hello in five words."}]}' $site/api/chat); echo "answer: ${answer:0:300} ..."
check "the model answers" "$(has '"content":"' "$answer")"
screencapture -x "$out/chat.png"

# Quitting closes the engine, and so does a crash.
osascript -e 'tell application "MyAI" to quit'; sleep 6
check "quitting closes the app" "$(pgrep -x MyAI > /dev/null && echo no || echo yes)"
check "quitting closes the engine" "$(pgrep -x llama-server > /dev/null && echo no || echo yes)"
open -n --env MYAI_HOME="$PWD/$out/data" "$out/MyAI.app"; sleep 10
ask -d "{$model}" $site/api/start > /dev/null
for _ in $(seq 60); do pgrep -x llama-server > /dev/null && break; sleep 1; done
check "the model starts again without a download" "$(pgrep -x llama-server > /dev/null && echo yes || echo no)"
pkill -9 -x MyAI; sleep 6
check "a crash closes the engine" "$(pgrep -x llama-server > /dev/null && echo no || echo yes)"
tail -40 "$out"/data/*.log > "$out/log.txt" 2>/dev/null
exit $bad
