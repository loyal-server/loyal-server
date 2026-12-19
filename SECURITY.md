# Security

## Reporting a problem

Please report security problems privately, not in a public issue:

- **GitHub:** open the repository's **Security** tab and choose **Report a
  vulnerability**. Only the maintainers see the report.

Say what the problem is, how to reproduce it, and which version you used
(`loyal-server --version`, or `my-app --version` for a built app). You will get
an answer within 3 working days.

## What happens next

1. We confirm the problem, and agree with you on what it affects.
2. We fix it within **7 days**, or within **2 days** if it is being exploited.
   A fix in V8 gets the same times, from when V8 publishes it.
3. The fix is released, with a GitHub security advisory and a line in the
   release notes. The advisory file of the release names the versions it
   affects, so `loyal-server check` and `build`, each app's `check`, its log
   and its admin dashboard warn everyone who runs one of them.
4. You are credited in the advisory, unless you would rather not be.

Every app must be rebuilt with the fixed version: an app carries its runtime.
Operators who turned the warnings off with `UPDATE_CHECK=off` should follow the
repository's releases.

## Supported versions

Until version 1.0, only the newest release gets fixes. From 1.0 on, the newest
minor version of each supported major version does, and a major version is
supported for a year after the next one comes out.

## What is in scope

What the server must protect, and from whom, is in the
[threat model](docs/threat-model.md). Problems with the most weight are:

- App code, or an npm package in it, getting out of its worker: reading files,
  reaching the network or hosts the app did not allow, reading tables its
  endpoint did not declare, or getting secrets it was not given.
- Getting into accounts, sessions, tokens or agents' grants that are not yours,
  or doing more with them than they allow.
- The OAuth server for agents sending a code or token anywhere it should not.
- Getting into the admin dashboard or the admin MCP, or doing more there than
  the role allows.
- Programs from a release that are not what its source and workflow built.

Not in scope: anything that needs control of the developer's code or the
machine the app runs on, denial of service by sheer volume, and bugs in an
app's own endpoints.

## Checking releases

Each release has `SHA256SUMS` and build attestations:

    sha256sum -c SHA256SUMS
    gh attestation verify FILE --repo loyal-server/loyal-server

## Fuzzing

The fuzz targets in [fuzz/](fuzz) run every night and for an hour before each
release. To run them yourself, with the nightly compiler that
`fuzz/rust-toolchain.toml` names and `cargo install cargo-fuzz`:

    fuzz/run.sh 60            # each target for a minute
    fuzz/run.sh 600 sql       # one target for ten minutes
