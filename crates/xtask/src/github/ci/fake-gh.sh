#!/bin/sh
set -eu
STATE=${0%/*}
LOG="$STATE/gh.log"
echo "$*" >> "$LOG"
hash_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}
case "$1" in
  api)
    echo '[]'
    ;;
  release)
    sub="$2"
    shift 2
    case "$sub" in
      view)
        COMMIT=$(cat "$STATE/commit")
        BODY=$(cat "$STATE/body.json")
        printf '{"isDraft":true,"targetCommitish":"%s","body":%s,"assets":[' "$COMMIT" "$BODY"
        first=1
        for f in "$STATE/assets/"*; do
          [ -f "$f" ] || continue
          name=$(basename "$f")
          digest=$(hash_file "$f")
          [ "$first" -eq 1 ] || printf ','
          first=0
          printf '{"name":"%s","state":"uploaded","digest":"sha256:%s"}' "$name" "$digest"
        done
        printf ']}\n'
        ;;
      download)
        shift 3 # <tag> -R <repo>
        dir=""
        patterns=""
        while [ $# -gt 0 ]; do
          case "$1" in
            --dir) dir="$2"; shift 2 ;;
            --pattern) patterns="$patterns $2"; shift 2 ;;
            *) shift ;;
          esac
        done
        for p in $patterns; do
          cp -- "$STATE/assets/$p" "$dir/$p"
        done
        ;;
      upload)
        shift 3 # <tag> -R <repo>
        for f in "$@"; do
          cp -- "$f" "$STATE/assets/$(basename "$f")"
        done
        ;;
      delete-asset)
        shift 3 # <tag> -R <repo>
        rm -- "$STATE/assets/$1"
        ;;
      edit)
        while [ $# -gt 0 ]; do
          case "$1" in
            --notes-file) cp -- "$2" "$STATE/published-notes.md"; shift 2 ;;
            *) shift ;;
          esac
        done
        ;;
      *)
        echo "unexpected release subcommand: $sub" >&2
        exit 2
        ;;
    esac
    ;;
  *)
    echo "unexpected gh command: $1" >&2
    exit 2
    ;;
esac
