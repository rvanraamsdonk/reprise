# Monogram Core V2 serial protocol

Independent interoperability notes, written for Reprise. They are not official
documentation and may be incomplete. Sources: observation of a Core V2
(firmware 2.0.18) with a 3x slider module, the behaviour of the original
Monogram Creator software, and the community notes in
[Monobridge](https://github.com/steploca/monobridge).

Items marked **verified** were exercised by Reprise on real hardware. The rest
is understood but not yet tested here.

## USB

The Core is a composite USB device, VID `0x0483`, PID `0xA2C5`:

| Interface | Purpose |
|---|---|
| CDC serial | The protocol described here |
| HID | Keyboard, mouse, consumer control, game controller |
| MIDI | Class-compliant port named "Monogram MIDI" |

Only one program can hold the serial port. Quit Monogram Creator and its
background service first.

## Transport (verified)

- Serial, 300000 baud, 8N1.
- Every message is a MessagePack map.
- A frame is `0x7E`, the payload, `0x7E`.
- Inside the payload, `0x7E` and `0x7D` are sent as `0x7D` followed by the
  byte XOR `0x20`.

## Computer to Core

| Message | Meaning | Status |
|---|---|---|
| `{get_version: true}` | Core replies with version fields | verified |
| `{get_layout: true}` | Core replies with the module tree | verified |
| `{get_check: true}` | Keepalive, every 2 s. Core replies `{l_time}` | verified |
| `{get_state: id}` | Core replies `{in_noop: [...]}` for that module | verified |
| `{set_module: [id, 0x02, rgb]}` | LED colour of a single module | |
| `{set_module: [id, 0x05, rgb \| sub << 24]}` | One LED of a 3x module, `sub` 0 to 2 | |
| `{set_module: [id, 0x05, 0x7F << 24]}` | Commit the 3x module's LEDs | |
| `{set_module: [id, 0xB1, 0 or 1]}` | Flip a module's orientation | |
| `{set_brightness: [leds, display]}` | LED and display brightness | |
| `{add_action: [moduleId, [10 bytes]]}` | Add a firmware-side action to a module | verified |
| `{clear_action: moduleId}` | Remove that module's actions | verified |
| `{invoke_display: 3}` / `{invoke_display: 4}` | Display off / on, around a full redraw | |
| `{write_display_slow: [true, 0, y0, 240, y1, bin]}` | Rows `y0..y1` of the 240x240 screen, RGB565 big-endian; Reprise sends 4 rows per message with 25 ms between | |

`rgb` is `r | g << 8 | b << 16`.

Leave a pause after each message. The original software waited one timer tick
between writes; Reprise waits 10 ms.

## Core to computer

| Key | Meaning | Status |
|---|---|---|
| `version_core`, `build_info`, `build_machine`, `api_level`, `mcu_uid`, `uptime`, ... | Reply to `get_version` | verified |
| `l` | Module tree | verified |
| `l_time` | Layout timestamp; a new value means the tree changed | verified |
| `in` | Input events caused by the user | verified |
| `in_noop` | Same shape, as a status report | verified |
| `err` | Firmware error code | |

A tree node is `{i: localId, t: typeId, u: uuid, c: [children]}`. `c` has one
entry per connector, `nil` where nothing is attached.

`in` and `in_noop` hold a list of `{i: localId, v: [bytes]}`; entries can be
`nil`.

## Module types and input bytes

| typeId | Module | `v` | Status |
|---|---|---|---|
| 0, 128, 25 | Core | `v[0]` bit 0 = button 1, bit 1 = button 2 | verified |
| 1, 129 | Button | `v[0]` pressed | |
| 2, 130 | Dial | `v[0]` pressed, `v[4]` signed ticks | |
| 3, 131 | Slider | `v[0]` position 0 to 255 | |
| 8 | 3x Button (Essential Keys) | `v[0]` bits 0 to 2 | |
| 9 | 3x Dial (Dial module) | `v[0]` bits 0 to 2 pressed; `v[1..3]` signed ticks | |
| 10 | 3x Slider (Slider module) | `v[1..3]` positions 0 to 255 | verified |
| 24 | Orbiter | `v[0]` ring ticks; `v[5]`, `v[6]` tilt x and y, signed | |
| 20, 21 | Falcon mini | unknown | |

A resting fader can flicker by one step, so readings need hysteresis.

## Firmware actions

An action makes the Core itself send MIDI or HID when a control moves, with no
computer software involved. The 10-byte configuration starts with a class:

| Byte 0 | Class |
|---|---|
| 1 | MIDI |
| 2 | Button-like HID (keyboard, consumer, joystick button) |
| 3 | Axis-like HID (joystick axis) |

MIDI actions: `[1, inputByte, channel - 1, mode, number, threshold, ...]`

| Mode | Meaning |
|---|---|
| 2 | Program change |
| 3 | Control change from relative input (dial); `\| 0x40` for relative CC output |
| 4 | Control change from absolute input, 0..255 scaled to 0..127 (slider) |
| 5 | Channel pressure from relative input |
| 6 | Channel pressure from absolute input |
| 7 | Control change from a centred input (Orbiter) |
| 8 | Pitch bend (Orbiter) |

Other button styles: 0 = note (`number` is the note, next byte the velocity),
1 = controller while held (next bytes: on value, off value), 65 = controller
toggle, 129 = controller one-shot.

For buttons, `inputByte` is `byteIndex | bitIndex << 4`.

Verified on hardware: mode 4 on a 3x slider (`[1, 1..3, channel - 1, 4, cc]`)
sends the controller over 0 to 127 on the Core's MIDI port. The Core goes on
reporting `in` events for a control that has an action, and it keeps its
actions after the serial port is closed.
