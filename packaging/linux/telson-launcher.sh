#!/bin/sh
# Spouštěč Telsonu pro přenosnou složku (tar.gz), AppImage a balíčky.
#
# Vlastní program je telson.bin. Systémové knihovny mají přednost; jen když
# systému nějaká chybí (typicky GStreamer na čisté instalaci bez přehrávače videa),
# použijí se přibalené z lib-fallback/ (z build stroje Ubuntu 22.04).
HERE="$(dirname "$(readlink -f "$0")")"
BIN="$HERE/telson.bin"
if [ -d "$HERE/lib-fallback" ] && command -v ldd >/dev/null 2>&1 \
    && ldd "$BIN" 2>/dev/null | grep -q "not found"; then
    LD_LIBRARY_PATH="$HERE/lib-fallback${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    export LD_LIBRARY_PATH
fi
exec "$BIN" "$@"
