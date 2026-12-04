# Ronin-SC controller for macOS

Control a DJI Ronin-SC gimbal over Bluetooth LE from a Mac: a Rune desktop app for building and
playing keyframe programs, and `roninctl`, a CLI for terminals and agents. Both run on one Rust
core and read the same program JSON.

![The Ronin app](docs/ronin.png)

| Crate | What it is |
| --- | --- |
| `crates/ronin-core` | DUML v1 framing, the Ronin-SC commands, the program format, the BLE link (btleplug/CoreBluetooth), the player |
| `apps/roninctl` | The CLI |
| `apps/ronin-app` | The Rune app (`ronin`) |

## Build

```sh
cargo build -p roninctl -p ronin-app     # target/debug/roninctl, target/debug/ronin
scripts/bundle-macos.sh                  # dist/Ronin.app (release), roninctl inside it
```

The toolchain is pinned in `rust-toolchain.toml` (Rune's). Turn the gimbal on and make sure the DJI
Ronin app isn't connected to it. No device password is needed: the DJI app only compares it
locally.

**Bluetooth permission.** macOS asks the process that launched a program, so a terminal or agent
without a Bluetooth usage string gets it killed. `roninctl` (and `ronin` run outside a bundle)
re-launch themselves as their own responsible process, so macOS asks about them instead, once.
Until that prompt is answered, commands stop after 8 s with "Bluetooth didn't answer". An ad hoc
signed build is a new identity to macOS after each rebuild; sign the bundle with
`RONIN_SIGN_IDENTITY` to keep the permission.

## roninctl

```sh
roninctl scan [--seconds 5] [--all]             # likely Ronins: id, RSSI, name, [FFF0]
roninctl telemetry [--seconds 10]               # live pan/tilt/roll
roninctl speed --pan 20 --tilt -5 --seconds 2   # degrees per second at 50 Hz, then stop
roninctl move --pan -45 --tilt 10 --seconds 3   # absolute degrees; axes left out stay put
roninctl play program.json                      # run a program
roninctl play program.json --check              # validate and list it, no Bluetooth
```

Global options: `--id <uuid>` or `--name <text>` pick the device (default: the first that
advertises FFF0 or is named Ronin), `--scan-timeout <s>`, `-v` traces every frame in hex, and
`--json` prints JSON (one object per line for telemetry and playback). Ctrl-C ends `speed` with
zero speed and the permission released, and stops `play` holding the gimbal where it is. Exit
codes: 0 ok, 1 error, 2 bad arguments, 130 interrupted.

## Programs

The app opens and saves, and `roninctl play` runs, the same file. See [`program.json`](program.json):

```json
{
  "version": 1,
  "name": "Slow reveal",
  "keyframes": [
    { "pan": 0, "tilt": 0, "roll": 0, "duration": 2, "hold": 1 },
    { "pan": -45, "tilt": -10, "duration": 6, "hold": 0.5 }
  ]
}
```

Each keyframe is an absolute target in degrees, reached over `duration` seconds (0.1 to 25.5,
sent in tenths), then held for `hold` seconds (default 0). An axis left out keeps its angle.
Unknown fields and out-of-range values are errors, so `--check` catches an agent's typo before
anything moves.

## The app

Connect, watch the live angles, and edit the keyframes in the sidebar: add (⌘N, from the live
angles when connected), select, drag or Move up/down to reorder, edit angles, move time and hold,
Use live angles, Go to, Delete. Open (⌘O), Save (⌘S), Save As (⇧⌘S), Play and Stop (Esc). Status
shows the connection, the keyframe playing and its progress.

`ronin program.json` opens a file at launch. Headless, with no Bluetooth:

```sh
target/debug/ronin --snap out.png --scene demo --size 1100x720 --scale 2 --theme dark
# scenes: demo, playing, offline, error; --script, --tree and --video work too
```

## Protocol

Service `FFF0`; notifications on `FFF4` (reassembled with a stream decoder, since frames can be split
across notifications), commands written whole to `FFF5` without response.

DUML v1: `55 | len|ver<<10 | crc8 | sender | receiver | seq | flags | set | id | payload | crc16`,
little-endian. CRC8 reflected poly 0x8C seed 0x77 over bytes 0..3; CRC16 reflected poly 0x8408
seed 0x3692 over everything before it.

| Frame | From → to | Flags | Set/Id | Payload |
| --- | --- | --- | --- | --- |
| Heartbeat, every second | 0x02 → 0xE5 | 0x80 | 00/0E | `00` |
| Speed, 50 Hz | 0x02 → 0x04 | 0x00 | 04/0C | yaw, roll, pitch i16 ×10 °/s; `80` while driving, `00` to release |
| Absolute move | 0x02 → 0x04 | 0x40 | 04/14 | yaw, roll, pitch i16 ×10 °; control (bit0 absolute, bit1 yaw / bit2 roll / bit3 pitch invalid); duration in tenths, 1–255 |
| Attitude push | gimbal | | 04/05 | pitch, roll, yaw i16 ×0.1 ° at offsets 0, 2, 4 |

Pan is yaw, tilt is pitch. An absolute move is retried up to three times until the gimbal ACKs it.

## Status

Checked without hardware: frames encode and decode, the CRC8 reproduces the standard DUML v1
headers (`55 0D 04 33`, `55 0E 04 66`), the stream decoder recovers frames split into 5-byte
chunks among noise and a corrupt frame, the CLI validates programs, and the app renders and
round-trips a program through Open, edit, reorder and Save headlessly. Not yet run against a
Ronin-SC.
