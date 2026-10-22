#!/bin/bash
# files-band.sh <picture>: publish the scenery band Hanami is showing, for GNOME Files.
#   $XDG_CACHE_HOME/thomas-launcher/current-band.jpg  -> <picture> (symlink, stable path)
#   $XDG_CONFIG_HOME/gtk-4.0/hanami-band.png          the 72px faded header strip that
#                                                     hanami-files.css draws at the top
# Called by Menu.qml whenever its band changes (re-rank, Ctrl+K pick) and by the
# surface-recipe theme hook. Cheap no-op when the strip is already up to date.
set -u
src=$(readlink -f "${1:-}" 2>/dev/null) || exit 1
[[ -f $src ]] || exit 1
cache="${XDG_CACHE_HOME:-$HOME/.cache}/thomas-launcher"
gtk="${XDG_CONFIG_HOME:-$HOME/.config}/gtk-4.0"
link="$cache/current-band.jpg" png="$gtk/hanami-band.png"
mkdir -p "$cache" "$gtk"
if [[ $(readlink "$link") == "$src" && $png -nt $src && -s $png ]]; then exit 0; fi
ln -sfn "$src" "$link"
tmp="$gtk/.hanami-band.$$.png"
nice -n 19 magick "$src" -resize 2560x -gravity center -crop 2560x72+0+0 +repage \
  \( -size 2560x72 gradient:"gray(90%)-black" -evaluate pow 1.6 \) -alpha off -compose CopyOpacity -composite \
  "$tmp" && mv -f "$tmp" "$png" || { rm -f "$tmp"; exit 1; }
