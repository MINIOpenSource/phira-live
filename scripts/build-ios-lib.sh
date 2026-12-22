#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# Build iOS/iPadOS arm64 static library (client-core with prpr/client feature)
cargo build --release --target aarch64-apple-ios -p phira --lib
echo "IOS_LIB_OK: $ROOT/target/aarch64-apple-ios/release/libphira.a"
