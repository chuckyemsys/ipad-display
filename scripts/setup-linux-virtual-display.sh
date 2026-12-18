#!/usr/bin/env bash
# Helper script to create a virtual extended display on Linux (X11) for iPad Display
# Usage: ./setup-linux-virtual-display.sh [WIDTH] [HEIGHT] [FPS] [OUTPUT_NAME]
# Example: ./setup-linux-virtual-display.sh 2360 1640 60 VIRTUAL1

set -euo pipefail

WIDTH="${1:-2360}"
HEIGHT="${2:-1640}"
FPS="${3:-60}"
OUTPUT="${4:-VIRTUAL1}"

echo "========================================================"
echo "  iPad Display - Linux Virtual Monitor Setup (X11)"
echo "========================================================"

if ! command -v xrandr >/dev/null 2>&1; then
  echo "[ERROR] xrandr not found. Install x11-xserver-utils first."
  exit 1
fi

if ! command -v xdotool >/dev/null 2>&1; then
  echo "[WARN] xdotool not found. Touch/keyboard input on Linux requires xdotool:"
  echo "       sudo apt install xdotool   (Ubuntu/Debian)"
  echo "       sudo pacman -S xdotool     (Arch)"
fi

# Generate modeline with cvt
MODELINE=$(cvt "$WIDTH" "$HEIGHT" "$FPS" | grep Modeline | sed 's/Modeline //')
MODE_NAME=$(echo "$MODELINE" | awk '{print $1}' | tr -d '"')

echo "[INFO] Creating mode: $MODE_NAME ($WIDTH x $HEIGHT @ ${FPS}Hz)"
xrandr --newmode $MODELINE 2>/dev/null || true

# Find primary output to place virtual display to the right of it
PRIMARY=$(xrandr --query | grep " primary " | awk '{print $1}' | head -n 1)
if [ -z "$PRIMARY" ]; then
  PRIMARY=$(xrandr --query | grep " connected " | awk '{print $1}' | head -n 1)
fi

if xrandr --query | grep -q "^${OUTPUT} "; then
  xrandr --addmode "$OUTPUT" "$MODE_NAME" || true
  xrandr --output "$OUTPUT" --mode "$MODE_NAME" --right-of "$PRIMARY"
  echo "[OK] Virtual display '$OUTPUT' enabled to the right of '$PRIMARY'!"
else
  echo "[INFO] Output '$OUTPUT' not found in xrandr."
  echo "Available disconnected outputs you can use with a virtual/dummy driver:"
  xrandr --query | grep "disconnected" | awk '{print "  - " $1}'
  echo ""
  echo "Tip: On Linux without a dummy HDMI plug, install 'xserver-xorg-video-dummy' or 'evdi' (DisplayLink virtual output)."
fi
