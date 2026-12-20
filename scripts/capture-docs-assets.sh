#!/usr/bin/env bash
set -euo pipefail

# Captures real macOS v0.1.0 UI screenshots directly from Apus NSH views
# into docs/assets/ without manual clicking.
#
# Prerequisites:
#   - macOS 15+ desktop session
#   - Screen Recording permission granted to the calling terminal
#
# Usage:
#   ./scripts/capture-docs-assets.sh

OUT_DIR="${1:-docs/assets}"
mkdir -p "$OUT_DIR"

echo "Building capture_docs_assets example..."
cargo build -p apus-app --example capture_docs_assets

BIN="target/debug/examples/capture_docs_assets"
if [[ ! -x "$BIN" ]]; then
  echo "error: expected binary at $BIN" >&2
  exit 1
fi

find_window_id() {
  local target_pid="$1"
  python3 - "$target_pid" <<'PY'
import ctypes, ctypes.util, sys
target_pid = int(sys.argv[1])
cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")

cf.CFArrayGetCount.argtypes = [ctypes.c_void_p]
cf.CFArrayGetCount.restype = ctypes.c_long
cf.CFArrayGetValueAtIndex.argtypes = [ctypes.c_void_p, ctypes.c_long]
cf.CFArrayGetValueAtIndex.restype = ctypes.c_void_p
cf.CFDictionaryGetValue.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
cf.CFDictionaryGetValue.restype = ctypes.c_void_p
cf.CFNumberGetValue.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p]
cf.CFNumberGetValue.restype = ctypes.c_bool
cf.CFRelease.argtypes = [ctypes.c_void_p]
cf.CFStringCreateWithCString.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_uint32]
cf.CFStringCreateWithCString.restype = ctypes.c_void_p

cg.CGWindowListCopyWindowInfo.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
cg.CGWindowListCopyWindowInfo.restype = ctypes.c_void_p

k_on_screen_only = 1
k_cfnumber_s32 = 3
k_cfnumber_s64 = 4
k_utf8 = 0x08000100

k_owner_pid = cf.CFStringCreateWithCString(None, b"kCGWindowOwnerPID", k_utf8)
k_window_num = cf.CFStringCreateWithCString(None, b"kCGWindowNumber", k_utf8)
k_bounds = cf.CFStringCreateWithCString(None, b"kCGWindowBounds", k_utf8)
k_width = cf.CFStringCreateWithCString(None, b"Width", k_utf8)
k_height = cf.CFStringCreateWithCString(None, b"Height", k_utf8)

arr = cg.CGWindowListCopyWindowInfo(k_on_screen_only, 0)
best_wid = None
best_area = 0
if arr:
    count = cf.CFArrayGetCount(arr)
    for i in range(count):
        d = cf.CFArrayGetValueAtIndex(arr, i)
        pid_ref = cf.CFDictionaryGetValue(d, k_owner_pid)
        if not pid_ref:
            continue
        pid = ctypes.c_int32(0)
        cf.CFNumberGetValue(pid_ref, k_cfnumber_s32, ctypes.byref(pid))
        if pid.value != target_pid:
            continue
        wid_ref = cf.CFDictionaryGetValue(d, k_window_num)
        bounds_ref = cf.CFDictionaryGetValue(d, k_bounds)
        if not wid_ref or not bounds_ref:
            continue
        wid = ctypes.c_int32(0)
        cf.CFNumberGetValue(wid_ref, k_cfnumber_s32, ctypes.byref(wid))
        w_ref = cf.CFDictionaryGetValue(bounds_ref, k_width)
        h_ref = cf.CFDictionaryGetValue(bounds_ref, k_height)
        w = ctypes.c_double(0)
        h = ctypes.c_double(0)
        if w_ref:
            cf.CFNumberGetValue(w_ref, 6, ctypes.byref(w))
        if h_ref:
            cf.CFNumberGetValue(h_ref, 6, ctypes.byref(h))
        area = w.value * h.value
        if w.value >= 200 and h.value >= 150 and area > best_area:
            best_area = area
            best_wid = wid.value
    cf.CFRelease(arr)

for k in (k_owner_pid, k_window_num, k_bounds, k_width, k_height):
    if k:
        cf.CFRelease(k)

if best_wid is not None:
    print(best_wid)
PY
}

capture_scene() {
  local scene="$1"
  local outfile="$OUT_DIR/$2"
  local wait_secs="${3:-1.8}"

  echo "Capturing scene '$scene' -> $outfile ..."
  APUS_DOCS_SCENE="$scene" "$BIN" >/dev/null 2>&1 &
  local pid=$!

  local wid=""
  for _ in $(seq 1 30); do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "error: scene '$scene' exited early" >&2
      return 1
    fi
    wid="$(find_window_id "$pid" || true)"
    if [[ -n "$wid" ]]; then
      break
    fi
    sleep 0.25
  done

  if [[ -z "$wid" ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    echo "error: could not locate window for scene '$scene'" >&2
    return 1
  fi

  sleep "$wait_secs"
  screencapture -l "$wid" -o -x "$outfile"
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  echo "  saved $outfile (window_id=$wid)"
}

capture_scene "prefs_general" "preferences-general.png" "1.5"
capture_scene "recording_preview" "recording-preview.png" "2.2"
capture_scene "smart_pin" "smart-pin.png" "1.5"

echo "Done! All automated UI screenshots saved under $OUT_DIR."
