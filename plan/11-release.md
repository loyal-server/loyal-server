# 11: Release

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
