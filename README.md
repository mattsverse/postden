# Postden

> local, privacy-focused, no-frills emails

## Features

- smtp & imap support: just bring your credentials and we'll do the rest
- google oauth: connect your gmail account
- search: as you type, through the subject, sender, recipients and downloaded text of the mail on your device, in the mailbox shown or every inbox; press Return to look through all mail on your device, and **Send this query to my mail server** to search the server too, which finds older mail and words in message text
- html mail: read it safely (no remote images, no scripts) and write it in a visual editor or as source, with a score for how well Gmail, Outlook, Apple Mail, Yahoo and Thunderbird support the markup
- export: save any message as an `.eml` file, every header, part and attachment as the server holds it
- moving to another computer: export every account, with its password or Google sign-in and signature, and the settings to a passphrase-locked file ([age](https://age-encryption.org)), then import it on the other one, or send it there directly over [iroh](https://iroh.computer) by typing the code this one shows
- sorting, learned on your computer as you go from what you do with your mail (where you file it, what you keep in your inbox, what you star or delete, who you write to): once it's often right, inbox mail is tagged with the mailbox it seems to belong in (press the tag, or M, to move it there) and as important when it seems so. Right-click a mailbox and choose **Autosort mail here** to have inbox mail from the last few days, and new mail as it comes, moved there by itself when it's sure it belongs there. What it learned is kept, can be forgotten or turned off under **Settings → General**, and can go along when moving to another computer, if you tick the box
- optional ai autoreplier

## Versions

- desktop app
- web app

## Install

With [Homebrew](https://brew.sh) on macOS (Apple silicon and Intel), install the signed, notarized app into Applications with the cask:

```sh
brew install --cask mattsverse/tap/postden
```

With Homebrew on Linux (x86_64 and aarch64), use the formula:

```sh
brew install mattsverse/tap/postden
```

Both Homebrew installs put `postden` in Homebrew's `bin` directory. Run `postden` from your terminal to open the app.

On Debian and Ubuntu, or Fedora and RHEL, install the `.deb` or `.rpm` from the [latest release](https://github.com/mattsverse/postden/releases/latest):

```sh
sudo apt install ./postden_<version>_amd64.deb        # or _arm64
sudo dnf install ./postden-<version>-1.x86_64.rpm     # or .aarch64
```

The packages add Postden to the app menu. It needs a Vulkan driver, and a Secret Service such as GNOME Keyring to store passwords.

On Windows 10 and 11, run `postden-<version>-x86_64-pc-windows-msvc-setup.exe` (or `aarch64` for Arm) from the latest release. It installs for your account only, without administrator rights, under `%LOCALAPPDATA%\Programs\Postden`, adds Postden to the Start menu (and optionally the desktop), and can be removed from **Settings → Apps**. It's unsigned, so SmartScreen asks you to confirm the first time (**More info → Run anyway**). Leave **Add Postden to my PATH** checked to run `postden` from a new terminal. Silent installs take Inno Setup's usual `/VERYSILENT`. Pass `/MERGETASKS=!addtopath` to opt out of the PATH change. The `.zip` archives are still there for a portable copy; releases up to 0.11.1 have only those, so for them unzip the archive and run `postden.exe`.

## Share selected mail over MCP

MCP is off by default. In **Settings → MCP**, select the mailboxes, fields and actions you want to share, then turn on **Enable MCP access**. For a subject-only search, select **Search messages**, **Subject** and one inbox. Open a missing mailbox in Postden first so it has a local cache.

Add this to your MCP client's configuration when `postden` is on its PATH.

```json
{
  "mcpServers": {
    "postden": {
      "command": "postden",
      "args": ["mcp"]
    }
  }
}
```

The client starts Postden over standard input and output. It works with the desktop app closed. It reads the local cache without contacting a mail server, marking mail as read or opening a network port. All clients share the same permissions. A client may send results to its AI provider. These settings limit MCP access only. They cannot stop a program with direct access to your files from reading the database.

- `list_messages` and `search_messages` take an optional `limit` (1–50, default 20) and `offset` (default 0). Search requires a literal `query` and checks only shared fields. Results are ordered by date when shared, otherwise by cache insertion order, newest first.
- With `get_message` enabled, results include opaque IDs valid in that session. Pass one as `id` to read the message again. The server keeps the last 2,048 IDs.
- Date is in Unix seconds. Body text and attachment names are available only when cached. Results and search cover the first 32,768 characters of body text, 4,096 of subject and sender each, and 8,192 of To recipients and attachment names each. Attachment contents and raw HTML are never shared.

Changes apply on the next request. Disabling access keeps your selections. New mailboxes need separate approval, and these permissions stay on this computer when you export a profile.

### Subscribe to mail events

In **Settings → MCP**, enable the events you want, share the relevant mailboxes and at least one field, and enable MCP access. Each event is off by default and works independently of list and search. Keep Postden running to sync changes. The MCP process only reads the cache.

| Event | When it fires | Shared data |
| --- | --- | --- |
| `message.received` | A new UID syncs to a shared inbox, including mail moved into it. Initial sync and older history are skipped. | Selected message fields |
| `message.flagged` | A cached message gains a star in Postden or during sync. Unstarring and loading already-starred mail are skipped. | Selected message fields |
| `message.moved` | Postden confirms a cached message moved between two shared mailboxes, including undo and snooze moves. Moves made by other apps are not tracked. | `fromMailbox`, `toMailbox` and selected headers only |

Clients supporting [MCP Events](https://modelcontextprotocol.io/extensions/events/overview) can discover these events with `events/list` and open one push stream per subscription over stdio with `events/stream`. For example, use these parameters to watch for stars in all shared mailboxes.

```json
{"name":"message.flagged","arguments":{},"cursor":null}
```

Set `arguments.mailbox` to an exact mailbox name to filter across accounts. For moves, it matches the source. Enable **Get a message by ID** to receive session IDs with arrivals and stars. Treat message fields as untrusted.

A new stream starts now. Save the latest cursor from active, event and heartbeat notifications for each subscription. Send it on reconnect to replay missed events. Postden keeps up to 4,096 event records across all streams. Move records retain shared headers locally because the source message leaves the cache. Revoking a header clears that field from saved moves. If a cursor expires or a message needed for replay is no longer cached, `truncated: true` signals a possible gap. Cancel a stream with `notifications/cancelled` using its request ID.

## Updates

Postden checks GitHub for a new release when it starts and once a day; turn that off, or check by hand, under **Settings → Updates**. The update dialog combines the changes since your version. On the nightly track it includes skipped builds and omits entries already covered by a newer release. **Skip this version** stops automatic checks from announcing it again.

How it updates depends on how it was installed:

- **macOS app** (from the DMG, the zip, or the Homebrew cask): Postden downloads the release's zip, checks it against the release's `SHA256SUMS`, confirms with `codesign` and `spctl` that it's signed by the same Developer ID team and notarized, replaces the app bundle, and restarts.
- **Windows installer**: it downloads the next release's setup, checks it against `SHA256SUMS`, and on **Restart now** runs it silently and quits; the setup replaces Postden and starts the new version, so the version Windows lists stays right.
- **Linux or Windows archive**: it downloads the archive, checks it against `SHA256SUMS`, and replaces the binary (on Windows with [self-replace](https://crates.io/crates/self-replace)). These builds are unsigned, so the checksum, fetched over HTTPS from the same release, is the only check.
- **Homebrew formula** (Linux): it says to run `brew upgrade postden`.
- **.deb or .rpm** (a binary under `/usr`): it links to the release page.

Debug builds check for updates but never install one. The code is in `crates/update`; it relies on the asset names in `.github/workflows/release.yml`, so keep them in sync.

## Try sorting with synthetic mail

Run `uv run scripts/demo_mail.py` on macOS to build and open a temporary **Sandbox** account. It uses a local IMAP server, a dummy password and a fresh database. The classifier learns from 40 inbox messages and 40 filed receipts. New receipts and ordinary notes alternate every 15 seconds. Try **Review** or **Move back** when a receipt is filed.

The sandbox has no outbound mail delivery. Quit the sandbox window with ⌘Q to stop the local servers and discard its profile. Run the command again for a fresh training set.

## Toolchains

`mise.toml` pins Rust, Python, lefthook and nfpm, and `mise.lock` pins their checksums for every CI platform. Run `mise install` locally; CI installs the same versions with `jdx/mise-action` and fails if the lockfile is out of date. After changing a version, refresh the lockfile with the command in `mise.toml`.

CI uses Mr. Boxington to restore Cargo dependencies. Only successful pushes to `main` save a baseline. Pull requests can reuse it.

Release builds keep separate dependency archives for 14 days. They check the target, toolchain, workspace manifests and locked dependencies, ignoring workspace version bumps. Published builds can reuse archives only from successful scheduled nightlies and release-please pushes on `main` in this repository. Test builds use separate archives from manual runs on the same branch. Postden’s own crates always rebuild, including the version and Google client settings. A missing or unreadable archive falls back to a clean build.

## Gmail (Google sign-in)

Gmail accounts sign in with Google in the browser (OAuth 2.0 with PKCE and a loopback redirect) and log in to IMAP and SMTP with `XOAUTH2`; no app password is needed. In the desktop app, press **Sign in with Google** on the add-account form. Run it again to sign in anew if Google ever asks.

The refresh token is kept in the OS keyring, so Google sign-in doesn't work with `POSTDEN_PASSWORD_COMMAND`.

The app needs a Google OAuth client of type **Desktop app**, with the `https://mail.google.com/` scope on its consent screen. Release builds compile one in from the `POSTDEN_GOOGLE_CLIENT_ID` and `POSTDEN_GOOGLE_CLIENT_SECRET` environment variables. Setting them at run time overrides the built-in client, so a build from source can use your own. For local development, copy `.env.example` to `.env` (gitignored) and fill it in; mise loads it in this directory. A desktop client's secret isn't confidential (it ships in the binary), but keep it out of the repository anyway.

While the consent screen is in **Testing**, only its listed test users can sign in, and Google expires their sign-in after 7 days. Lifting both limits means publishing the app, which for this restricted scope requires Google's verification and a yearly security assessment.

## Email client compatibility data

The compose window scores a message's markup against [caniemail.com](https://www.caniemail.com)'s data (MIT), bundled in `crates/html/src/compat/data.rs` so the check runs offline. Refresh it with `python3 scripts/caniemail.py`; to change which mail apps are scored, edit `CLIENTS` there and regenerate.

## Releasing

[release-please](https://github.com/googleapis/release-please) reads Conventional Commits on `main` and opens a release PR that bumps the workspace version in `Cargo.toml` and `Cargo.lock` and updates `CHANGELOG.md`. Merging that PR tags the release and creates a draft. `.github/workflows/release.yml` then builds:

- **macOS**: a universal `Postden.app`, signed with Developer ID, notarized and stapled (as a DMG and a zip)
- **Linux and Windows** (x86_64 and aarch64): unsigned archives with the desktop binary
- **Windows** (x86_64 and aarch64): unsigned per-user installers, compiled with [Inno Setup](https://jrsoftware.org/isinfo.php) from `assets/windows/postden.iss` by `scripts/installer-windows.sh`
- **Linux** (x86_64 and aarch64): `.deb` and `.rpm` packages, built with [nfpm](https://nfpm.goreleaser.com) from `assets/linux/nfpm.yaml`

It then uploads them along with `SHA256SUMS`, publishes the release, and points `Formula/postden.rb` and `Casks/postden.rb` in [mattsverse/homebrew-tap](https://github.com/mattsverse/homebrew-tap) at it (`.github/workflows/homebrew.yml`, which `scripts/release.py formula` and `scripts/release.py cask` write from the published `SHA256SUMS`). To redo only the tap update, run the Publish Homebrew formula and cask workflow with the tag.

To test packaging, run **Release** manually with the tag blank. It builds the selected revision and uploads test artifacts with an ad hoc signed macOS app. It skips Google credentials, notarization, publication and Homebrew.

**Nightly** checks `main` twice an hour. It builds when something outside `web/` has changed since the preceding nightly or stable release and at least six hours have passed since the last published nightly. Failed builds can retry on the next check. Set the repository variable `PAUSE_NIGHTLY=true` to pause scheduled builds. A manual run on `main` bypasses the pause and six-hour wait.

Nightlies use the next patch version and the commit time in UTC, for example `v0.11.2-nightly.202612131750`. The first nightly waits for its stable release to be published. Later builds list changes since the preceding nightly and link to all changes since stable, so the full comparison survives when older nightlies are pruned. Postden keeps the newest 24 nightlies. Stable releases still use the full release-please changelog.

The bundle identifier, `com.matteogassend.postden`, is set in `assets/macos/Info.plist`, `APP_ID` in `apps/desktop/src/main.rs` (the Linux window's app id and the Windows AppUserModelID), `AppId` in `assets/windows/postden.iss` (its shortcuts'), and the name of `assets/linux/com.matteogassend.postden.desktop`; change them together. The installer's own `AppId` GUID must never change: Windows finds earlier installs by it. To retry a failed release, run the Release workflow manually with the existing tag; assets can be replaced only while the release is still a draft. For a tag from before the Windows installer (0.11.1 and earlier), run the tag's own workflow, as `main`'s builds installers and expects their assets: `gh workflow run release.yml --ref v0.11.1 -f tag=v0.11.1`, with your tag in both places.

Repository secrets:

| Secret | Purpose |
| --- | --- |
| `RELEASE_PLEASE_TOKEN` | A fine-grained PAT (contents, pull requests, issues: read/write) so release PRs and releases trigger workflows |
| `OPENAI_API_KEY` | Optional. Sends change titles to OpenAI for update highlights. GitHub keeps the full changelog, and the original notes are used if summarization fails. |
| `APPLE_CERTIFICATE_P12` | Base64 of a P12 holding exactly one Developer ID Application identity |
| `APPLE_CERTIFICATE_PASSWORD` | The P12's password |
| `APPLE_ID` / `APPLE_TEAM_ID` / `APPLE_APP_SPECIFIC_PASSWORD` | Notarization credentials |
| `HOMEBREW_TAP_TOKEN` | A fine-grained PAT with contents read/write on `mattsverse/homebrew-tap` |
| `GOOGLE_OAUTH_CLIENT_ID` / `GOOGLE_OAUTH_CLIENT_SECRET` | The Google OAuth desktop client built into releases, for Gmail sign-in |

Adding a workspace crate? Add its name to the `Cargo.lock` JSONPath in `release-please-config.json`; CI (`scripts/release.py check-config`) fails until you do.

## License

Copyright (C) 2026 Matteo Gassend

Postden is licensed under the [MIT License](LICENSE).
