#!/usr/bin/env bash
# Makes the files of a release. The release workflow runs it, and anyone can, to
# try a release on their own machine.
#
#   release/make.sh check TAG               the tag names this version, such as v0.1.0
#   release/make.sh runtimes TARGET OUT     the runtimes, built on the system of TARGET
#   release/make.sh notices OUT             the licenses of what the programs contain
#   release/make.sh sbom OUT                the dependencies of each program, as CycloneDX
#   release/make.sh cli TARGET OUT URL      the CLI, which downloads runtimes from URL,
#                                           packed with the runtimes of TARGET
#   release/make.sh notes TAG               release notes, from the commits since the tag before
#   release/make.sh sums OUT                SHA256SUMS of every file in OUT
#
# TARGET is linux-x64, linux-arm64 or macos-arm64. On Linux, run `runtimes` and
# `cli` in a manylinux_2_28 container, so that the programs need no more than
# glibc 2.28.
set -euo pipefail
cd "$(dirname "$0")/.."

# The tools that the release uses, at versions that were tried.
ABOUT=0.9.3
CYCLONEDX=0.5.10
# The newest glibc that Linux programs may need.
GLIBC=2.28

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)

fail() {
    echo "release/make.sh: $*" >&2
    exit 1
}

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}

# The system that this runs on, named as targets are.
own_target() {
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) echo linux-x64 ;;
        Linux-aarch64) echo linux-arm64 ;;
        Darwin-arm64) echo macos-arm64 ;;
        *) fail "releases are not built on $(uname -s) $(uname -m)" ;;
    esac
}

check_target() {
    case "$1" in
        linux-x64 | linux-arm64 | macos-arm64) ;;
        *) fail "use linux-x64, linux-arm64 or macos-arm64, not $1" ;;
    esac
    [ "$1" = "$(own_target)" ] || fail "$1 is built on its own system, not on $(own_target)"
}

# In a fresh container there is no Rust yet. rust-toolchain.toml names the version.
need_rust() {
    if ! command -v cargo >/dev/null; then
        [ -f "$HOME/.cargo/env" ] || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
            sh -s -- -y --profile minimal --default-toolchain none >&2
        # shellcheck disable=SC1091
        . "$HOME/.cargo/env"
    fi
}

need_tool() {
    local tool=$1 version=$2
    shift 2
    if ! "cargo-$tool" --version 2>/dev/null | grep -q " $version\$"; then
        cargo install --locked "cargo-$tool" --version "$version" "$@" >&2
    fi
}

# Linux programs must not need a newer glibc than the oldest supported system has.
check_glibc() {
    [ "$(uname -s)" = Linux ] || return 0
    local program=$1 newest
    newest=$(objdump -T "$program" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
    [ "$(printf '%s\n%s\n' "$newest" "$GLIBC" | sort -V | tail -1)" = "$GLIBC" ] ||
        fail "$program needs glibc $newest, more than $GLIBC"
    echo "$(basename "$program") needs glibc $newest at most" >&2
}

case "${1:-}" in
    check)
        [ "${2:-}" = "v$version" ] || fail "the tag ${2:-} is not v$version, the version in Cargo.toml"
        ;;
    runtimes)
        target=${2:?TARGET}
        out=${3:?OUT}
        check_target "$target"
        need_rust
        cargo build --release --locked -p loyal-server-runtime -p loyal-server-dev-runtime
        mkdir -p "$out/$target"
        for program in loyal-server-runtime loyal-server-dev-runtime; do
            check_glibc "target/release/$program"
            cp "target/release/$program" "$out/$target/"
        done
        # Without a name or time inside, so that the same program packs the same.
        gzip -9 -n -c target/release/loyal-server-runtime >"$out/loyal-server-runtime-$version-$target.gz"
        ;;
    notices)
        out=${2:?OUT}
        need_rust
        need_tool about "$ABOUT" --features cli
        mkdir -p "$out"
        cargo about generate -c release/about.toml release/about.hbs --workspace --locked \
            -o "$out/THIRD-PARTY-NOTICES.txt"
        printf '\n\n' >>"$out/THIRD-PARTY-NOTICES.txt"
        cat release/v8-notices.txt >>"$out/THIRD-PARTY-NOTICES.txt"
        ;;
    sbom)
        out=${2:?OUT}
        need_rust
        need_tool cyclonedx "$CYCLONEDX"
        mkdir -p "$out"
        # It writes one file next to each crate of the workspace. Only the programs' go out.
        cargo cyclonedx -f json --no-build-deps --spec-version 1.5
        for crate in cli:loyal-server runtime:loyal-server-runtime dev-runtime:loyal-server-dev-runtime; do
            mv "crates/${crate%%:*}/${crate##*:}.cdx.json" "$out/${crate##*:}-$version.cdx.json"
        done
        rm -f crates/*/*.cdx.json
        ;;
    cli)
        target=${2:?TARGET}
        out=${3:?OUT}
        url=${4:?URL}
        check_target "$target"
        for one in linux-x64 linux-arm64 macos-arm64; do
            [ -f "$out/loyal-server-runtime-$version-$one.gz" ] || fail "the runtime for $one is not in $out"
        done
        [ -f "$out/THIRD-PARTY-NOTICES.txt" ] || fail "make the notices first"
        need_rust
        (cd "$out" && sha256 loyal-server-runtime-*.gz) >"$out/runtime-sums"
        LOYAL_SERVER_RELEASE=$url LOYAL_SERVER_SUMS=$(cd "$out" && pwd)/runtime-sums \
            cargo build --release --locked -p loyal-server
        check_glibc target/release/loyal-server
        folder="loyal-server-$version-$target"
        stage=$(mktemp -d)
        mkdir "$stage/$folder"
        cp target/release/loyal-server "$out/$target/loyal-server-runtime" \
            "$out/$target/loyal-server-dev-runtime" LICENSE-MIT LICENSE-APACHE \
            "$out/THIRD-PARTY-NOTICES.txt" "$stage/$folder/"
        # Workflow artifacts lose the mode of files.
        chmod 755 "$stage/$folder/loyal-server"*
        tar -C "$stage" -czf "$out/$folder.tar.gz" "$folder"
        rm -rf "$stage" "$out/runtime-sums"
        ;;
    notes)
        tag=${2:?TAG}
        before=$(git describe --tags --abbrev=0 "$tag^" 2>/dev/null || true)
        echo "## loyal-server ${tag#v}"
        echo
        if [ -n "$before" ]; then
            echo "Changes since $before:"
            range="$before..$tag"
        else
            echo "The first release."
            range=$tag
        fi
        echo
        git log --no-merges --format='- %s' "$range"
        echo
        echo "Check the files with \`sha256sum -c SHA256SUMS\`, and their origin with"
        echo "\`gh attestation verify FILE --repo OWNER/REPO\`."
        ;;
    sums)
        out=${2:?OUT}
        sums=$(mktemp)
        (cd "$out" && find . -maxdepth 1 -type f ! -name SHA256SUMS | sed 's|^\./||' | sort |
            while read -r file; do sha256 "$file"; done) >"$sums"
        mv "$sums" "$out/SHA256SUMS"
        chmod 644 "$out/SHA256SUMS"
        ;;
    *)
        sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
        exit 2
        ;;
esac
