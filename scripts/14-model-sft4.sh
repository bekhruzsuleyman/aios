#!/usr/bin/env bash
# The built-in AI: Alethic SFT-4 (302M parameters) from Hugging Face,
# converted to GGUF and quantized to Q8_0, plus its tokenizer vocabulary
# for aiosd (crates/aiosd/src/spm.rs). Writes third_party/downloads/models/.
# Needs huggingface.co and us.aws.cdn.hf.co reachable, llama-quantize from
# third_party/llama.cpp/build, and Python with numpy, sentencepiece,
# protobuf and gguf (third_party/llama.cpp/gguf-py). No torch needed.
set -euo pipefail
cd "$(dirname "$0")/.."
HF=https://huggingface.co/bekhruzsuleyman/alethic-300m/resolve/main
W=build/sft4
OUT=third_party/downloads/models
PY=${PY:-python3}
mkdir -p "$W" "$OUT"
[ -f "$W/model.pt" ] || curl -fL --retry 3 -o "$W/model.pt" "$HF/runs/sft4/best/model.pt"
[ -f "$W/tok.model" ] || curl -fL --retry 3 -o "$W/tok.model" \
  "https://raw.githubusercontent.com/bekhruzsuleyman/alethic-agent/main/src/alethic/_assets/data/tokenizer/alethic-tokenizer-v1/alethic-tokenizer-v1.model"
$PY -I tools/sft4/convert_sft4.py "$W/model.pt" "$W/tok.model" "$W/sft4-f32.gguf"
LD_LIBRARY_PATH=third_party/llama.cpp/build/bin \
  third_party/llama.cpp/build/bin/llama-quantize "$W/sft4-f32.gguf" "$OUT/alethic-sft4-q8_0.gguf" Q8_0
$PY -I tools/sft4/convert_sft4.py vocab "$W/tok.model" "$OUT/alethic-sft4-q8_0.vocab.json"
cp ../alethic-300m/LICENSE "$OUT/alethic-sft4-q8_0.LICENSE" 2>/dev/null \
  || curl -fL -o "$OUT/alethic-sft4-q8_0.LICENSE" https://raw.githubusercontent.com/bekhruzsuleyman/alethic-300m/main/LICENSE
echo alethic-sft4-q8_0.gguf > "$OUT/DEFAULT"
(cd "$OUT" && sha256sum alethic-sft4-q8_0.gguf alethic-sft4-q8_0.vocab.json > SHA256SUMS)
echo "model ready in $OUT"
