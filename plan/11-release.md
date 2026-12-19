# 11: Release

> **Design approved 2026-12-18.**

**Goal:** a public v1 that strangers can install, trust and get help with.

## Scope

- **Name:** choose a new one and check npm, crates.io, GitHub, domains and trademarks. Do this early, since renaming gets harder as the code grows.
- **License:** choose it before accepting outside contributions.
- **Pipelines:** signed runtime and CLI builds for each platform, checksums, a dependency list, and automated release notes.
- **Linux runtime:** built on a system with glibc 2.28, so that it runs on older distributions.
- **macOS notarization:** a second signing step after the app is attached, with the hardened runtime and the `allow-jit` entitlement. Decide whether app developers do this with their own Developer ID.
- **Runtime updates:** when V8 or our runtime has a security fix, every app must be rebuilt to get it. Define how fast we respond, how developers hear about it, and have the dashboard show when the runtime is out of date.
- **Deployment:** a systemd unit with `Delegate=yes`, which the per-worker memory limit needs, and a tested answer for Docker.
- **Security:** a written threat model, with the OAuth authorization server as a focus area, fuzzing of the host functions and parsers, an outside review, and a `SECURITY.md` with a private reporting route.
- **Compatibility:** which APIs are stable in v1, and how breaking changes are handled.
- **Docs:** quick start, endpoint reference, deployment guide, and an honest list of what is not supported.

## Who does what

Most of this phase can be built and tested on this machine and the Linux VM. These parts need the project's owner, and the steps stop for them:

| Needs the owner | Why |
|---|---|
| Choosing the name | It is the project's identity. Claude checks candidates on npm, crates.io, GitHub and DNS; trademarks need a person |
| Choosing the license | A legal choice |
| An Apple Developer ID | Notarizing needs the owner's Apple account |
| Publishing the repository, and its first release | Outward-facing, and hard to take back |
| An outside security review | Someone independent, chosen and paid by the owner |
| The private address for security reports | Only the owner can say where reports go |
| The manual pass on a clean Mac, and with Claude | Needs a machine and accounts that Claude does not use |

## Main choices

1. **The name is chosen first, and changed everywhere at once**: crates, the CLI and runtime programs, the npm types package, environment variables such as `LOYAL_SERVER_RUNTIMES`, cookies and docs. Nothing public uses `loyal-server` before that.
2. **License: MIT OR Apache-2.0**, as most Rust projects do. Both are permissive and well understood; Apache-2.0 adds a patent grant. Contributions are accepted under the same terms, without a CLA.
3. **Releases are built by GitHub Actions from a tag**, and only from there. Each release has the CLI and runtimes for Linux x64 and arm64 and macOS arm64, a `SHA256SUMS` file, a CycloneDX list of dependencies, GitHub's build attestations, and notes made from the commits since the last tag. The CLI has the checksums of its own version's runtimes built in, downloads them when first needed, as phase 03 planned, and refuses anything else. macOS x64 is left out of v1, since `libsui` handles it differently and nobody has tested it.
4. **Linux builds run in a `manylinux_2_28` container**, which has glibc 2.28 like the Rocky Linux 8 of spike E, on x64 and arm64 machines of GitHub's own. A test runs the result on the oldest and newest supported systems.
5. **Only our own CLI and development runtime are notarized**, with the project's Developer ID. macOS is for development (decision 31), and a program that `build` makes on the developer's own Mac is not downloaded, so Gatekeeper does not check it. The production runtime for macOS is signed ad hoc, as now. If developers want to hand out macOS programs, a later version can notarize with their own ID.
6. **A security fix in V8 or the runtime gets a release within 7 days, or 2 days if it is exploited.** It is announced in a GitHub security advisory and the release notes. `check` and `build` warn when a newer runtime fixes a known problem, from a small advisory file published with every release. The dashboard's overview shows the runtime's version and age, and once a day the server reads the same file, so operators see "This runtime has a known security problem. Rebuild with version X". `UPDATE_CHECK=off` turns that off. Nothing about the app or its users is sent, only a `GET` of the file.
7. **Deployment is a systemd unit that the program prints**, `my-app systemd`, with `Delegate=yes`, a user of its own, the data folder and the hardening that systemd offers. For Docker, a tested Dockerfile on a distroless image. If the sandbox or memory limit does not work inside Docker by default, the docs say which settings it needs, and the program says so at startup, as it does now when they are missing.
8. **Security work has four parts**: a threat model in the docs, with the OAuth server, the worker messages and the admin listener as focus areas; `cargo-fuzz` targets for the bundle and executable readers, worker messages, schemas and validation, SQL checks, OAuth forms and agents' documents, run nightly in CI and for an hour before each release; an outside review of the OAuth server, sandbox and worker boundary before v1, whose findings are fixed or listed; and a `SECURITY.md` that names the private route and the supported versions.
9. **What is stable in v1** is what app code and operators touch: `app.config.ts`, `defineEndpoint` and the rest of the `loyal-server` module, the test API, CLI commands and their output where scripts read it, environment variables, the program's commands, HTTP paths of the server's own pages, and the data folder. Those follow semantic versioning. A data folder is always upgraded in place by a newer version, and never read by an older one. Something is deprecated for at least one minor version, with a warning from `check`, before a major version removes it. The dashboard's JSON API, the log formats for people, and the bundle format are internal.
10. **Docs are Markdown in the repository**, read on GitHub: a quick start, guides for endpoints, data, users, agents, operating and deploying, a reference made from the module's types where possible, the threat model, and "What is not supported". A docs site can come later. Every command and code sample in the quick start and deployment guide is run by a test, so that they stay true.

## Steps

Each step ends with tests on macOS and Linux, as before.

1. **Name and license.** The owner picks candidates; Claude checks them on npm, crates.io, GitHub and DNS; the owner checks trademarks and decides. Then the rename, `LICENSE-MIT`, `LICENSE-APACHE` and package metadata. *Built:* the owner chose `loyal-server`, after `static-mcp` came too close to an existing project, StaticMCP. `loyal-server` was free on npm, crates.io and GitHub, and its `.dev`, `.com` and `.io` domains had no name servers; a registrar and a trademark search are still the owner's. Everything is renamed: the crates and programs `loyal-server`, `loyal-server-runtime` and `loyal-server-dev-runtime`, the module that apps import, `LOYAL_SERVER_RUNTIMES`, the project's `.loyal-server` folder and the executable's section. The spikes and the original notes keep the old name. The license is MIT OR Apache-2.0, copyright Rob Higgins, in `LICENSE-MIT`, `LICENSE-APACHE` and every crate's metadata. No dependency's license conflicts with it; the MPL-2.0 crates of Lightning CSS need a notices file in releases, which step 2 makes.
2. **Release builds.** The release workflow, `manylinux_2_28` builds, checksums, the dependency list, release notes, and the CLI downloading and checking runtimes. Tried here with a local tag and a pretend release folder; the first real run needs the repository on GitHub. *Built:* `release/make.sh` makes each part, and `.github/workflows/release.yml` runs it on a `v*` tag: the runtimes of each target, Linux ones in `manylinux_2_28` containers; the notices and the SBOMs; the CLI of each target, packed with its runtimes, both licenses and the notices; then `SHA256SUMS`, notes from the commits since the tag before, build attestations, and a draft release. Actions are pinned by commit. A release CLI has the address of its release and the checksum of each runtime built in (`crates/cli/build.rs`), downloads the runtime of another target once, and keeps nothing that fails its checksum. Other builds download nothing and say how to get runtimes. The v8 crate ships no license files, so `release/v8-notices.txt` has V8's and those of what V8 contains, and a test checks that it names the v8 crate in `Cargo.lock`. Tried here: the macOS runtimes and CLI, the linux-arm64 ones in the `manylinux_2_28` container (glibc 2.28 at most), a Mac CLI built against a pretend release on `127.0.0.1` that downloaded the linux-arm64 runtime once, refused a changed one, and built an app that runs on Linux; notes in a clone with pretend tags, and checksums. Not tried: linux-x64, which needs an x64 machine, and the workflow itself, which needs the repository on GitHub.
3. **Signing.** Notarizing the CLI and development runtime with `allow-jit`, ready for the owner's Developer ID, and checked with an ad-hoc identity until then. *Built:* `release/make.sh sign` signs with the hardened runtime, and `notarize` sends the programs to Apple with `notarytool` and fails unless they are accepted. On macOS, `cli` does both to the CLI and the development runtime before packing them; without a Developer ID it signs ad hoc, and the release notes say the programs are not notarized. Only the development runtime has an entitlement, `allow-jit` in `release/entitlements.plist`: without it V8 cannot reserve memory for code and the app does not load, which a test checks with a copy signed as releases are. The production runtime is not signed here, since attaching an app signs it again. The workflow imports the owner's certificate into a keychain of its own from secrets, and deletes it afterwards. Tried here, signed ad hoc: the packed CLI built the example, ran its tests and `dev`. Not tried: a Developer ID and notarization, which need the owner's Apple account and the five secrets the workflow names.
4. **Updates.** The advisory file, the warnings of `check` and `build`, the dashboard's notice and `UPDATE_CHECK`. *Built:* `release/advisories.json` names the newest version and each known problem, with the version that brought it and the one that fixed it. Every release publishes it, and `make.sh check` refuses a tag whose version it does not name as latest. Release builds have the address of the newest release's copy built in, `releases/latest/download/advisories.json`, and the day of their release. `loyal-server check` and `build` warn of problems in their own version and name newer versions; they read the file at most once a day and say nothing when offline. The app's `check` adds a WARN line, which does not fail it. The server reads the file when it starts and then daily, logs a warning, and the dashboard's overview shows the runtime's release day and age, and the problems with what fixes them, to admins only. Only `https` links from the file are shown as links. `UPDATE_CHECK=off` stops all of it, in the CLI and the server. Nothing but a `GET` of the file is sent, which a test checks, and the server may follow GitHub's redirect only to its two file hosts. The new crate `app-updates` holds what both read. Tried here with programs built against a pretend advisory file: the warnings of `check`, `build`, the app's `check` and the server's log, and the overview, which passed the axe checks in both themes. Not tried: GitHub's real redirect, until the first release; the list of operator settings, where `UPDATE_CHECK` belongs, comes with the docs in step 7.
5. **Deployment.** `my-app systemd`, tested in the Linux VM with the memory limit, and the Dockerfile, tested with Docker there. *Built:* `my-app systemd` prints a unit that runs the program where it is, with how to install it in comments. It runs as a user of its own, keeps data in `/var/lib/NAME` and values in `/etc/NAME/env`, and sets `--worker-memory 512` with `Delegate=yes`; an idle worker uses about 31 MB. Its hardening scores 1.6 in `systemd-analyze security`: no capabilities, a read-only system, no home folders, `ProcSubset=pid`, and a system call filter of `@system-service` and `@sandbox`, which workers need to lock themselves down. It leaves out what the server cannot have: `MemoryDenyWriteExecute`, since V8 writes machine code, and `ProtectControlGroups`, since workers' cgroups are made there. The name comes from the app's, as Linux allows user names, and the program says when it sits where services cannot run it, such as a home folder. New projects get a `Dockerfile` and `.dockerignore`, and so does the example: a `distroless/cc-debian12:nonroot` image with only the program, picked from `dist/` for the image's system, and the data in a volume. Tried in the VM: the printed install steps as they are, with the example and with an app that uses too much memory. V8's own limits stop it first; with the limit at 48 MB the kernel stopped the worker, the server replaced it and said why, and later calls were answered. In Docker 29 the sandbox works with the default seccomp profile, and the data stays in the volume. `--worker-memory` cannot work in a container, and says to use `docker run --memory` instead. Not tried: x64, and older Docker, whose seccomp profile may not allow Landlock; workers then do not start, and say why.
6. **Security.** The threat model, fuzz targets and their runs, and `SECURITY.md` with a place for the owner's route. The outside review starts when the owner has chosen someone.
7. **Compatibility and docs.** The stability policy, the guides, the reference, and tests that run the quick start and deployment guide.
8. **The manual pass.** On a clean Linux VM per supported system, following only the docs; then on a clean Mac and with Claude, by the owner.

## Manual test pass

On a clean machine per platform, following only the docs:

1. Install, create an app, and run it in dev.
2. Build, deploy to staging, and promote to production.
3. Upgrade with a migration, then roll back.
4. Restore from a snapshot.
5. Use every sign-in method.
6. As an app user, connect an agent, change its access and disconnect it.

## Done when

- The manual pass succeeds on every supported platform.
- Findings from the security review are fixed or documented.
- Someone who has not worked on the project can deploy an app using only the docs.
