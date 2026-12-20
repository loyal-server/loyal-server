#!/usr/bin/env bash
# Makes the files of a release. The release workflow runs it, and anyone can, to
# try a release on their own machine.
#
#   release/make.sh repository ACCOUNT/NAME  the repository's place on GitHub, in every
#                                           file that names it; once, before the first tag
#   release/make.sh check TAG               the tag names this version, such as v0.1.0,
#                                           and no file still waits for the repository
#   release/make.sh runtimes TARGET OUT     the runtimes, built on the system of TARGET
#   release/make.sh notices OUT             the licenses of what the programs contain
#   release/make.sh sbom OUT                the dependencies of each program, as CycloneDX
#   release/make.sh cli TARGET OUT URL      the CLI, which downloads runtimes from URL,
#                                           packed with the runtimes of TARGET
#   release/make.sh notes TAG               release notes, from the commits since the tag before
#   release/make.sh advisories OUT          the advisory file, which programs of all
#                                           versions read from the newest release
#   release/make.sh sums OUT                SHA256SUMS of every file in OUT
#   release/make.sh sign FILE...            sign macOS programs, with the hardened runtime
#   release/make.sh notarize FILE...        have Apple notarize signed macOS programs
#
# TARGET is linux-x64, linux-arm64 or macos-arm64. On Linux, run `runtimes` and
# `cli` in a manylinux_2_28 container, so that the programs need no more than
# glibc 2.28. Paths are from the top of the repository.
#
# Programs built with LOYAL_SERVER_ADVISORIES, the address of the newest
# release's advisory file, warn of known problems in their own version, and show
# LOYAL_SERVER_RELEASED, the day of the release.
#
# On macOS, `cli` signs the CLI and the development runtime with the identity in
# MACOS_IDENTITY, a Developer ID Application certificate in the keychain, and has
# them notarized with the App Store Connect API key at APPLE_API_KEY, whose ID is
# APPLE_API_KEY_ID and issuer APPLE_API_ISSUER. Without them, it signs ad hoc,
# which macOS accepts for programs that were not downloaded.
set -euo pipefail
cd "$(dirname "$0")/.."

# The tools that the release uses, at versions that were tried.
ABOUT=0.9.3
CYCLONEDX=0.5.10
# The targets whose runtimes releases have. The CLI is for macOS only, for now.
RELEASED="macos-arm64 linux-x64"
# The newest glibc that Linux programs may need.
GLIBC=2.28
# Where the project is on GitHub. `repository` fills it in.
REPOSITORY=loyal-server/loyal-server
# What `repository` replaces, in pieces so that it does not replace itself here.
PLACEHOLDER="OWNER""/""REPO"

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

# The development runtime runs V8, which needs to write machine code, so it alone
# has an entitlement. The production runtime is signed again when an app is
# attached, so it is not signed here.
sign() {
    [ "$(uname -s)" = Darwin ] || fail "only macOS programs are signed"
    local identity=${MACOS_IDENTITY:--} program flags
    for program in "$@"; do
        flags=(--force --options runtime --sign "$identity")
        [ "$identity" = - ] || flags+=(--timestamp)
        case "$(basename "$program")" in
            loyal-server-dev-runtime) flags+=(--entitlements release/entitlements.plist) ;;
        esac
        codesign "${flags[@]}" "$program" >&2
        codesign --verify --strict "$program"
    done
}

# Programs that are not in an app bundle cannot carry the ticket, so macOS asks
# Apple for it when one is first opened.
notarize() {
    : "${APPLE_API_KEY:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_ISSUER:?}"
    local folder result status id
    folder=$(mktemp -d)
    mkdir "$folder/programs"
    cp "$@" "$folder/programs/"
    ditto -c -k "$folder/programs" "$folder/programs.zip"
    result=$(xcrun notarytool submit "$folder/programs.zip" --key "$APPLE_API_KEY" \
        --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER" --wait --output-format json)
    rm -rf "$folder"
    read -r status id < <(echo "$result" |
        python3 -I -c 'import json, sys; r = json.load(sys.stdin); print(r["status"], r["id"])')
    if [ "$status" != Accepted ]; then
        xcrun notarytool log "$id" --key "$APPLE_API_KEY" --key-id "$APPLE_API_KEY_ID" \
            --issuer "$APPLE_API_ISSUER" >&2 || true
        fail "Apple did not notarize the programs: $status"
    fi
    echo "Notarized: $*" >&2
}

case "${1:-}" in
    repository)
        name=${2:?ACCOUNT/NAME}
        [[ $name =~ ^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$ ]] || fail "$name is not like ACCOUNT/NAME"
        files=$(git grep -l -F "$PLACEHOLDER" -- . ':!plan' || true)
        [ -n "$files" ] || fail "no file names $PLACEHOLDER any more"
        for file in $files; do
            FROM=$PLACEHOLDER TO=$name perl -pi -e 's/\Q$ENV{FROM}\E/$ENV{TO}/g' "$file"
            echo "$file"
        done
        ;;
    check)
        [ "${2:-}" = "v$version" ] || fail "the tag ${2:-} is not v$version, the version in Cargo.toml"
        waiting=$(git grep -l -F "$PLACEHOLDER" -- . ':!plan' || true)
        [ -z "$waiting" ] || fail "these files still name $PLACEHOLDER: $(echo $waiting). Run release/make.sh repository ACCOUNT/NAME"
        grep -q "^  \"latest\": \"$version\",\$" release/advisories.json ||
            fail "release/advisories.json must name $version as latest"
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
        # What is built into apps' pages.
        for package in preact @preact/signals @preact/signals-core; do
            printf '\n\n%s, built into the pages of apps that use it\n\n' "$package" >>"$out/THIRD-PARTY-NOTICES.txt"
            cat "crates/build/preact/files/$package/LICENSE" >>"$out/THIRD-PARTY-NOTICES.txt"
        done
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
        for one in $RELEASED; do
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
        if [ "$target" = macos-arm64 ]; then
            sign "$stage/$folder/loyal-server" "$stage/$folder/loyal-server-dev-runtime"
            if [ -n "${MACOS_IDENTITY:-}" ]; then
                notarize "$stage/$folder/loyal-server" "$stage/$folder/loyal-server-dev-runtime"
            else
                echo "Signed ad hoc and not notarized: there is no MACOS_IDENTITY" >&2
            fi
        fi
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
        echo "\`gh attestation verify FILE --repo $REPOSITORY\`."
        if [ "${MACOS_NOTARIZED:-no}" != yes ]; then
            echo
            echo "The macOS programs of this release are not notarized. macOS refuses to open"
            echo "them once downloaded, until you run \`xattr -d com.apple.quarantine\` on them."
        fi
        ;;
    sign)
        shift
        [ $# -gt 0 ] || fail "name the programs to sign"
        sign "$@"
        ;;
    notarize)
        shift
        [ $# -gt 0 ] || fail "name the programs to notarize"
        notarize "$@"
        ;;
    advisories)
        out=${2:?OUT}
        mkdir -p "$out"
        cp release/advisories.json "$out/"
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
        sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'
        exit 2
        ;;
esac
