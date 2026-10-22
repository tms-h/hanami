#!/bin/bash
# files-band.sh <picture>: publish the scenery band Hanami is showing, for GNOME Files.
#   $XDG_CACHE_HOME/thomas-launcher/current-band.jpg  -> <picture> (symlink, stable path)
#   $XDG_CONFIG_HOME/gtk-4.0/hanami-band.png          the faded band, W x W*K, that
#                                                     hanami-files.css draws across the
#                                                     top at the window's full width
# Same recipe as Hanami's band (Menu.qml bandK / bandFadeFrom / bandOpacity): height =
# width x K, opacity ALPHA down to FADE_FROM, then a smoothstep fade to 0. The picture
# is a backdrop strip already cut at the band's 4:1 shape with its lower part baked
# soft (launcher-helper), so it fills the strip exactly, pinned to the top.
# Called by Menu.qml whenever its band changes (re-rank, Ctrl+K pick) and by the
# surface-recipe theme hook. Cheap no-op when the strip is already up to date.
set -u
K=0.25 ALPHA=0.62 FADE_FROM=0.40 W=2560
H=$(awk -v w="$W" -v k="$K" 'BEGIN{printf "%d", w*k+0.5}')
src=$(readlink -f "${1:-}" 2>/dev/null) || exit 1
[[ -f $src ]] || exit 1
cache="${XDG_CACHE_HOME:-$HOME/.cache}/thomas-launcher"
gtk="${XDG_CONFIG_HOME:-$HOME/.config}/gtk-4.0"
link="$cache/current-band.jpg" png="$gtk/hanami-band.png" stamp="$cache/hanami-band.recipe"
# The strip depends on the picture and the recipe: rebuild when either changed.
recipe="$src k=$K alpha=$ALPHA fade=$FADE_FROM w=$W"
mkdir -p "$cache" "$gtk"
if [[ $(readlink "$link") == "$src" && $png -nt $src && -s $png && $(cat "$stamp" 2>/dev/null) == "$recipe" ]]; then exit 0; fi
ln -sfn "$src" "$link"
tmp="$gtk/.hanami-band.$$.png"
fade="tt=clamp((j/(h-1)-$FADE_FROM)/(1-$FADE_FROM)); $ALPHA*(1-tt*tt*(3-2*tt))"
nice -n 19 magick "$src" -resize "${W}x${H}^" -gravity north -crop "${W}x${H}+0+0" +repage \
  \( -size "1x$H" xc:black -fx "$fade" -scale "${W}x${H}!" \) -alpha off -compose CopyOpacity -composite \
  "$tmp" && mv -f "$tmp" "$png" && printf '%s\n' "$recipe" > "$stamp" || { rm -f "$tmp"; exit 1; }
