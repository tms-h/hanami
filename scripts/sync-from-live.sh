#!/bin/bash
# Copy the live plugins (~/.config/omarchy/plugins) into this repo, leaving out
# third-party art (see `launcher-helper fetch-art`), backups, state and caches.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
live="${OMARCHY_PLUGINS:-$HOME/.config/omarchy/plugins}"
for p in thomas.launcher thomas-motion; do
  rsync -a --delete \
    --exclude '*.bak*' --exclude '__pycache__/' --exclude '*.tmp*' \
    --exclude 'ganyu*.png' --exclude 'kita.png' --exclude 'art.jpg' \
    --exclude 'backdrops/*.jpg' --exclude 'backdrops/*.png' \
    "$live/$p/" "$repo/plugins/$p/"
done
echo "synced $live -> $repo/plugins"
