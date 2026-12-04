# Releasing Clip

Run these commands from the repository root. Choose `stable` or `dev` for
`<channel>`; Clip polls the channel it was built for.

1. Set the version in `apps/clip/Cargo.toml`. A stable release needs
   `docs/releases/<version>.md` inside `apps/clip/`.
2. Build, sign, and notarize: `release/mac.sh clip <channel>`.
3. Publish that build: `release/publish.sh clip <channel>`.

- Update feeds: [stable](https://rune.recipes/release/clip/desktop/stable.json) and
  [dev](https://rune.recipes/release/clip/desktop/dev.json).
- Current installer: `https://rune.recipes/release/clip/desktop/<channel>/macos-arm64-dmg`.
- Channel index: <https://rune.recipes/release/clip/index.json>.
