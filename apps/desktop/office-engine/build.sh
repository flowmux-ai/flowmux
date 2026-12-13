#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run from the workspace root after rustup target add wasm32-wasip1.
set -euo pipefail
cd "$(dirname "$0")"
rustc --edition=2021 --crate-type=cdylib --target=wasm32-wasip1 \
  -C opt-level=s -C panic=abort -C strip=symbols -C link-arg=--max-memory=67108864 \
  lib.rs -o office.wasm
