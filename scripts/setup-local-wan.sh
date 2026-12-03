#!/usr/bin/env bash
# Set up SeamCraft's fully offline Wan 2.1 First-Last-Frame-to-Video engine.
#
#   scripts/setup-local-wan.sh            # engine + models (about 19 GB)
#   scripts/setup-local-wan.sh --engine   # engine only
#   scripts/setup-local-wan.sh --models   # models only
#
# Installs into the folder SeamCraft looks in, so no Settings are needed afterwards:
#   macOS: ~/Library/Application Support/SeamCraft/{engine,models}
#   Linux: ~/.local/share/SeamCraft/{engine,models}
# Downloads are resumable: run it again if the connection drops.
# After this, generating a bridge with "Local Wan FLF2V" uses no network at all.
set -euo pipefail

case "$(uname -s)" in
  Darwin) ROOT="$HOME/Library/Application Support/SeamCraft"; OS_PATTERN="Darwin.*arm64" ;;
  Linux)  ROOT="${XDG_DATA_HOME:-$HOME/.local/share}/SeamCraft"; OS_PATTERN="Linux.*(x64|x86_64|ubuntu)" ;;
  *) echo "On Windows, download sd-cli from https://github.com/leejet/stable-diffusion.cpp/releases and the models listed below by hand."; exit 1 ;;
esac
ENGINE="$ROOT/engine"
MODELS="$ROOT/models"
WANT_ENGINE=1; WANT_MODELS=1
[[ "${1:-}" == "--engine" ]] && WANT_MODELS=0
[[ "${1:-}" == "--models" ]] && WANT_ENGINE=0
mkdir -p "$ENGINE" "$MODELS"

fetch() { # url dest
  local url="$1" dest="$2"
  if [[ -s "$dest" && ! -e "$dest.part" ]]; then echo "  ✓ $(basename "$dest") already here"; return; fi
  echo "  ↓ $(basename "$dest")"
  curl -fL --retry 5 --retry-delay 5 -C - -o "$dest.part" "$url" || { echo "    (resume with the same command)"; exit 1; }
  mv "$dest.part" "$dest"
}

if [[ $WANT_ENGINE == 1 ]]; then
  echo "Engine: stable-diffusion.cpp (prebuilt, Metal on Apple silicon)"
  URL=$(curl -fsSL https://api.github.com/repos/leejet/stable-diffusion.cpp/releases/latest \
        | grep -o '"browser_download_url": *"[^"]*"' | cut -d'"' -f4 | grep -E "$OS_PATTERN" | grep -E '\.zip$' | head -1)
  [[ -n "$URL" ]] || { echo "No prebuilt engine for this system in the latest release."; exit 1; }
  TMP=$(mktemp -d)
  curl -fL --retry 3 -o "$TMP/sd.zip" "$URL"
  unzip -qo "$TMP/sd.zip" -d "$ENGINE"
  rm -rf "$TMP"
  CLI=$(find "$ENGINE" -type f \( -name sd-cli -o -name sd \) | head -1)
  [[ -n "$CLI" ]] || { echo "The engine archive had no sd-cli program."; exit 1; }
  chmod +x "$CLI"
  [[ "$(uname -s)" == Darwin ]] && xattr -dr com.apple.quarantine "$ENGINE" 2>/dev/null || true
  # SeamCraft looks for engine/sd-cli or engine/bin/sd-cli.
  if [[ "$CLI" != "$ENGINE/sd-cli" && "$CLI" != "$ENGINE/bin/sd-cli" ]]; then ln -sf "$CLI" "$ENGINE/sd-cli"; fi
  echo "  ✓ $CLI"
fi

if [[ $WANT_MODELS == 1 ]]; then
  echo "Models (about 19 GB)"
  HF=https://huggingface.co
  fetch "$HF/city96/Wan2.1-FLF2V-14B-720P-gguf/resolve/main/wan2.1-flf2v-14b-720p-Q4_K_M.gguf" "$MODELS/wan2.1-flf2v-14b-720p-Q4_K_M.gguf"   # 11.3 GB
  fetch "$HF/city96/umt5-xxl-encoder-gguf/resolve/main/umt5-xxl-encoder-Q8_0.gguf"               "$MODELS/umt5-xxl-encoder-Q8_0.gguf"          # 6.0 GB
  fetch "$HF/Comfy-Org/Wan_2.1_ComfyUI_repackaged/resolve/main/split_files/clip_vision/clip_vision_h.safetensors" "$MODELS/clip_vision_h.safetensors"  # 1.3 GB
  fetch "$HF/Comfy-Org/Wan_2.1_ComfyUI_repackaged/resolve/main/split_files/vae/wan_2.1_vae.safetensors"           "$MODELS/wan_2.1_vae.safetensors"    # 0.25 GB
fi

echo
echo "Done. In SeamCraft pick Generator → \"Local Wan FLF2V (air-gapped)\"."
echo "Installed in: $ROOT"
