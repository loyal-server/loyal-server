#!/bin/sh
# Puts the built-in Preact in files/, from the npm registry: run it after changing
# a version or a hash here. The hashes are the registry's "integrity" values.
# Then write the list that a test compares with:
#   UPDATE_PREACT=1 cargo test -p app-build --test preact
set -eu
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# A package's built files are in folders named dist, which the repository ignores
# as build output, so they are put one level up.
fetch() { # name, version, integrity, files...
  name=$1 version=$2 integrity=$3
  shift 3
  file=${name##*/}-$version.tgz
  curl -sSfL -o "$work/$file" "https://registry.npmjs.org/$name/-/$file"
  got=sha512-$(openssl dgst -sha512 -binary "$work/$file" | openssl base64 -A)
  if [ "$got" != "$integrity" ]; then
    echo "$name $version has another hash than expected: $got" >&2
    exit 1
  fi
  mkdir -p "$work/$name"
  tar -xzf "$work/$file" -C "$work/$name" --strip-components=1
  for path; do
    kept=$(printf '%s' "$path" | sed 's|dist/||')
    mkdir -p "files/$name/$(dirname "$kept")"
    cp "$work/$name/$path" "files/$name/$kept"
  done
}

rm -rf files
fetch preact 11.3.0 sha512-wVrk8JgYg6prRFvdGssPI+ZDFNKc5sAlihtovQ/9ZiLYgqctQMGCzlXuPUeYuAO7WwjTPLhvsrD+xMrHZqdKfg== \
  LICENSE dist/preact.mjs hooks/dist/hooks.mjs jsx-runtime/dist/jsxRuntime.mjs \
  src/index.d.ts src/internal.d.ts src/jsx.d.ts src/dom.d.ts \
  hooks/src/index.d.ts hooks/src/internal.d.ts jsx-runtime/src/index.d.ts
fetch @preact/signals 2.12.0 sha512-7WhK67IFwHdzpKZftNpzRZWMXq27+sJoP7MtlepdZAMB6UW2U2hQc7mJ5RbtbJem5zzd5EM4+MA/S7Nmu8iQig== LICENSE dist/signals.mjs dist/signals.d.ts
fetch @preact/signals-core 1.15.0 sha512-iYhZ8rLdxFjzrBhQol4fKeSgYUJzjVEqeYeIJdT6EbcFSOpbMtA6org/SdJ2mBxVqvRJVdRD67SH+kKGpNTlMg== LICENSE dist/signals-core.mjs dist/signals-core.d.ts
