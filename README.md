# Reprise

An open-source driver and editor for the Monogram Creative Console, by Contenu.

Monogram (formerly Palette Gear) stopped operating and its Creator software is
no longer maintained. Reprise talks to the Core directly, so the hardware keeps
working without it.

Reprise is an independent project. It is not affiliated with or endorsed by
Monogram, and it contains none of Monogram's code, firmware or artwork.

## Install

Download the latest release from the
[Releases page](https://github.com/rvanraamsdonk/reprise/releases).

- **Windows 10 and 11:** run `Reprise-Setup-1.0.1.exe`. It installs for your
  account only (no administrator rights) and can start Reprise at sign-in.
  Windows SmartScreen may warn that the publisher is unknown: choose
  "More info", then "Run anyway".

  **Required on Windows:** Reprise sends its MIDI on a port called "Reprise",
  and Windows cannot make one by itself. Install
  [loopMIDI](https://www.tobias-erichsen.de/software/loopmidi.html), add a
  port named exactly `Reprise`, and tick "Autostart loopMIDI" in its tray
  menu so the port is there after every restart. In your DAW, enable the MIDI
  input "Reprise".
- **macOS 11 or later** (Apple silicon and Intel): open
  `Reprise-1.0.1-macOS.dmg` and drag Reprise to Applications. The app is not
  notarized by Apple, so the first time, right-click Reprise in Applications
  and choose Open, or allow it under System Settings, Privacy & Security.
  Reprise lives in the menu bar.

Quit Monogram Creator first if it is still installed: only one program can
use the Core at a time.

### Trackpad stops working on a Mac

The Core also reports itself to macOS as a USB mouse. If your Mac is set to
"Ignore built-in trackpad when mouse or wireless trackpad is present"
(System Settings, Accessibility, Pointer Control), the trackpad switches off
while the Core is plugged in. Turn that setting off. Reprise shows a note in
its Settings when it finds the setting on.

## Status

Version 1.0. Parts marked untested below still need the hardware; reports
are welcome in the issues.

| Part | State |
|---|---|
| Connect to the Core, read firmware version and module layout | Works |
| Read faders live, with a filter for resting flicker | Works |
| Core route: the Core sends plain MIDI on its own port | Works: three faders, Core buttons confirmed by hand |
| Computer route: curves, ranges, several controllers per fader, 14-bit | Unit-tested; not yet heard in a DAW, needs a loopback MIDI port (see below) |
| LED colours | Sent to the modules; result not yet checked by eye |
| Modules: Core, Slider | Checked on hardware |
| Modules: Dial, Essential Keys, Orbiter (and the older Palette button, dial, slider) | Read from the protocol notes, untested. The module's panel shows its last raw report, to check the reading against |
| App on Windows: tray icon, configuration window, profile switching by program | Works |
| App on macOS: menu bar icon, configuration window, start at login, profile switching by program | Built; command line checked on hardware, app not yet |
| Core display (profile logo, name, labels) | Protocol from Monobridge's notes; untested here |
| Cubase MIDI Remote script export | Generated; not yet loaded in Cubase |

Tested hardware: Core V2 (firmware 2.0.18) with one 3x slider module, on
Windows 11 and macOS (Apple silicon).

## Two ways to send MIDI

**Core route.** Reprise programs the Core, and the Core itself sends the MIDI
on its USB MIDI port, which your DAW sees as "Monogram MIDI". Nothing extra to
install. The Core cannot shape values, so this route is for plain assignments:
a fader sends one controller over its full range.

**Computer route.** Reprise reads the faders, shapes the values (curve, range,
invert, several controllers from one fader, 14-bit) and sends them on a MIDI port called "Reprise".

A profile picks its route with `"route": "core"` or `"route": "computer"`.
Left out, Reprise uses the Core when the profile asks for nothing the Core
cannot do, and the computer otherwise.

### The "Reprise" MIDI port

- **macOS, Linux:** Reprise creates the port itself, with an output of the
  same name so Cubase's MIDI Remote can pair them.
- **Windows:** create a port named `Reprise` in
  [loopMIDI](https://www.tobias-erichsen.de/software/loopmidi.html). Reprise
  also tries to create one on the fly through the teVirtualMIDI driver that
  loopMIDI installs, but on a Windows 11 Insider build with the new Windows
  MIDI Service such ports appeared and stayed silent, so do not rely on it.

`reprise doctor` checks the controller and sends a test message through the
port and back.

## Build

Rust is the only requirement (on Linux also the ALSA and libudev development
packages).

```
cargo build --release
cargo test --workspace
```

The tools are `target/release/reprise` (command line) and
`target/release/reprise-app` (tray app and window). Run one at a time: both
need the Core's serial port.

## App

`reprise-app` runs in the tray (the menu bar on macOS) and opens the
configuration window: an Edge app window on Windows, a Chrome or Edge app
window on macOS when one is installed, otherwise a browser tab. It shows the attached modules as they sit on the
desk, with live fader positions and the values they send. Click a control to
set what it sends (controller, range, curve, invert, 14-bit, several outputs),
what a button does, its label and LED colour. Edits save and apply at once,
with undo.

- Profiles live in `%APPDATA%\Reprise\profiles` on Windows and
  `~/Library/Application Support/Reprise/profiles` on macOS. Switch them from the window,
  the tray menu or a button: the Core's two buttons step to the previous and
  next profile unless a profile gives them another job.
- Each profile can carry a logo, picked in the profile menu.
- **Follow apps** (Settings): list program names on a profile, such as
  `Cubase*` or `Dorico5.exe` (on macOS the app name, such as `Cubase 14`), and
  it comes up when that program is in front.
- **Cubase:** "Install script for Cubase" writes a MIDI Remote script to
  `Documents/Steinberg/Cubase/MIDI Remote/Driver Scripts/Local/contenu/reprise`.
- The Core's display shows the profile's logo alone, filling the screen, with
  transparent parts of a PNG on black. A profile without a logo shows its name
  and the labels.
- Settings also hold the MIDI port name, display rotation and start at
  sign-in (a LaunchAgent on macOS).
- `reprise-app --demo` runs against a pretend controller, to try the window
  without hardware.

The window talks to the app on `http://127.0.0.1:17643`, reachable from this
computer only.

## Use

Quit Monogram Creator and its background service first: only one program can
hold the Core's serial port.

```
reprise info                      firmware version and attached modules
reprise monitor                   print what the controls report
reprise run                       run the built-in Cubase profile
reprise run --profile my.json     run your own profile
reprise run -v                    also print what is sent
reprise check my.json             check a profile for mistakes
reprise default-profile           print the built-in profile
reprise export-cubase my.json     print a Cubase MIDI Remote script
reprise doctor                    test the controller and the MIDI port
reprise midi-listen "Monogram MIDI"   print what arrives on a MIDI input
```

On the Core route the Core keeps its programming after `reprise run` stops, so
the faders go on sending until it is reprogrammed.

The built-in profile, "Cubase", is for riding expression with three faders:

| Control | Sends |
|---|---|
| Fader 1 | CC 1 (dynamics) |
| Fader 2 | CC 11 (expression) |
| Fader 3 | CC 21 (vibrato) |

## Profiles

Profiles are JSON. See [profiles/cubase.json](profiles/cubase.json)
for a plain one and
[profiles/expression-shaped.json](profiles/expression-shaped.json) for one
that shapes values.

```json
{
  "name": "Example",
  "midi_channel": 1,
  "modules": [
    {
      "type": "slider3x",
      "index": 0,
      "controls": {
        "slider1": {
          "label": "Dynamics + expression",
          "color": "#ff6a00",
          "outputs": [
            { "type": "cc", "cc": 1, "curve": { "gamma": 1.4 } },
            { "type": "cc", "cc": 11, "min": 50, "max": 127 }
          ]
        }
      }
    }
  ]
}
```

- `type` and `index` pick a module: the first `slider3x` is index 0.
- `apps` lists the programs that bring the profile up (see Follow apps).
- Control names: `slider`, `slider1`..`slider3`, `button`, `button1`..`button3`,
  `dial`, `dial1`..`dial3`, `press`, `press1`..`press3`, `ring`, `x`, `y`.
- Output types: `cc`, `channel_pressure`, `pitch_bend`. Each takes `min`,
  `max`, `curve` (`"linear"`, `{"gamma": n}` or `{"points": [[x, y], ...]}`)
  and `invert`. `cc` also takes `bits: 14`.
- Button actions: `next_profile`, `previous_profile`, `profile` (with the
  `file` to go to), `cc`, `note`, `program_change`.
- `logo` is a small square picture: `size` and base64 `rgba` bytes. The window
  writes it; older files with `layers` still load, and the layers are dropped.

A fader reports 256 positions. A 14-bit output therefore has twice the steps of
a normal controller, not more.

## Protocol

[docs/PROTOCOL.md](docs/PROTOCOL.md) describes the Core's serial protocol as
far as Reprise knows it.

## Credits

- [Monobridge](https://github.com/steploca/monobridge) for its published
  protocol notes.
- Tobias Erichsen for loopMIDI and the teVirtualMIDI driver.

## License

MIT. See [LICENSE](LICENSE). "Monogram" and "Palette Gear" are names of their
respective owner and are used here only to say what hardware this works with.

## Look

The window follows the Contenu design system (tokens, hardware keys, LCD
readout, amber for what is live), as in the Contenu VST3 instruments. The
bundled typefaces, Inter and JetBrains Mono, are under the SIL Open Font
License (`crates/reprise-app/ui/fonts`).

## Packaging

- **Windows:** `installer/reprise.iss` (Inno Setup 6) makes
  `target\installer\Reprise-Setup-<version>.exe` after `cargo build --release`: a
  per-user install with optional desktop icon and start at sign-in.
- **macOS:** `tools/macos/make-app.sh` builds a universal `Reprise.app` (with
  the `reprise` command line tool inside, in `Contents/MacOS`) and
  `target/macos/Reprise-<version>-macOS.dmg`. It needs both Apple Rust
  targets and the Xcode command line tools. The app is signed ad hoc, not
  notarized.
