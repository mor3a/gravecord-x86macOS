# Intel macOS updates

## Installing and checking

Download the latest DMG listed in the [Nightly release](https://github.com/mor3a/gravecord-x86macOS/releases/tag/nightly).
Quit Gravecord and replace the copy in Applications. Launch it from Applications. Older builds, including
Actions run 13, do not have a macOS updater and need this one manual install.

Packaged builds use Sparkle 2. Open **Gravecord → Check for Updates…** or the Updates page in Settings.
Nightly checks every 10 minutes while running and idle. Stable checks hourly. Sleeping Macs and an active
update dialog can delay a check. Sparkle offers newer builds and handles installation and relaunch.
If the selected channel has no release yet, wait for publication or switch back to Nightly.
Switching to a lower build number requires manual installation.

The app is ad-hoc signed. Sparkle verifies the feed and the full DMG with the port's Ed25519 update key.
This does not provide Apple Developer ID signing or notarization. The feed and package requests go to
GitHub and its release download servers. Gravecord does not send Discord credentials with these requests.

## Maintaining the fork

- **Sync upstream Gravecord** polls LoreanXavier/gravecord main every 10 minutes, subject to GitHub scheduling.
  A normal merge preserves the port's history and retains this fork's workflow files. Conflicts stop the sync.
  Resolve them locally on main, keep the fork's workflows, test the result, and push the merge normally.
- A merge pushed by the sync job explicitly dispatches **Build macOS x86_64**. Direct main pushes also build
  Nightly. Only a successful package and verification can be signed and published. A failed build leaves
  the previous published feed in place. Retry a failed dispatch using **Run workflow** on main.
- Nightly uses a rolling prerelease named `nightly`. To publish Stable, push a tag matching the version in
  `app/Cargo.toml`, for example `v0.6.0`, from a tested commit on main. The macOS build number is the
  workflow run number plus the attempt. Keep this workflow's numbering monotonic across releases.
- The signing job runs separately from compilation. GitHub Actions uses variable `SPARKLE_ED_PUBLIC_KEY`
  and secret `SPARKLE_ED_PRIVATE_KEY`. Keep a secure backup of this key. Replacing the public key without
  a transition signed by the old key will strand installed copies.
- The scheduled workflow automatically trusts upstream source changes. Disable the sync workflow to pause
  integrations. Review changes to release tooling before merging any workflow updates manually.
