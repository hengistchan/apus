#!/usr/bin/env bash
set -euo pipefail

# End-to-end macOS verification script for Captr release bundles:
# 1. Builds the release Captr.app bundle via scripts/bundle-macos.sh and packs a zip.
# 2. Reports exact binary, icon, .app, and .zip sizes.
# 3. Verifies ServiceManagement.framework is linked (prevents Launch-at-Login regression).
# 4. Exercises `Captr --vision-worker` end-to-end with a real "HELLO" bitmap, measures
#    worker memory (`footprint` / `ps`), and verifies the 25s idle auto-exit.
# 5. Launches the main `Captr` binary briefly, samples startup/idle memory footprint,
#    and verifies zero zombie child processes.

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

echo "=== [1/4] Building Release Captr.app Bundle ==="
./scripts/bundle-macos.sh

APP_DIR="$ROOT_DIR/target/bundle/Captr.app"
BIN="$APP_DIR/Contents/MacOS/Captr"
ICON="$APP_DIR/Contents/Resources/AppIcon.icns"
ZIP_OUT="$ROOT_DIR/target/bundle/Captr-verify.zip"

rm -f "$ZIP_OUT"
ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$ZIP_OUT"

BIN_BYTES="$(stat -f%z "$BIN")"
ICON_BYTES="$(stat -f%z "$ICON")"
ZIP_BYTES="$(stat -f%z "$ZIP_OUT")"
APP_KB="$(du -sk "$APP_DIR" | awk '{print $1}')"

echo "=== Bundle Size Summary ($(uname -m)) ==="
echo "  Binary (Captr):   $(du -sh "$BIN" | awk '{print $1}') (${BIN_BYTES} bytes)"
echo "  Icon (.icns):     $(du -sh "$ICON" | awk '{print $1}') (${ICON_BYTES} bytes)"
echo "  App Bundle:       $(du -sh "$APP_DIR" | awk '{print $1}') (${APP_KB} KiB)"
echo "  Release ZIP:      $(du -sh "$ZIP_OUT" | awk '{print $1}') (${ZIP_BYTES} bytes)"

echo "=== [2/4] Verifying Dynamic Framework Link Integrity ==="
if ! otool -L "$BIN" | grep -q "ServiceManagement.framework"; then
    echo "ERROR: ServiceManagement.framework missing from LC_LOAD_DYLIB (SMAppService would fail at runtime)" >&2
    otool -L "$BIN" >&2
    exit 1
fi
echo "  OK: ServiceManagement.framework linked"

echo "=== [3/4] End-to-End --vision-worker OCR & 25s Idle Auto-Exit ==="
python3 - "$BIN" << 'PYEOF'
import os, struct, subprocess, sys, time

bin_path = sys.argv[1]

# Render a 420x120 high-contrast "HELLO" bitmap (straight RGBA8)
glyphs = [
    ["#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
    ["#####", "#....", "#....", "####.", "#....", "#....", "#####"],
    ["#....", "#....", "#....", "#....", "#....", "#....", "#####"],
    ["#....", "#....", "#....", "#....", "#....", "#....", "#####"],
    [".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
]
w, h = 420, 120
rgba = bytearray([255] * (w * h * 4))
scale = 6
start_x, start_y = 40, 38
for gi, g in enumerate(glyphs):
    gx = start_x + gi * 7 * scale
    for r, line in enumerate(g):
        for c, ch in enumerate(line):
            if ch == "#":
                for dy in range(scale):
                    for dx in range(scale):
                        x = gx + c * scale + dx
                        y = start_y + r * scale + dy
                        idx = (y * w + x) * 4
                        rgba[idx:idx+4] = b"\x0f\x0f\x0f\xff"

def sample_mem(pid: int, label: str) -> None:
    ps = subprocess.run(
        ["ps", "-o", "pid=,rss=,stat=,comm=", "-p", str(pid)],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    fp = subprocess.run(
        ["footprint", "-p", str(pid)],
        capture_output=True, text=True, check=False,
    )
    fp_line = next((l.strip() for l in fp.stdout.splitlines() if "phys_footprint" in l), "")
    print(f"  [{label}] ps: {ps} | footprint: {fp_line or 'n/a'}")

proc = subprocess.Popen(
    [bin_path, "--vision-worker"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)
assert proc.stdin is not None and proc.stdout is not None

t0 = time.monotonic()
header = b"CVOW" + bytes([1]) + struct.pack("<III", w, h, len(rgba))
proc.stdin.write(header)
proc.stdin.write(rgba)
proc.stdin.flush()

resp_hdr = proc.stdout.read(9)
if len(resp_hdr) != 9 or resp_hdr[:4] != b"CVOR" or resp_hdr[4] != 0:
    err_out = proc.stderr.read().decode("utf-8", "replace")
    raise SystemExit(f"Invalid worker response header: {resp_hdr!r}, stderr={err_out!r}")

count = struct.unpack("<I", resp_hdr[5:9])[0]
texts = []
for _ in range(count):
    meta = proc.stdout.read(40)
    assert len(meta) == 40
    text_len = struct.unpack("<I", meta[36:40])[0]
    text = proc.stdout.read(text_len).decode("utf-8")
    texts.append(text)

elapsed_ms = (time.monotonic() - t0) * 1000.0
combined = " ".join(texts)
print(f"  OCR recognized ({elapsed_ms:.1f} ms): {combined!r}")
if "HELLO" not in combined.upper():
    raise SystemExit(f"Expected 'HELLO' in OCR output, got: {combined!r}")

sample_mem(proc.pid, "vision-worker post-OCR")

# Keep stdin open and verify the worker auto-exits after the 25s idle timeout.
t_idle = time.monotonic()
try:
    rc = proc.wait(timeout=32)
except subprocess.TimeoutExpired:
    proc.kill()
    proc.wait()
    raise SystemExit("ERROR: --vision-worker did not auto-exit after 25s idle timeout")
idle_s = time.monotonic() - t_idle
print(f"  OK: --vision-worker auto-exited with code={rc} after {idle_s:.1f}s idle")
if rc != 0:
    raise SystemExit(f"Unexpected --vision-worker exit code: {rc}")
PYEOF

echo "=== [4/4] Main Process Startup & Post-Prewarm Memory Footprint ==="
"$BIN" >/tmp/captr-e2e-main.log 2>&1 &
MAIN_PID=$!

sample_main() {
    local label="$1"
    if ! kill -0 "$MAIN_PID" 2>/dev/null; then
        echo "  [${label}] main process exited early"
        cat /tmp/captr-e2e-main.log || true
        return 0
    fi
    local ps_line
    ps_line="$(ps -o pid=,rss=,stat=,comm= -p "$MAIN_PID" | xargs)"
    local fp_line
    fp_line="$(footprint -p "$MAIN_PID" 2>/dev/null | grep -m1 'phys_footprint' | xargs || true)"
    echo "  [${label}] ps: ${ps_line} | footprint: ${fp_line:-n/a}"
    local children
    children="$(pgrep -P "$MAIN_PID" 2>/dev/null || true)"
    if [ -n "$children" ]; then
        ps -o pid=,ppid=,rss=,stat=,comm= -p "$(echo "$children" | tr '\n' ',' | sed 's/,$//')" | sed 's/^/    child: /'
    fi
}

sleep 2
sample_main "main t=2s (before 3s OCR prewarm)"
sleep 5
sample_main "main t=7s (after 3s OCR prewarm)"

# Verify zero zombie child processes
if kill -0 "$MAIN_PID" 2>/dev/null; then
    ZOMBIES="$(ps -o ppid=,stat= -ax | awk -v p="$MAIN_PID" '$1==p && $2 ~ /Z/ {print}')"
    if [ -n "$ZOMBIES" ]; then
        echo "ERROR: zombie child processes detected under main pid $MAIN_PID:" >&2
        echo "$ZOMBIES" >&2
        kill -TERM "$MAIN_PID" 2>/dev/null || true
        exit 1
    fi
    kill -TERM "$MAIN_PID" 2>/dev/null || true
    for _ in 1 2 3 4 5; do
        kill -0 "$MAIN_PID" 2>/dev/null || break
        sleep 0.5
    done
    kill -KILL "$MAIN_PID" 2>/dev/null || true
fi
wait "$MAIN_PID" 2>/dev/null || true
echo "  OK: main process memory sampled cleanly with zero zombies"
