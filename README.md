# rune.recipes

Apps made with [Rune](https://github.com/anomalyco/rune), in one repo: their source, the site that
lists them at [rune.recipes](https://rune.recipes), and the pipeline that signs, notarizes and
publishes them.

| App | What it is | Source |
| --- | --- | --- |
| Howl | A small full-quality audio recorder with a waveform editor | [`apps/howl`](apps/howl) |
| Clip | A menu-bar screen recorder: record, trim, copy | [`apps/clip`](apps/clip) |
| Graft | A Git client in the shape of GitHub Desktop | [`apps/graft`](apps/graft) |
| Glam | Local control for amaran lights, with an agent CLI and MCP | [`apps/glam`](apps/glam) |
| Ronin | Programmable DJI Ronin-SC control with a timeline editor and agent CLI | [`apps/ronin`](apps/ronin) |

## Layout

- `recipes/<app>.toml`: one file per app. The site, the release pipeline and CI all read these.
- `apps/<app>/`: each app's source, a Cargo project of its own.
- `site/`: the rune.recipes site, a Rune app built for the browser with a plain HTML page under it.
- `release/`: build, sign, notarize, package and publish: `release/ship.sh <app>` does all of it.
- `.github/workflows/`: checks, releases and the site deploy.

## Adding an app

1. Put its source in `apps/<name>/` (a Cargo project of its own, with its `Cargo.lock`).
2. Add `recipes/<name>.toml`: name, slug, tagline, description, status, platforms and path, plus
   a `[macos]` table to make it releasable. For most apps three keys are enough:

   ```toml
   [macos]
   bundle_id = "dev.vogel.<name>"
   package = "<cargo package>"
   version_manifest = "Cargo.toml"
   ```

   The header of `release/mac.sh` lists the rest (icon, entitlements, usage strings, a custom
   bundle command).
3. Add the name to the matrix in `.github/workflows/check.yml`, then push. CI compiles it and the
   site lists it.

## Releasing

```sh
release/ship.sh <name>          # stable: build, sign, notarize, publish, refresh rune.recipes
release/ship.sh <name> dev      # the dev channel; the site is left alone
RELEASE_DRY_RUN=1 release/ship.sh <name>   # check everything and print the plan
```

`ship.sh` finds the notary key in `~/.config/rune.recipes/release.env` and the Cloudflare token in
the `cf` CLI's default profile, and refuses to run against any account but the one pinned in
`worker/wrangler.jsonc`. The same release runs in CI from the **Release** workflow (Actions, Run
workflow, pick the app and channel), with the certificate and keys held in the `release`
environment.

A published app is served from `https://rune.recipes/release/<name>/`: `desktop/<channel>.json`
is the manifest apps poll for updates, and `desktop/<channel>/macos-arm64-dmg` always redirects to
the current installer.