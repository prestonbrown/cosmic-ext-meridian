# Meridian: display calibration for COSMIC

Status: design, agreed in brainstorming on 2026-12-18. Phase 1 is the build target; phase 2
is a stretch goal.

## Intent

A display calibration app for the COSMIC desktop, as easy to use as macOS's display presets
and Display Calibrator Assistant, built on ArgyllCMS. The user says what they are going for
(vivid, accurate, photo, print) and whether their displays should match; Meridian measures
with a colorimeter, adjusts the monitors, builds and installs ICC profiles, and verifies the
result.

Two kinds of user:
- **Matching and taste.** Several monitors that should look the same, with a look they
  chose. This is the author's own case: a Dell U4025QW (wide gamut) next to a U3415W.
- **Photo editing and print matching.** Accurate profiles, D50 or D65 targets, verification
  numbers.

It is a public app, shipped as a Flatpak and a `.deb`.

### Why it needs to exist

DisplayCAL is the only full GUI for ArgyllCMS on Linux. Its UI is dated, busy and slow: a
wall of settings up front, and default measurement runs that take close to an hour.

COSMIC itself cannot apply calibration. cosmic-comp has no ICC support and no
`wp_color_management_v1` ([cosmic-epoch#411](https://github.com/pop-os/cosmic-epoch/issues/411),
[cosmic-comp#1384](https://github.com/pop-os/cosmic-comp/issues/1384)), so DisplayCAL on
COSMIC builds a profile that only color-managed apps use and loads no calibration curves.
Pop!_OS does not accept AI-developed code into core features, so fixing that upstream is
not an option; phase 2 is a patched compositor we carry ourselves.

## Goals

- Plain-language flow, one decision per screen, no jargon on the main path. Expert detail
  exists but sits behind an "Expert details" view.
- Fast by default: a full calibrate-and-profile run of one display in about 10 minutes
  after warm-up.
- Visible results with an unpatched compositor (phase 1), by adjusting the monitor's own
  controls over DDC/CI.
- Displays match each other when the user asks for it.
- Every monitor setting Meridian changes is put back on cancel, error or crash recovery,
  unless the user accepts the new settings.

## Non-goals

- Writing our own colorimeter drivers or profiling engine. Argyll does both.
- Printer and scanner profiling.
- HDR calibration.
- Upstreaming anything into pop-os repositories.

## Anti-goals (it fails even if it works)

- A settings page that looks like DisplayCAL's.
- Leaving a monitor in a changed preset, gain or brightness that the user did not accept.
- Promising desktop-wide correction that the compositor is not applying. The UI says what
  is and is not in effect.

## What was verified on real hardware (2026-12-18, thelio)

- Argyll 3.3.0 (`apt install argyll`) sees the Spyder 5 at `/dev/bus/usb/...` without root:
  the device node carries a logged-in-user ACL (`crw-rw----+ root colord`).
- `spyd4cal.bin` (Datacolor display-type corrections, extracted by `oeminst`) lives in
  `~/.local/share/ArgyllCMS/`. With it, `spotread -y` offers White LED, Wide Gamut RGB LED,
  CCFL and others.
- ddcutil 2.2.5 reads and writes both Dells without root and without `i2c` group
  membership (user ACL on `/dev/i2c-*`).
- Both Dells expose brightness (0x10), contrast (0x12), color preset (0x14), RGB gain
  (0x16/0x18/0x1A) and display mode (0xDC). The U4025QW lists an sRGB preset (0x14 = 0x01);
  the U3415W does not.
- RGB gain changes move the measured white point as expected: red 100→90 moved x from
  0.307 to 0.289.
- **The U4025QW keeps adjustable gains only in User 2 (0x14 = 0x0C).** A gain write switches
  to it from 6500 K and from User 1 alike. Meridian records every user preset's gains, then
  writes one unchanged gain to learn where writes land. Restore writes the original preset
  after the gains.
- The U4025QW's factory 6500 K preset measured x 0.3073, y 0.3370 (D65 is 0.3127, 0.3290):
  visibly green. Fixing that is the core job.
- `spotread` takes about 5 seconds to start, so the app keeps one session open. With
  `ARGYLL_NOT_INTERACTIVE` set it runs over plain pipes, acting on a key at each newline.
- A Spyder 5 reading in complete darkness takes about 20 seconds and returns zero.

## The model the user sees

### Goals

The first question in the wizard is "What are you going for?". Each goal maps to a target;
Expert details shows and edits the numbers.

| Goal | White point | Brightness | Tone curve | Gamut |
|---|---|---|---|---|
| Vivid | D65 | as bright as is comfortable, default 160 cd/m² | sRGB | native |
| Accurate | D65 | 120 cd/m² | sRGB | sRGB (monitor's sRGB mode where it has one) |
| Photo editing | D65 | 120 cd/m² | gamma 2.2 | native, profiled |
| Print matching | D50 | 90–100 cd/m² | gamma 2.2 | native, profiled |
| Custom | any | any | any | any |

The default numbers are proposals and live in one table in the code.

### Matching

A separate switch beside the goal: **Make my displays match**. With it on, Meridian
measures every connected display first and chooses one shared target:
- White point: the goal's white point.
- Brightness: the goal's brightness, capped at the dimmest display's maximum at that white
  point.
- Gamut: in phase 1, matching covers white point and brightness, the differences people see
  first. Tone curve and gamut matching need the compositor (phase 2).

Shown only when it applies: "ⓘ Vivid + matching: limited to the narrowest display's
colors."

### Until phase 2, on a wide-gamut display

For goals whose gamut is sRGB, Meridian switches a wide-gamut monitor to its sRGB preset
where the monitor has one, then measures what that preset achieves. If the preset locks the
gains, the remaining white-point error goes into the ICC profile and the UI says the
desktop itself keeps it.

## Screens

Standalone libcosmic app. No COSMIC Settings page (upstream code).

### Main window

```
Displays  [ U4025QW | U3415W ]                         Spyder 5 ✓
┌──────────────────────────────────────────────────────────────┐
│ Goal       [ Accurate                     ▾ ]                │
│            [✓] Make my displays match                        │
│                                                              │
│ Status     ✓ Calibrated 3 days ago · matches U3415W          │
│            Desktop-wide correction: needs patched compositor ⓘ│
│                                                              │
│            [ Calibrate… ]   [ Check ]     Expert details ›   │
└──────────────────────────────────────────────────────────────┘
```

- Display tabs use the monitor's model name. Displays are identified by EDID make, model and
  serial, never by connector name.
- Meter status in the header: found, not found, needs Spyder data (with an Import button
  that runs `oeminst`).
- **Check** runs a 1–2 minute verification of the current profile and reports one plain
  result ("Still accurate" / "Drifted, recalibrate") with the ΔE table in Expert details.

### Calibrate wizard

One step per screen, large text, one main button.

1. **What are you going for?** Goal and the match switch.
2. **Let your displays warm up.** A countdown, 15 minutes from when the display last woke,
   skippable.
3. **Place the Spyder here.** A ring drawn on the target display in the patch window.
   Meridian takes a test reading and moves on when it sees a stable bright patch.
4. **Adjusting brightness and color.** Automatic over DDC (live white point, brightness and
   a convergence indicator). Without DDC: guided monitor-menu steps with live bars, one
   control per screen.
5. **Measuring.** Progress and time remaining, nothing else.
6. **Done.** Before/after comparison and the plain result. Buttons: Keep, Undo.

With matching on, steps 3–5 repeat per display, and a first pass measures every display's
maximum before any adjustment.

### Expert details

Targets as numbers, patch count (Fast ~200 / Thorough ~800), meter correction type, ΔE
report, measurement history graph per display, and the raw files (`.ti3`, `.icc`).

## Engine

### Measurement

- **Patch window.** Meridian draws patches itself, in a fullscreen layer-shell surface on
  the chosen output, and runs `dispread`/`dispcal` with `-dweb:<port>`: Argyll serves the
  current patch color over HTTP and Meridian polls it, instead of a browser. This avoids
  XWayland and puts the patch on exactly the right output.
- **Single readings** (placement check, DDC adjustment loop): one long-lived `spotread`
  process, driven over stdin, results parsed from stdout. No process per reading.
- **Argyll output parsing** is one module with recorded transcripts as test fixtures.
- **Meter correction:** chosen per display from the EDID and backlight type, user-overridable
  in Expert details.

### Monitor control (DDC)

- Through the `ddc-i2c` crate, on graphics i2c buses only.
- Before any write, snapshot preset, brightness, contrast and gains, and save the snapshot
  to disk. Undo, cancel and next-launch crash recovery restore it.
- Order: find the preset that holds adjustable gains, then write gains and brightness.
  Restore writes the original preset after the gains.
- Adjustment loop: proportional steps on the gains toward the target white point, then
  brightness toward the target luminance, stopping within a tolerance or after a step
  limit.

### Profiles

- Phase 1 profiles contain no calibration curves (no `vcgt`), because nothing loads them.
  Hardware adjustment does the calibration; the profile describes the result.
- Built with `colprof` from `dispread` measurements. Matrix/shaper for Vivid and Accurate,
  LUT for Photo and Print.
- Installed to `~/.local/share/icc/` with a name carrying the display and date. Registered
  with colord over D-Bus when colord is running.
- In-app ⓘ: which apps use the profile today (color-managed apps), and that the desktop
  itself does not yet.

### Stored data

Per display under `$XDG_DATA_HOME/meridian/<edid-id>/`: every measurement set with its own
timestamp, the profiles, the DDC snapshot. Status, history and "last calibrated" rebuild
from these files on launch; nothing lives only in the window.

### Speed

Fast mode is the default: about 200 patches chosen by Argyll's `targen` for the profile type.
Thorough mode exists in Expert details. One instrument session per run.

## Packaging

- `.deb`: depends on `argyll`; ships a udev rule for meters and `/dev/i2c-*` for distros
  without the logged-in-user ACL.
- Flatpak: bundles Argyll, `--device=all` for USB and i2c. Host permission setup that a
  Flatpak cannot do is detected and explained; without DDC, the wizard falls back to guided
  monitor-menu steps.
- App ID `io.github.prestonbrown.Meridian`, package `cosmic-ext-meridian`.
- License: GPL-3.0-or-later. Argyll is AGPL-3.0 and runs as a separate process.

## Phase 2 (stretch): compositor support

A patched cosmic-comp, carried by us, that applies per-output calibration and gamut
conversion. Out of scope for phase 1, except for one seam: Meridian writes each display's
profile assignment (EDID id → profile path, whether curves should be loaded) to a
cosmic-config entry. A stock compositor ignores it; a patched one applies it. Meridian
detects the patched compositor and changes the status line accordingly. The details of
detection and of gamut conversion (CRTC color matrix vs. shader) get designed then.

## Testing

- Unit tests: goal → target mapping, the matching target computation, the DDC adjustment
  loop against a simulated monitor (gains → white point), DDC write ordering and restore,
  Argyll transcript parsing.
- A `--fake-meter` and `--fake-ddc` mode so the whole wizard runs without hardware, for UI
  work and screenshots.
- Hardware runs on the two Dells with the Spyder 5 before each release.

## Decided

- License: GPL-3.0-or-later.
- No panel applet in the first release. A "recalibrate due" reminder waits for it.
