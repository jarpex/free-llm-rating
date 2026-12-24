#!/usr/bin/env bash
# Pack a release binary, README, and LICENSE into a tar.gz or zip archive.
# Usage: package-asset.sh TARGET ASSET_NAME ARCHIVE

set -euo pipefail

TARGET="$1"
ASSET_NAME="$2"
ARCHIVE="$3"

if [ "$ARCHIVE" = "zip" ]; then
  BINARY="free-llm-rating.exe"
else
  BINARY="free-llm-rating"
fi

rm -rf dist
mkdir -p dist
cp "target/$TARGET/release/$BINARY" "dist/$BINARY"
cp README.md LICENSE dist/

if [ "$ARCHIVE" = "zip" ]; then
  if ! powershell -NoProfile -Command \
      "Compress-Archive -Path 'dist/*' -DestinationPath '$ASSET_NAME.zip' -Force"; then
    "/c/Windows/System32/tar.exe" -a -cf "$ASSET_NAME.zip" -C dist .
  fi
else
  tar -czvf "$ASSET_NAME.tar.gz" -C dist .
fi
