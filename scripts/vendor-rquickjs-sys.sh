#!/usr/bin/env bash
# Make vendor/rquickjs-sys from the published crate and the patch next to it.
#
#   scripts/vendor-rquickjs-sys.sh           rebuild the copy (after an update
#                                            or a change of the patch)
#   scripts/vendor-rquickjs-sys.sh --check   fail if the copy is anything else
#   scripts/vendor-rquickjs-sys.sh --diff    write the patch from the copy
#                                            (after editing the copy)
#
# To update: set VERSION and SHA256 (the `cksum` of the crates.io index),
# run it without arguments, and fix the hunks that no longer apply.
set -euo pipefail

VERSION=0.15.0
SHA256=a0204d8d85764c3e52c58764a91cfcd962d4f3eeb7cba6f37f570e86d4c3a940

cd "$(dirname "$0")/.."
copy=vendor/rquickjs-sys
patch=vendor/rquickjs-sys.patch
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -fsSL --retry 3 -o "$work/crate.tar.gz" \
    "https://static.crates.io/crates/rquickjs-sys/rquickjs-sys-$VERSION.crate"
echo "$SHA256 *$work/crate.tar.gz" | sha256sum -c --quiet -
mkdir -p "$work/src" "$work/a/quickjs" "$work/a/src/bindings"
tar -xzf "$work/crate.tar.gz" -C "$work/src" --strip-components=1

# Only what the targets of this repository compile.
(
    cd "$work/src"
    cp build.rs Cargo.toml quickjs.bind.h "$work/a/"
    cp -r src/lib.rs src/inlines "$work/a/src/"
    for target in {x86_64,aarch64}-apple-darwin {x86_64,aarch64}-unknown-linux-gnu \
        x86_64-unknown-linux-musl x86_64-pc-windows-{gnu,msvc} \
        armv7-unknown-linux-gnueabihf; do
        cp "src/bindings/$target.rs" "$work/a/src/bindings/"
    done
    cp quickjs/LICENSE "$work/a/quickjs/"
    for file in builtin-array-fromasync.h builtin-iterator-zip{,-keyed}.h cutils.h \
        dtoa.{c,h} libregexp{,-opcode}.h libregexp.c libunicode{,-table}.h \
        libunicode.c list.h quickjs{,-atom,-c-atomics,-opcode}.h quickjs.c; do
        cp "quickjs/$file" "$work/a/quickjs/"
    done
)
find "$work/a" -type f -exec sed -i 's/\r$//' {} + -exec chmod 644 {} +

if [ "${1:-}" = --diff ]; then
    cp -r "$copy" "$work/b"
    (cd "$work" && diff -urN a b | sed -E 's/^(---|\+\+\+) ([^\t]*)\t.*/\1 \2/; /^diff /d') \
        >"$patch" || true
    exit
fi

cp -r "$work/a" "$work/b"
patch -s -p1 -d "$work/b" <"$patch"
if [ "${1:-}" = --check ]; then
    diff -r "$work/b" "$copy"
    echo "$copy is rquickjs-sys $VERSION with $patch"
else
    rm -rf "$copy"
    cp -r "$work/b" "$copy"
fi
