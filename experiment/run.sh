#!/bin/bash
# Put apps behind the "person" app, and try ways to act in them.
cd "$(dirname "$0")"; L=$PWD/out; mkdir -p $L; sw_vers
swiftc -O -suppress-warnings app.swift -o app & swiftc -O -suppress-warnings drive.swift -o drive & wait; cp app target; cp app person
python3 web.py $L/web.log &
./target target 60 100 400 300 0 > $L/target.log 2>&1 &
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --user-data-dir=/tmp/chrome --no-first-run --no-default-browser-check --window-position=60,100 --window-size=500,420 --app=http://127.0.0.1:8123/chrome > $L/chrome.txt 2>&1 &
sleep 8
echo hello > /tmp/note.txt; open -g -a TextEdit /tmp/note.txt
open -g -a Safari http://127.0.0.1:8123/safari
sleep 8
./person person 20 60 900 640 1 > $L/person.log 2>&1 &
sleep 4
screencapture -x $L/screen.png
./drive $L
screencapture -x $L/screen-after.png
