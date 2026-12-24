#!/usr/bin/env python3
"""Update version, download URLs, and SHA-256 digests in a Homebrew formula."""

import re
import sys

VERSION = re.compile(r'^(\s*)version "(.*)"$')
URL = re.compile(r'^(\s*)url "(.*)"$')
SHA256 = re.compile(r'^(\s*)sha256 "(.*)"$')


def update(text, version, hashes):
    """Rewrite version, release asset URLs, and sha256 lines."""
    out = []
    pending = None

    for line in text.split("\n"):
        match = VERSION.match(line)
        if match:
            out.append('%sversion "%s"' % (match.group(1), version))
            continue

        match = URL.match(line)
        if match:
            indent, url = match.group(1), match.group(2)
            asset = url.rsplit("/", 1)[-1]
            if asset not in hashes:
                sys.exit("formula references unknown asset %s" % asset)
            pending = asset
            out.append(
                '%surl "https://github.com/jarpex/free-llm-rating/releases/download/v%s/%s"'
                % (indent, version, asset)
            )
            continue

        match = SHA256.match(line)
        if match:
            if pending is None:
                sys.exit("formula has sha256 without a preceding url")
            out.append('%ssha256 "%s"' % (match.group(1), hashes[pending]))
            pending = None
            continue

        out.append(line)

    if pending is not None:
        sys.exit("asset %s has no sha256 line" % pending)

    return "\n".join(out)


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: update-formula.py FORMULA VERSION ASSET=SHA256 [ASSET=SHA256 ...]")
    path, version = sys.argv[1:3]
    hashes = {}
    for pair in sys.argv[3:]:
        asset, _, digest = pair.partition("=")
        if not digest:
            sys.exit("missing sha256 for %s" % asset)
        hashes[asset] = digest

    with open(path) as handle:
        text = handle.read()
    text = update(text, version, hashes)
    with open(path, "w") as handle:
        handle.write(text)


if __name__ == "__main__":
    main()
