#!/usr/bin/env bash
# Builds and runs the C++ oracle of paperust-formats from papyrix-reader, in the oracle container:
# `just oracle [command]`.
#
#   oracle.sh golden   regenerate testdata/golden/pages/*.txt from testdata/books (reader-test with
#                      the real image converters: pictures are placed and listed)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CPP="${PAPYRIX_CPP:-$ROOT/../papyrix-reader}"
BUILD="$ROOT/target/oracle"
JOBS="$(getconf _NPROCESSORS_ONLN)"

[ -f "$CPP/platformio.ini" ] || { echo "papyrix-reader not found at $CPP (set PAPYRIX_CPP)" >&2; exit 1; }

case "${1:-}" in
  golden)
    # reader-test with the image converters of the firmware instead of its stubs (tools/oracle/reader).
    cmake -S "$ROOT/tools/oracle/reader" -B "$BUILD/reader" -DROOT="$CPP" -DCMAKE_BUILD_TYPE=Release >/dev/null
    cmake --build "$BUILD/reader" --parallel "$JOBS" | tail -2
    rm -rf "$ROOT/testdata/golden/pages"
    mkdir -p "$ROOT/testdata/golden/pages"
    for book in "$ROOT"/testdata/books/*; do
      # The C++ reader-test tool has no support for zipped FB2; the Rust tests compare the
      # zipped book with the plain one.
      case "$book" in *.zip) continue ;; esac
      # Folders (hostile/) hold damaged files, not books with a layout.
      [ -f "$book" ] || continue
      cache="$(mktemp -d)"
      # The cache path differs per run and per host; keep only the layout.
      "$BUILD/reader/reader-test" --dump "$book" "$cache" 2>/dev/null \
        | sed -E 's# -> /.*$##' > "$ROOT/testdata/golden/pages/$(basename "$book").txt"
      rm -rf "$cache"
      echo "$(basename "$book"): $(grep -c -- '--- Page' "$ROOT/testdata/golden/pages/$(basename "$book").txt") pages"
    done
    ;;
  *)
    awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "${BASH_SOURCE[0]}"
    exit 2
    ;;
esac
