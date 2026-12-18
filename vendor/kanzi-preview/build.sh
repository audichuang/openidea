#!/bin/bash
# Rebuild the offline size estimator from unmodified Apache-2.0 kanzi-cpp.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
pin=596443a4bd7e6c5392823386fbcd0e8873e8d218
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$work" init -q
git -C "$work" fetch -q --depth 1 https://github.com/flanglet/kanzi-cpp.git "$pin"
git -C "$work" checkout -q --detach FETCH_HEAD
cd "$work/src"
em++ -O3 -std=c++17 -flto -fwasm-exceptions -DNDEBUG -DCONCURRENCY_DISABLED -I. \
  "$here/size.cpp" Global.cpp Event.cpp util/WallTimer.cpp bitstream/*.cpp entropy/*.cpp transform/*.cpp io/*.cpp \
  -sMODULARIZE=1 -sEXPORT_ES6=1 -sSINGLE_FILE=1 -sENVIRONMENT=worker \
  -sEXPORTED_FUNCTIONS=_measure,_malloc -sEXPORTED_RUNTIME_METHODS=HEAPU8 \
  -sALLOW_MEMORY_GROWTH=1 -sSTACK_SIZE=1048576 -sINITIAL_MEMORY=33554432 -sMAXIMUM_MEMORY=4GB -sFILESYSTEM=0 \
  -o "$here/encoder.mjs"
cp ../LICENSE "$here/LICENSE"
