# Making a release

Releases are made only by the [release workflow](../.github/workflows/release.yml),
on a tag such as `v0.1.0`. It builds on GitHub's machines, runs every fuzz target
for an hour, and leaves a draft release for the owner to check and publish.
[`make.sh`](make.sh) does the work of each step, and runs the same way on your
own machine.

## Once, before the first release

1. **Create the repository** on GitHub and push `main` to it.
2. **Name it in the files.** Docs, templates and `Cargo.toml` hold a placeholder
   for the repository's place. Replace it, and commit:

       release/make.sh repository ACCOUNT/NAME

   `make.sh check` refuses to release while any file still has the placeholder.
3. **Set up the repository**, in its Settings:
   - *General*: turn on **Discussions**. The issue templates send questions
     there.
   - *Advanced Security*: turn on **Private vulnerability reporting**.
     [SECURITY.md](../SECURITY.md) and the issue templates send reports there.
   - *Actions*, *General*: allow actions, and leave the workflow token
     read-only. The release job asks for write access itself.
   - *Branches*: protect `main`, and require the **Test** workflow to pass.
4. **Add the signing secrets**, in *Secrets and variables*, *Actions*, so that
   the macOS programs are signed with your Developer ID and notarized. Without
   them the release still builds, signed ad hoc, its notes say so, and macOS
   warns users who open it.

   | Secret | What it is |
   |---|---|
   | `MACOS_CERTIFICATE` | A Developer ID Application certificate and its key, exported as `.p12`, then base64 |
   | `MACOS_CERTIFICATE_PASSWORD` | The password of the `.p12` |
   | `APPLE_API_KEY` | An App Store Connect API key, the text of its `.p8` file, with the Developer role |
   | `APPLE_API_KEY_ID` | Its key ID |
   | `APPLE_API_ISSUER` | Its issuer ID |

   Once the certificate is set, the other four must be too, or the macOS job
   fails.

5. **Check that the nightly fuzz workflow passes.** Run it once from *Actions*,
   *Fuzz*, *Run workflow*. A release waits for an hour of it, and fails on what
   it finds.
6. **Have the code reviewed.** Before 1.0, an outside review covers the OAuth
   server, the sandbox and the worker boundary. Its brief is
   [review.md](review.md).

## Each release

1. **Set the version** in `Cargo.toml`'s `[workspace.package]`, and as `latest`
   in [`advisories.json`](advisories.json). Add any advisory for older
   versions there too.
2. **Try it** on your own machine. It fails if anything above is not done:

       release/make.sh check v0.1.0
       make ci

3. **Commit, tag and push** the tag. The workflow starts on its own:

       git tag v0.1.0
       git push origin v0.1.0

   It takes about an hour, most of it fuzzing.

## Check the draft before publishing it

On the repository's **Releases** page, the draft should have:

- `loyal-server-VERSION-TARGET.tar.gz` for `linux-x64`, `linux-arm64` and
  `macos-arm64`: the CLI, with the runtimes for its own system.
- `loyal-server-runtime-VERSION-TARGET.gz` for each target, which the CLI
  downloads to build an app for another system.
- `THIRD-PARTY-NOTICES.txt`, the SBOMs (`*.cdx.json`), `advisories.json` and
  `SHA256SUMS`.
- Notes listing the commits since the last tag.

Then download it and check:

    sha256sum -c SHA256SUMS
    gh attestation verify loyal-server-0.1.0-macos-arm64.tar.gz --repo ACCOUNT/NAME

On a Mac, `spctl -a -vv` on the unpacked `loyal-server` should say it was
notarized, from a Developer ID. Follow the [quick start](../docs/quick-start.md)
with the downloaded CLI on a machine that never built loyal-server.

**Publish** the release when all of this holds. Programs of every version read
`advisories.json` from the newest published release, and the CLI downloads
other systems' runtimes from it, so both work only once it is published.

If something is wrong, delete the draft and the tag, fix it, and tag again.
Never move or reuse the tag of a published release: make a new version.
