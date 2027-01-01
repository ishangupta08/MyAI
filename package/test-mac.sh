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
# The text of a streamed answer.
words() { python3 -c 'import json,sys
d=[json.loads(l[6:]) for l in sys.argv[1].splitlines() if l.startswith("data: {")]
print("".join((c["delta"].get("content") or c["delta"].get("reasoning_content") or "") for x in d for c in x.get("choices", [])).strip())' "$1"; }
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
answer=$(ask -m 120 -d '{"messages":[{"role":"user","content":"Say hello in five words."}]}' $site/api/chat); said=$(words "$answer"); echo "answer: ${said:0:300}"
check "the model answers" "$([ -n "$said" ] && echo yes || echo no)"
ask -d '{"on":false}' $site/api/usage > /dev/null

# Quitting closes the engine, and so does a crash.
osascript -e 'tell application "MyAI" to quit'; sleep 6
check "quitting closes the app" "$(pgrep -x MyAI > /dev/null && echo no || echo yes)"
check "quitting closes the engine" "$(pgrep -x llama-server > /dev/null && echo no || echo yes)"
open -n --env MYAI_HOME="$PWD/$out/data" "$out/MyAI.app"; sleep 10
ask -d "{$model}" $site/api/start > /dev/null
for _ in $(seq 60); do pgrep -x llama-server > /dev/null && break; sleep 1; done
check "the model starts again without a download" "$(pgrep -x llama-server > /dev/null && echo yes || echo no)"
screencapture -x "$out/chat.png"
pkill -9 -x MyAI; sleep 6
check "a crash closes the engine" "$(pgrep -x llama-server > /dev/null && echo no || echo yes)"
# The oldest macOS each engine runs on.
oldest() { otool -l "$1" | awk '/minos/ {print $2; exit}'; }
engine=$(find "$out/data/engine" -name llama-server | head -1)
echo "llama-server needs macOS $(oldest "$engine"), this is $(sw_vers -productVersion)"

# The image engine, at the version MyAI uses.
build=$(sed -n 's/^const PAINTER_BUILD: &str = "\(.*\)";/\1/p' src/run.rs)
curl -sL -H "Authorization: Bearer ${GITHUB_TOKEN:-}" "https://api.github.com/repos/leejet/stable-diffusion.cpp/releases/tags/$build" > "$out/release.txt"
link=$(grep -o 'https://[^"]*Darwin[^"]*arm64.zip' "$out/release.txt" | head -1)
curl -sL -o "$out/sd.zip" "$link"; mkdir "$out/sd"; tar -xf "$out/sd.zip" -C "$out/sd"
painter=$(find "$out/sd" -name sd-server | head -1)
echo "sd-server needs macOS $(oldest "$painter")"; find "$out/sd" -type f -o -type l | head -20
"$painter" --help > "$out/painter.txt" 2>&1; echo "sd-server ended with $?"; head -5 "$out/painter.txt"
check "the image engine starts" "$(grep -qi usage "$out/painter.txt" && echo yes || echo no)"

# With graphics: this test Mac is virtual and hides its chip, so a stand-in for Apple's hardware report names one.
mkdir "$out/stand-in"
cat > "$out/stand-in/system_profiler" <<'P'
#!/bin/sh
echo '{"SPDisplaysDataType":[{"_name":"Apple M1","sppci_model":"Apple M1","spdisplays_mtlgpufamilysupport":"spdisplays_metal3"}]}'
P
chmod +x "$out/stand-in/system_profiler"
site=http://127.0.0.1:8641
cp "$out/MyAI.app/Contents/Resources/catalogue.json" "$out/data/"
PATH="$PWD/$out/stand-in:$PATH" MYAI_PORT=8641 target/release/myai --catalogue "$out/data/catalogue.json" app --no-browser > "$out/terminal.txt" 2>&1 < <(sleep 200) &
for _ in $(seq 30); do [ -n "$(ask $site/api/state)" ] && break; sleep 1; done
ask -d "{$model}" $site/api/start | head -c 300; echo
for _ in $(seq 60); do s=$(ask $site/api/state); [ "$(has '"job":null' "$s")" = yes ] && break; sleep 2; done
echo "with graphics: ${s:0:600}"
check "the model uses graphics" "$(grep -qE '"gpu":(0\.0*[1-9]|[1-9])' <<< "$s" && echo yes || echo no)"
said=$(words "$(ask -m 120 -d '{"messages":[{"role":"user","content":"Say hello in five words."}]}' $site/api/chat)"); echo "answer: ${said:0:300}"
check "it answers with graphics" "$([ -n "$said" ] && echo yes || echo no)"
cat "$out/terminal.txt"; grep -iE "metal|offload|gpu" "$out"/data/*.log | head -20
kill %1 2>/dev/null
tail -40 "$out"/data/*.log > "$out/log.txt" 2>/dev/null
exit $bad
