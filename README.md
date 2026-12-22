<img src="packaging/io.github.prestonbrown.Meridian.svg" alt="" width="96" align="right">

# Meridian

Meridian calibrates displays on the COSMIC™ desktop with a USB colorimeter: it sets each monitor's brightness
and white, builds an ICC color profile and checks the result. It can also match several displays to each other,
with the meter or by eye.

![The main window with two simulated displays](docs/screenshots/home.png)

The [manual](docs/MANUAL.md) explains each task and what the settings mean. This is an early version that has
been used with one meter, a Spyder 5, and two Dell monitors.

## What it does

- Calibrates for one of four goals: Vivid, Accurate, Photo editing or Print matching.
- Adjusts the monitor over DDC/CI, or tells you what to change in the monitor's menu.
- Matches the brightness and white of several displays.
- Checks later whether a calibrated display has drifted.
- Saves monitor settings under a name, to switch all displays together.

Brightness and white are set in the monitor, so they apply to everything. The color profile applies only in
apps that use profiles, such as GIMP, darktable and Krita.

## What you need

- COSMIC on Wayland.
- [ArgyllCMS](https://www.argyllcms.com/), which the package installs.
- A colorimeter that ArgyllCMS supports over USB, to calibrate. See [Meters](docs/MANUAL.md#meters).
- Without one, you can match two or more displays by eye. There is no by-eye calibration of a single display.
- A monitor that accepts DDC/CI, to have Meridian adjust it. Matching by eye needs it on every display you move.

## Install

On Pop!_OS, Ubuntu 24.04 or newer, or Debian 13 (64-bit Intel or AMD), download the `.deb` from the
[releases page](https://github.com/prestonbrown/cosmic-ext-meridian/releases):

```sh
sudo apt install ./cosmic-ext-meridian_*_amd64.deb
```

The release also has `SHA256SUMS`. There is no ready-made Flatpak.

## Start

1. Turn off Night Light and other color tints.
2. Open Meridian, pick a goal and press **Calibrate**.
3. Put the meter on the screen when asked.
4. Look at the result, then **Keep** or **Undo** it.

Meridian saves how your displays were before its first change as a setup named **Before calibration**, so you
can [go back](docs/MANUAL.md#going-back) after keeping a result.

To look around without a meter, close Meridian and run `meridian --demo`. It uses two simulated displays and a
simulated meter, and keeps its files in a temporary folder.

## Keys

| Key | Does |
|---|---|
| Esc | Stops a run or match and puts the settings back; on a new result, the same as Undo |
| Tab, Shift+Tab | Moves to the next or previous button or field |
| Space or Enter | Presses the button that has the keyboard |
| Enter | Confirms on the patch screen when you adjust a monitor by hand; saves a setup's name |

## Where data is stored

| Where | What |
|---|---|
| `~/.config/meridian/settings.json` | Your goal and other choices |
| `~/.local/share/meridian/` | Results, measurements and setups |
| `~/.local/share/icc/` | The color profiles |
| `~/.local/state/meridian/restore/` | Monitor settings saved while they are being changed |

The `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME` variables move them.

## What it connects to

Nothing on the network. It talks to the compositor, to monitors over DDC/CI, to the meter through ArgyllCMS
programs, and to the session D-Bus. Links in the About panel open in your browser.

## Known limits

- COSMIC does not apply display profiles to the desktop or to apps that ignore profiles.
- Meridian does not set gamma, and does not register profiles with colord.
- No printer, scanner or HDR calibration.
- Two identical monitors that the graphics driver cannot tell apart are adjusted by hand.
- A Flatpak cannot cover the displays for matching by eye.

## Building

You need Rust (the version in `rust-toolchain.toml`).

```sh
sudo apt install argyll libwayland-dev libxkbcommon-dev pkg-config
cargo build --release
./target/release/meridian
```

`packaging/package.sh` builds the `.deb` into `dist/`. A build from source cannot reach monitors until the
`i2c-dev` module is loaded and `packaging/60-meridian-i2c.rules` is in `/etc/udev/rules.d/`.

The Flatpak manifest is in `packaging/flatpak` and includes the ArgyllCMS tools. A Flatpak cannot set up
hardware access itself: on the host, install the `ddcutil` and `argyll` packages, or copy the rule above, load
`i2c-dev` and install ArgyllCMS's `55-Argyll.rules`.

## License

GPL-3.0-or-later. The ArgyllCMS tools are separate programs under their own license, the AGPL 3.
`THIRD-PARTY-LICENSES.md` lists the Rust crates.

COSMIC is a trademark of System76, Inc. Meridian is an independent project and is not affiliated with or
endorsed by System76.
