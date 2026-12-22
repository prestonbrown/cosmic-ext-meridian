# Meridian: display calibration for COSMIC

Phase 1 is what the app does now. Phase 2 is a later goal.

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

It ships as a `.deb`. A Flatpak can be built from `packaging/flatpak`.

### Why it needs to exist

DisplayCAL is the full GUI for ArgyllCMS on Linux. It offers every setting up front, and its
default measurement runs are long. Meridian does less, with fewer decisions and shorter runs.

COSMIC itself cannot apply calibration. cosmic-comp has no ICC support and no
`wp_color_management_v1` ([cosmic-epoch#411](https://github.com/pop-os/cosmic-epoch/issues/411),
[cosmic-comp#1384](https://github.com/pop-os/cosmic-comp/issues/1384)), so DisplayCAL on
COSMIC builds a profile that only color-managed apps use and loads no calibration curves.
Phase 2 is a separately carried compositor that does.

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

## Anti-goals (it fails even if it works)

- A main page full of settings.
- Leaving a monitor in a changed preset, gain or brightness that the user did not accept.
- Promising desktop-wide correction that the compositor is not applying. The UI says what
  is and is not in effect.

## What was verified on real hardware (2026-12-18 and 2026-12-19)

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
- Full runs on the U4025QW with the Spyder 5 taped flush (2026-12-19), 90 patches each:

  | Goal | Time | Brightness | White from D65 (u'v') | ΔE2000 average | worst |
  |---|---|---|---|---|---|
  | Vivid | 9 min 21 s | 155.7 cd/m² | 0.0007 | 0.33 | 0.64 |
  | Accurate (sRGB preset) | 9 min 8 s | 119.8 cd/m² | 0.0087 | 0.53 | 1.73 |

- The U4025QW's sRGB preset has a fixed white on the green side of D65. Meridian cannot
  correct it, because the preset ignores gains.
- Snapshot, adjustment and confirmed restore work on the U4025QW: all settings read back
  as they were after every run.
- `dispread -dweb` crashes in the Ubuntu build of Argyll 3.3.0.
- cosmic-comp offers the layer shell only to apps outside a sandbox.
- A Spyder 5 reading in complete darkness takes about 20 seconds and returns zero.

## The model the user sees

### Goals

The first row of the main window is "What are you going for?". Each goal maps to a target;
Expert details shows and edits the numbers.

| Goal | White point | Brightness | Tone curve | Gamut |
|---|---|---|---|---|
| Vivid | D65 | as bright as is comfortable, default 160 cd/m² | sRGB | native |
| Accurate | D65 | 120 cd/m² | sRGB | sRGB (monitor's sRGB mode where it has one) |
| Photo editing | D65 | 120 cd/m² | gamma 2.2 | native, profiled |
| Print matching | D50 | 90–100 cd/m² | gamma 2.2 | native, profiled |

The default numbers live in one table in the code. Expert details can change a goal's white
point and brightness. A changed goal remembers the default it was changed from, so a newer
default is offered instead of hidden.

### Matching

A separate switch beside the goal: **Make my displays match**. With it on, displays share
one target. Meridian calibrates them in turn, and when one cannot reach the brightness of
the ones before it, those go around again at the lower brightness:
- White point: the goal's white point.
- Brightness: the goal's brightness, capped at the dimmest display's maximum at that white
  point.
- Gamut: in phase 1, matching covers white point and brightness, the differences people see
  first. Tone curve and gamut matching need the compositor (phase 2).

With Vivid and matching both on, the switch says that the display with more color will stay
more vivid.

### Until phase 2, on a wide-gamut display

For goals whose gamut is sRGB, Meridian switches a wide-gamut monitor to its sRGB preset
where the monitor has one, then measures what that preset achieves. If the preset locks the
gains, the remaining white-point error goes into the ICC profile and the UI says the
desktop itself keeps it.

## Screens

Standalone libcosmic app. No COSMIC Settings page (upstream code).

### Main window

Top to bottom: a drawing of the displays, arranged as the desktop has them, the goals as cards that show one photo the way each goal treats it, a brightness slider, and the match switch, a row per display with its status and a Check
button, what applies to the whole desktop (with an ⓘ), the meter's state beside the Calibrate
button, and Expert details, closed.

- Displays are identified by EDID make, model and serial, never by connector name.
- Without a meter, or while something else stands in the way, the reason replaces the meter's
  name and Calibrate is off. A Spyder without its display data gets an Import button that
  runs `oeminst`.
- **Check** measures a calibrated display again and compares it with its last calibration.
- A run that was interrupted by a crash puts a "Put settings back" row at the top.

### Calibrate wizard

One step per screen, large text, one main button.

1. **Let your displays warm up.** 15 minutes counted from when Meridian opened, skippable.
2. **Put the meter on the display.** A drawing shows which one. Nothing is covered or measured
   until the user says the meter is in place. If the readings then do not follow the screen,
   Meridian uncovers it and asks again.
3. **Adjusting brightness and color.** Automatic over DDC. Without DDC: live bars and one
   instruction at a time for the monitor's own controls.
4. **Measuring colors**, then **checking the result.**
5. **Done.** The results page below. Buttons: Keep, Undo.

One progress bar and one time estimate cover the whole run, every step and every display. The
bar never moves back, and waiting for the user does not count as progress.

With matching on, steps 2 to 4 repeat per display. The patch covers the display being
measured, so a caption along its bottom edge repeats the step and the time left.

With another display connected, the patch leaves the keyboard alone, so work can go on there.
A click on the patch gives it the keyboard, and a click elsewhere takes it back. A Flatpak's full-screen
window cannot do this: the compositor decides its focus.

### Results

Shown after a calibration or a check, and from the Results button on a calibrated display.

- **Side by side**, after matching: whether the whites look the same, and how close the
  brightness is.
- **Color range.** The colors each display can show are lit in a diagram of what the eye can
  see, with sRGB as a dashed outline and coverage in words.
- **Per display.** White before and after, brightness, and 16 checked colors as squares: the
  color aimed for on the left half, the measured one on the right.

### Match by eye

Two panels can measure the same and look different: a meter's correction may not fit the panel,
and eyes differ on narrow-band light. Seen on 2026-12-19: the U4025QW and U3415W measured 0.0006
u'v' apart after matching, and the 40-inch looked yellower.

The user names the display that looks right. The same white, gray or photo then covers both, and
a card on the other one moves its warmth, green and brightness. A second brightness slider moves
both displays and keeps the difference between them, until a first display has been matched. The card stays away from the edge
between the displays. It uses the same gains, snapshot and undo as a calibration, and needs no
meter. It is recorded as made by eye, with no accuracy. The next calibration replaces it.
A display in its sRGB mode stays in it, so there only the brightness moves.

A Flatpak cannot cover the displays. There the controls are in the window.

The record holds how both displays were set. A later matching run goes to the display that looked
right first, sets each display that way once more and reads its white. The other display is then
aimed at what the first one reached, times the ratio of those two readings. This follows the eye
whatever the meter misreads about a panel, and also when the first display is in a mode whose
white is fixed. The newest match decides. A switch turns this off.

### Setups

Named monitor settings for all displays, in `setups.json` beside the history. Using one sets every
connected display it names, or none: settings are saved first and put back on any failure. A gain
is written only in the preset where the monitor is known to keep it.

Before the first calibration or match by eye changes a monitor, a setup named **Before calibration** is saved,
when every display of the run can be read and none has that name. It is never replaced. Failing to save it
warns and does not stop the run.

### Status

Meridian reads the monitors' settings when it starts, when its window gets the keyboard, and after
every job. A display counts as calibrated while it has the settings of a calibration, or is in
that color mode with the settings of a later match by eye or of a setup. The newest calibration
that fits the settings is the one shown and the one a check compares with. A check counts only for
the settings it was made with.

### Expert details

Targets as numbers, patch count (Fast 90 / Thorough 400), meter correction type, ΔE, the last
eight measurements per display, and the folder with the raw files (`.ti3`, `.icc`).

## Engine

### Measurement

- **Patches.** Meridian draws them itself on the chosen output: a layer-shell surface, or a
  full-screen window where the compositor offers no layer shell, as in a Flatpak.
- **Readings.** One long-lived `spotread` process per display, driven over pipes. Meridian
  writes the results to a `.ti3` file for `colprof`.
- **Argyll output parsing** is one module with recorded transcripts as test fixtures.
- **Meter correction:** chosen per display from the EDID and backlight type, user-overridable
  in Expert details.

Some meters must find their own zero, capped or on their base, each time Argyll opens them. The
question comes before placing the meter, once per display. Argyll's zero for a Spyder X lasts 30
minutes. That is enough for a Fast run on one display. If it expires during a longer run, the run
stops, puts the settings back and says why.

### Monitor control (DDC)

- Through the `ddc-i2c` crate, on graphics i2c buses only.
- Before any write, snapshot preset, brightness, contrast and gains, and save the snapshot
  to disk. Undo, cancel and next-launch crash recovery restore it.
- Order: find the preset that holds adjustable gains, then write gains and brightness.
  Restore writes the original preset after the gains.
- Adjustment loop: proportional steps on the gains toward the target white point, then
  brightness toward the target luminance, stopping within a tolerance or after a step
  limit.

### Guards during a run

- Before any monitor write, including restoring an interrupted run's settings, the gamma
  table of each measured output is read. A table that is not the identity (within 256 of the
  exact ramp, which covers the kernel's `i << 8`) stops the run with the name of the display
  and "turn it off to measure": a tint from Night Light or another color tool changes the
  light the meter sees. It is checked again before each batch of patches.
- The table is read, never written, and without DRM master: the CRTC's `GAMMA_LUT` blob,
  or the legacy table where a driver has none. The output is found by connector name:
  `/sys/class/drm/cardN-<name>` gives the card and the DRM connector id, and the connector's
  encoder gives the CRTC. The name is the compositor's output name, so two monitors with the
  same EDID stay apart. A table that cannot be read gives a notice, and the run goes on.
- Brightness is read before each batch of patches. If it differs from the last value
  Meridian set or read, the run stops and restores the settings, saying the brightness keys
  or a brightness applet likely changed it.

### Profiles

- Phase 1 profiles contain no calibration curves (no `vcgt`), because nothing loads them.
  Hardware adjustment does the calibration; the profile describes the result.
- Built with `colprof`. Matrix/shaper for Vivid and Accurate,
  LUT for Photo and Print.
- Installed to `~/.local/share/icc/` with a name carrying the display and date. Not
  registered with colord.
- In-app ⓘ: which apps use the profile today (color-managed apps), and that the desktop
  itself does not yet.

### Stored data

Per display under `$XDG_DATA_HOME/meridian/<edid-id>/`: every measurement set with its own
timestamp, the profiles, the DDC snapshot. Status, history and "last calibrated" rebuild
from these files on launch; nothing lives only in the window.

### Speed

Fast mode is the default: 90 patches chosen by Argyll's `targen` for the profile type.
Thorough mode exists in Expert details. One instrument session per run.

## Packaging

- `.deb`: depends on `argyll`; ships a udev rule for `/dev/i2c-*` and loads `i2c-dev`.
  Argyll's own package has the rule for meters.
- Flatpak: bundles Argyll, `--device=all` for USB and i2c. The README explains
  the host permission setup that a Flatpak cannot do. Without DDC, the wizard falls back to
  guided monitor-menu steps.
- App ID `io.github.prestonbrown.Meridian`, package `cosmic-ext-meridian`.
- License: GPL-3.0-or-later. Argyll is AGPL-3.0 and runs as a separate process.

## Phase 2 (stretch): compositor support

A patched cosmic-comp, carried by us, that applies per-output calibration and gamut
conversion. Out of scope for phase 1, including the seam between the two: Meridian will write each display's
profile assignment (EDID id → profile path, whether curves should be loaded) to a
cosmic-config entry. A stock compositor ignores it; a patched one applies it. Meridian
detects the patched compositor and changes the status line accordingly. The details of
detection and of gamut conversion (CRTC color matrix vs. shader) get designed then.

Two decisions for that seam, not yet built:

- The entry does not live under Meridian's own app id, so that Night Light and a
  compositor can read it without depending on Meridian. Planned id
  `io.github.cosmic_ext.DisplayCalibration`, key `outputs`, value `{ profile, load_curves }`
  per output, with the EDID id in the same form as `$XDG_DATA_HOME/meridian/<edid-id>/`.
  It is written only when a profile with curves is kept.
- Meridian never writes the gamma table. If curves are needed before phase 2, they go
  through that entry and whichever single program reads it (Night Light composed with the
  base curve, or the patched compositor). Two writers of one table always fight.

## Testing

- Unit tests: goal → target mapping, the matching target computation, the DDC adjustment
  loop against a simulated monitor (gains → white point), DDC write ordering and restore,
  Argyll transcript parsing.
- `--demo` runs the whole app on simulated displays and a simulated meter. In debug builds
  `MERIDIAN_SCRIPT` presses the buttons, for screenshots.
- Hardware runs on the two Dells with the Spyder 5 before each release.

## Decided

- License: GPL-3.0-or-later.
- No panel applet in the first release. A "recalibrate due" reminder waits for it.
