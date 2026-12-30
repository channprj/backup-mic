#!/bin/bash
# fetch-tinyasr.sh FOLDER          puts the TinyASR models and their license texts into FOLDER.
# fetch-tinyasr.sh --check FOLDER  checks that FOLDER holds exactly those bytes.
# The downloads are kept in the cache, so each is fetched once per computer.

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
REVISION=0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239
BASE_URL="https://huggingface.co/TelegramMessenger/TinyASR/resolve/$REVISION/models"
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/backup-mic/tinyasr/$REVISION"
LICENSES=(TinyASR-LICENSE.txt SileroVAD-LICENSE.txt NOTICE.txt)

# Name, SHA-256 of the packed download, SHA-256 of the unpacked file.
models() {
  cat <<'MODELS'
ko.tzf 90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0 e35c44fd5da9f41daed7a7a2f18ef5cf3c00946a828de698258a28dce367dc4b
en-ru-uk.tzf 5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53 78ab8bfdf294829dcc804ec9403283bb9ce4e69483ea59812c49ea5934b7ee69
ja.tzf a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7 a26b9d0a81371d26fd8bb53feff6488051496d9843da86a74f5838dc560b6da8
zh.tzf 533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59 77e634e6b16298862169df056b9f279dc9d4fd13f982eccc4f690c86a35e1bdd
tinylid.bin 40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876 fd4535843d26625a3267b5ca269e145007c62188da718672930bb409653e64bc
silero_vad.onnx 4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13 f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31
MODELS
}

matches() {
  [[ -f "$1" && "$(shasum -a 256 "$1" | cut -d' ' -f1)" == "$2" ]]
}

# Downloads beside the cached name and renames only what has the right hash.
fetch_one() {
  local name="$1" packed_hash="$2" plain_hash="$3" out="$4" packed part
  packed="$CACHE/$name.gz"
  if ! matches "$packed" "$packed_hash"; then
    part="$(mktemp "$CACHE/$name.gz.XXXXXX")" || return 1
    if ! curl -fsSL --retry 3 --connect-timeout 30 --speed-limit 1024 --speed-time 60 \
      -o "$part" "$BASE_URL/$name.gz"; then
      rm -f -- "$part"
      echo "error: $name.gz could not be downloaded" >&2
      return 1
    fi
    if ! matches "$part" "$packed_hash"; then
      rm -f -- "$part"
      echo "error: $name.gz does not match its checksum" >&2
      return 1
    fi
    mv -f -- "$part" "$packed" || return 1
  fi
  gunzip -c "$packed" > "$out/$name" && matches "$out/$name" "$plain_hash" || {
    rm -f -- "$out/$name"
    echo "error: $name could not be unpacked intact" >&2
    return 1
  }
}

fetch() {
  local out="$1" name packed_hash plain_hash license pid status=0
  local pids=()
  mkdir -p "$CACHE" "$out" || return 1
  while read -r name packed_hash plain_hash; do
    fetch_one "$name" "$packed_hash" "$plain_hash" "$out" &
    pids+=("$!")
  done < <(models)
  for pid in "${pids[@]}"; do
    wait "$pid" || status=1
  done
  [[ "$status" -eq 0 ]] || return 1
  for license in "${LICENSES[@]}"; do
    cp "$PROJECT_ROOT/src-tauri/licenses/$license" "$out/$license" || return 1
  done
}

check() {
  local folder="$1" name packed_hash plain_hash license
  while read -r name packed_hash plain_hash; do
    matches "$folder/$name" "$plain_hash" || {
      echo "error: $name is missing or does not match its checksum" >&2
      return 1
    }
  done < <(models)
  for license in "${LICENSES[@]}"; do
    cmp -s "$PROJECT_ROOT/src-tauri/licenses/$license" "$folder/$license" || {
      echo "error: license text $license is missing or changed" >&2
      return 1
    }
  done
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  set -euo pipefail
  if [[ $# -eq 1 && "$1" != -* ]]; then
    fetch "$1"
  elif [[ $# -eq 2 && "$1" == --check ]]; then
    check "$2"
  else
    echo "Usage: $0 [--check] FOLDER" >&2
    exit 2
  fi
fi
