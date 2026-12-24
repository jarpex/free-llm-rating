#!/usr/bin/env bash
# Check that a release tag matches Cargo.toml.
# Usage: check-release-tag.sh TAG

set -euo pipefail

TAG="${1:-}"

if [ -z "$TAG" ]; then
  echo "release tag is missing" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${FREE_LLM_RATING_MANIFEST:-$ROOT/Cargo.toml}"

if ! printf '%s' "$TAG" | grep -qE '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$'; then
  echo "tag $TAG is not vMAJOR.MINOR.PATCH" >&2
  exit 1
fi

VERSION=${TAG#v}

MANIFEST_VERSION=$(grep -E '^version[[:space:]]*=' "$MANIFEST" | head -n 1 | sed 's/.*"\(.*\)".*/\1/')
if [ "$MANIFEST_VERSION" != "$VERSION" ]; then
  echo "tag $TAG does not match version $MANIFEST_VERSION in $MANIFEST" >&2
  exit 1
fi

echo "$VERSION"
