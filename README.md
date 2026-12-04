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
- `release/`: build, sign, notarize, package and publish, one command per app.
- `.github/workflows/`: checks, releases and the site deploy.

## Adding an app

1. Put its source in `apps/<name>/`.
2. Add `recipes/<name>.toml`.
3. Push. CI checks it, the site lists it, and `release/` can ship it.