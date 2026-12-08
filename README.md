# ilda-laser

A Rust workspace to control a laser projector like Pangolin's FB3/FB4 does
internally: stream ILDA points to a network laser DAC, or send DMX-512 over
Art-Net. Three crates:

- **`pc-client`** - CLI that runs on your PC/Mac. Plays `.ild` files, streams
  built-in test patterns, or sends DMX over Art-Net.
- **`pi-receiver`** - runs on a Raspberry Pi 3. Turns it into the actual
  laser DAC: receives the point stream over Ethernet and drives three
  MCP4922 SPI DAC chips to produce the analog X/Y/R/G/B signals the laser's
  ILDA input expects.
  **Abandoned**: replaced by a Laserworld ShowNET interface; kept for
  reference only.
- **`studio`** - Laser Studio, the live show controller for the Mac (see
  [Laser Studio](#laser-studio-studio)).

```
PC (pc-client)  --Ethernet, IDN protocol-->  Raspberry Pi 3 (pi-receiver)
                                                --SPI-->
                                    3x MCP4922 DAC chips (analog X/Y/R/G/B)
                                                --DB25 ILDA cable-->
                                               Laser
```

## Why you need this at all, not just an RJ45 cable

A PC's (or Pi's) network card only sends digital Ethernet frames. It cannot
put analog galvo-control voltages on a wire by itself. The laser's DB25 ILDA
input expects real analog X/Y/R/G/B signals, and Raspberry Pi GPIO pins are
digital 3.3V on/off - they can't drive that input directly either.

Some laser manuals include a "25 pin interface to Ethernet port" wiring
table (DB25 pin -> RJ45 pin, e.g. `X- -> Pin14`, `R -> Pin5`, ...). That is
**not** a network protocol - it's a trick to carry the same analog ILDA
signals over an Ethernet-style cable's wire pairs, purely to reach a longer
distance than a bulky ILDA cable allows. It is unrelated to what this
project does.

`pi-receiver` is the missing piece: an actual digital-to-analog converter,
built from a Pi plus three cheap SPI DAC chips, so the Pi can generate real
analog voltages on its own DB25 ILDA output.

## Protocol choice: IDN, not Ether Dream

`pc-client` and `pi-receiver` talk **IDN** (ILDA Digital Network) over UDP,
not Ether Dream. Both are supported by the underlying `laser-dac` crate, but
IDN was chosen for the Pi side because the crate ships a complete, tested
IDN server implementation (`laser_dac::receiver`) - `pi-receiver` just
implements the callback that receives points, instead of having to
hand-roll a DAC-side network protocol from scratch. `pc-client` still has
the `ether-dream` feature enabled too, in case you ever add a real
commercial Ether Dream DAC to the mix.

## Custom HAT board (order-ready-ish design)

`pi-receiver/hardware/DESIGN.md` has a full schematic-level design for a
Raspberry Pi HAT that does the 3x MCP4922 wiring below for you, on a board
that plugs straight onto the 40-pin header, with an onboard RJ45 jack wired
to the laser manual's exact pinout and adjustable-gain output stages (since
the laser's actual ILDA voltage range isn't documented anywhere). It
includes a full BOM with JLCPCB part numbers and a bring-up/trim procedure.
It is **not yet laid out as a PCB** - see that file's last section before
ordering anything.

## Hardware you need for `pi-receiver` (hand-wired version)

- A Raspberry Pi 3 (any variant with the 40-pin header), with Raspberry Pi
  OS and its Ethernet port on the same network as your PC.
- **Three MCP4922** dual-channel, 12-bit SPI DAC chips (~3-5€ each, widely
  available as breakout boards). Six analog channels total: X, Y, R, G, B,
  and one spare.
- Jumper wires, breadboard or perfboard, and eventually a DB25 connector to
  wire the DAC outputs into the laser's ILDA input pin-for-pin (X, Y, R, G,
  B, GND - see your laser's ILDA pinout, not the RJ45 wiring table).

### Wiring

| DAC | Bus / Chip Select | Channel A | Channel B |
|-----|--------------------|-----------|-----------|
| DAC1 | SPI0, CE0 (GPIO8) | X | Y |
| DAC2 | SPI0, CE1 (GPIO7) | R | G |
| DAC3 | SPI1, CE0 (GPIO18) | B | unused |

SPI0 is enabled by default on Raspberry Pi OS (`sudo raspi-config` ->
Interface Options -> SPI, if not). SPI1 needs one line added to
`/boot/firmware/config.txt`, then a reboot:

```
dtoverlay=spi1-1cs
```

Each MCP4922's `VDD`/`VREF` go to the Pi's 3.3V or 5V rail (check your DAC
breakout board's specs for which reference voltage it needs, and whether
that matches the voltage range your laser's ILDA input expects), `VSS` to
ground, `SCK`/`SDI`/`CS` to the matching SPI pins, and `VOUTA`/`VOUTB` to
the corresponding ILDA signal lines.

**Known limitation:** each DAC channel update is a separate SPI
transaction, so X and Y (and R/G, and B) update a few microseconds apart
rather than perfectly simultaneously. This is usually invisible at moderate
point rates; a shared hardware LDAC line across all three chips would
remove it entirely if it turns out to matter.

**Point-rate caveat:** Raspberry Pi OS is not a real-time OS, and each
laser point costs 5 blocking SPI syscalls here. Expect this to comfortably
handle test patterns and simple content, but not necessarily the full
20-30k points/second of a complex ILDA show without visible jitter. If that
turns out to be a problem in practice, the fix is offloading the
time-critical DAC clocking to a microcontroller (e.g. a Raspberry Pi Pico
using its PIO peripheral) that the Pi feeds over UART - not implemented
here.

## Safety

You're building a hobby laser DAC. Before pointing it at anything:
- Start with `pc-client pattern cross` at a low `--pps` (e.g. 2000) and
  verify X/Y orientation and center point are correct.
- Make sure your laser's safety interlock / scanner-fail protection is
  functional, so a frozen or garbage point stream doesn't leave the beam
  stuck on and bright at one spot.
- Never point a laser at eyes; keep the beam below eye level or in a
  controlled/enclosed setup while testing.

## Building and running (via Docker - no local Rust install needed on the PC/Mac)

```sh
# Build both crates
docker run --rm -v "$PWD":/app -w /app -v ilda-laser-cargo:/usr/local/cargo/registry \
  -v ilda-laser-target:/app/target rust:1-bookworm cargo build --workspace --release

# pc-client: discover DACs on the network (needs host networking for UDP)
docker run --rm --network host -v "$PWD":/app -w /app -v ilda-laser-cargo:/usr/local/cargo/registry \
  -v ilda-laser-target:/app/target rust:1-bookworm ./target/release/ilda-laser discover

# pc-client: test pattern
docker run --rm --network host -v "$PWD":/app -w /app -v ilda-laser-cargo:/usr/local/cargo/registry \
  -v ilda-laser-target:/app/target rust:1-bookworm ./target/release/ilda-laser pattern cross

# pc-client: play an ILDA file
docker run --rm --network host -v "$PWD":/app -w /app -v ilda-laser-cargo:/usr/local/cargo/registry \
  -v ilda-laser-target:/app/target rust:1-bookworm ./target/release/ilda-laser play ./show.ild

# pc-client: DMX over Art-Net (if your laser/gateway speaks it)
docker run --rm --network host -v "$PWD":/app -w /app -v ilda-laser-cargo:/usr/local/cargo/registry \
  -v ilda-laser-target:/app/target rust:1-bookworm \
  ./target/release/ilda-laser dmx 192.168.1.50 --channels 255,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0
```

`--network host` is required for anything that talks to the network (IDN
discovery/streaming, Art-Net) because Docker Desktop's default bridge
network does not forward UDP broadcast/multicast to your LAN.

### `pi-receiver`: build and run directly on the Raspberry Pi

Cross-compiling `rppal` (it needs Linux `/dev/spidev` access) is more
hassle than it's worth for a one-off. Simplest path: install Rust directly
on the Pi and build there.

```sh
# On the Pi:
curl https://sh.rustup.rs -sSf | sh -s -- -y
source "$HOME/.cargo/env"

git clone <this repo's URL> ilda-laser
cd ilda-laser
cargo build --release -p pi-receiver

# Enable SPI0 (raspi-config -> Interface Options -> SPI) and add
# `dtoverlay=spi1-1cs` to /boot/firmware/config.txt, then reboot.

sudo ./target/release/pi-receiver pi-laser
# (sudo, or add your user to the `spi`/`gpio` groups, so it can open
# /dev/spidev*)
```

It prints the IDN service name and address it's listening on. From the PC:

```sh
./target/release/ilda-laser discover      # should list idn:pi-laser
./target/release/ilda-laser pattern cross --device idn:pi-laser
```

## Web control panel

`pi-receiver` also starts a small web server on port 8080 - no app or PC
CLI needed. From any phone or computer on the same WiFi as the Pi, open
`http://<pi's IP address>:8080/`. It talks to the same DAC output as the
IDN receiver above, so the two share a "last one to send something wins"
relationship - don't expect them to usefully run at the same time.

Find the Pi's IP address with `hostname -I` run on the Pi itself, or check
your router's connected-devices list.

Four tabs:

- **Pattern** - built-in shapes (circle, square, triangle, cross, line,
  star, spiral, dot grid), with a live canvas preview that updates as you
  adjust color/size/speed, before anything is sent to the laser.
- **Text** - type text, it's rendered with a built-in single-stroke vector
  font (A-Z, 0-9, space, `. , ! ' -`) - not a real typeface, but
  laser-drawable and self-contained.
- **Scenes** - save the current pattern/text as a named scene with its own
  duration, then either play one on demand or start a playlist that
  auto-advances through all saved scenes on a timer (the same idea as the
  original laser's own "Scene management", reimplemented so the Pi doesn't
  need that app). Manual Apply/Play always interrupts the playlist.
- **Calibration** - offset/scale/rotation applied to *every* point
  regardless of source (this panel or the IDN network feed) - the hardware
  equivalent of a projector's position/size/keystone adjustment. Saved to
  disk, so it survives a restart.

`pi-receiver` takes an optional second argument for where scenes and
calibration get saved (defaults to the current directory):
`pi-receiver pi-laser /home/pi/laser-data`.

## Laser Studio (`studio`)

A live laser show controller for the Mac: generated shapes, laser text,
abstracts and effects in a cue grid with four layers, chasers, a timeline,
live modifiers and LFOs, safety zones and projector calibration. Looks are
our own procedural content; `.ild` files you have the rights to can be
imported at runtime. The UI is a local web page (French text).

```sh
cargo run --release -p laser-studio                          # preview only
cargo run --release -p laser-studio -- --help                # every option
cargo run --release -p laser-studio -- --port 8090 --data-dir /tmp/studio-test
```

Then open http://127.0.0.1:8080/ (`--port` to change). The UI is bound to
localhost only, since it can switch a laser on. Scenes, cues, calibration
and settings are saved in `studio-data/` (`--data-dir` to change).
`studio/packaging/macos/build_app.sh` builds a `Laser Studio.app` that
starts with `--app` (data in `~/Library/Application Support/Laser Studio`,
a free port from 8080 up, the page opens in the browser).

### Arming, emergency stop and the hardware stop

- The laser **always starts disarmed**, whatever the output. Only the
  operator arms it: the button at the top right, or Space. Losing or
  changing the output disarms it again.
- **Escape is a latching emergency stop**: the output goes dark at once and
  the laser cannot be armed again until the operator presses
  *Réinitialiser l'arrêt d'urgence*. Shift+Escape is a plain disarm.
- On disarm, emergency stop, blackout and shutdown the studio keeps sending
  dark (or empty) frames rather than going silent.
- Nothing received from the network or a controller (OSC, Art-Net, sACN,
  timecode) can arm the laser; blackout and the emergency stop are always
  accepted.

**Hardware stop.** These are software stops. They depend on the Mac, the
studio, the network and the receiving device all working, and they are
**never sufficient on their own**. The real stop is hardware: the
projector's interlock, an emergency-stop button that cuts the laser, and
its key switch. Wire and test them before any show, keep the E-stop within
the operator's reach, and never assume a DAC, MadMapper or the ShowNET
blanks by itself when the network drops or the studio stops sending: what
these devices do then is not guaranteed.

### Outputs

The output is chosen in *Réglages › Sorties et projecteurs* (remembered
between runs) or for one run on the command line. Every output honours
arm / disarm, the emergency stop and blackout, after calibration and the
safety stage (zones, power caps, strobe limiter, static beam guard).

- **Preview** (default): nothing leaves the Mac. The preview shows the exact
  frame that would be sent, with its point count and frame rate; keep that
  above ~15 frames/s or the image flickers.
- **PONK to MadMapper / MadLaser** (`--ponk`, or `--ponk HOST:PORT`; alone it
  targets MadMapper on this Mac). MadMapper, with its own Laserworld
  licence, drives the ShowNET. MadMapper keeps showing the last frame it
  received, so the studio never stops sending: while disarmed every tick is
  an empty frame.
- **Open DACs** (`--device <id>` or `--device auto`): Helios (USB),
  HeliosPRO (IDN over Ethernet) and Ether Dream (Ethernet), on the
  projector's ILDA input in place of the ShowNET. Details below.
- **ShowNET SD card + Art-Net**: *Réglages › Carte SD ShowNET* exports a
  bank of our cues as `001.ild`–`229.ild` (`000` and `230`–`255` are left
  alone), with calibration, zones and power caps baked into every file.
  With `--shownet-artnet IP[:PORT]` the studio then picks the file to play
  and the intensity over Art-Net; disarmed means intensity 0 and pattern 0.
  The box plays those files without the studio, so its hardware stop is the
  only real stop.
- **Native ShowNET**: not available. Its streaming protocol is encrypted;
  native output waits for Laserworld's official API, which has been
  requested. Until then use PONK, an open DAC or the SD card.

Use wired Ethernet for any network output; Wi-Fi is not a safe link for a
laser.

### Open DACs (Helios, HeliosPRO, Ether Dream)

The ShowNET reaches the lasers through an ILDA DB25 cable; any ILDA DAC can
take its place on that cable, with nothing changed on the lasers:

- **Helios** (USB): plug it into the Mac, no driver needed. libusb is
  built from source into the studio (`libusb1-sys` `vendored`), so there
  is nothing to install with Homebrew; a C compiler (Xcode command line
  tools) is enough to build.
- **HeliosPRO** (IDN over Ethernet) and **Ether Dream** (Ethernet): on the
  same network as the Mac.

```sh
cargo run --release -p laser-studio -- --list-devices            # scan, print the ids, exit
cargo run --release -p laser-studio -- --device helios:<name>    # drive that DAC
cargo run --release -p laser-studio -- --device auto --pps 30000 # first DAC found
```

The same list is in *Réglages › Sorties et projecteurs* (*Rechercher*),
where a DAC can be chosen and reconnected without a restart. Scanning only
happens when asked and is read-only: it never connects, arms or sends a
frame. While the studio drives a DAC, a rescan leaves USB out so the
running Helios is never touched.

Points per second: `--pps` (default: the value saved with the output, else
30 000; Helios accepts 7 to 65 535). A Helios USB frame holds at most 4095
points: a bigger frame is thinned evenly before it is sent, and a thinned
point goes dark wherever a blanked travel was skipped, so thinning never
draws a lit jump. Keep the point budget under 4000 for the full detail.

### Audio, controllers and show control

- **Audio**: analysed natively (tempo, beats, onsets, spectrum), from the
  Mac's microphone or any audio input (`--audio-device <name>`,
  `--no-audio` for none), from a song played by the studio, or from what
  the Mac itself plays (*Son du Mac*: Cargo feature `system-audio`,
  macOS 14.6+; otherwise route it through a loopback device such as
  BlackHole).
- **MIDI**: controllers over CoreMIDI, with MIDI learn and LED feedback
  (`--no-midi` opens no port). `--list-controls` prints every control id.
- **OSC**: `/ls/…` addresses onto the same control ids (`--osc`, or
  `--osc IP:PORT`; alone 127.0.0.1:8000).
- **Art-Net in**: DMX from a lighting console (`--artnet`, or
  `--artnet IP:PORT`; alone 127.0.0.1:6454).
- **sACN in** (E1.31): the same DMX control, enabled in *Réglages*.
- **Timecode in**: MIDI Time Code, LTC on an audio channel or Art-Net
  timecode drives the timeline only, once the operator arms TC-IN.

All network inputs pass through one gate in *Entrées externes*, and none of
them can arm the laser.

### Ableton Link (optional, GPL, off by default)

The tempo can follow an Ableton Link session (tempo and phase) with the
Cargo feature `ableton-link`. It compiles Ableton's Link library, which
is licensed GPLv2+, so it is **not** in a default build (no GPL code there:
check with `cargo tree -p laser-studio`), and *Réglages › Ableton Link*
stays greyed. A binary built with the feature is a GPL combined work: keep
it for your own use, do not distribute it. It can't be combined with the
`shownet` feature: the build refuses.

```sh
# needs CMake (and Xcode's command line tools, for libclang)
cargo run --release -p laser-studio --features ableton-link
```

Link is off at every start; once turned on it discovers peers by multicast
on the local network. It only moves the tempo: it never arms the laser.
Only the operator's tempo controls (BPM field, Tap, ×2, ÷2, and the same
controls from MIDI, OSC or the keyboard) propose a tempo to the session;
opening a project, a macro or a show list never changes the session's
tempo. `--all-features` fails to build on purpose (`ableton-link` and
`shownet` exclude each other).

### Building and testing

```sh
cargo build -p laser-studio
cargo test -p laser-studio
cargo clippy -p laser-studio --all-targets -- -D warnings
npm --prefix studio/e2e test        # Playwright UI tests, preview only
```

Tests run in preview only, on a temporary data directory: they never open a
real output.

## Usage (`pc-client`)

```
ilda-laser discover
ilda-laser play <file.ild> [--device <id>] [--pps 30000] [--fps 25]
ilda-laser pattern <circle|square|triangle|cross> [--device <id>] [--pps 30000] [--scale 0.8] [--color 255,0,0]
ilda-laser dmx <ip[:port]> --universe 0 --channels 255,0,0,... [--repeat-ms 1000]
```

Run with `RUST_LOG=debug` for verbose logging from the underlying
`laser-dac` crate when diagnosing a connection problem, on either side.

## Coordinate system

Points use normalized coordinates: X -1.0 (left) to 1.0 (right), Y -1.0
(bottom) to 1.0 (top). Colors are 0-65535 in `pc-client`'s internal
representation (0.0-1.0 once received by `pi-receiver`); the CLI's
`--color` flag takes 0-255 per channel and scales it up.

## Status / testing

Everything here has been built, unit-tested (`cargo test --workspace`) and
clippy-clean without physical hardware - the coordinate/color/DAC-word
conversion math and DMX packet encoding are covered by tests, but the
actual IDN network exchange and SPI/DAC output have not been verified
against a real Pi + DAC chips + laser. Go slowly, verify wiring and
orientation with `pattern cross` at a low point rate first, and check the
DAC's analog output with a multimeter/scope before trusting it near a real
laser diode driver.

## License

The code of this repository is licensed under the
[Apache License, Version 2.0](LICENSE).

Third-party files keep their own licence: the vendored `tiny_http`
(`studio/vendor/tiny_http`) and the bundled fonts and other assets, whose
licence is given beside them. A build with the optional `ableton-link` feature
also links GPL code: see [Ableton Link](#ableton-link-optional-gpl-off-by-default).
