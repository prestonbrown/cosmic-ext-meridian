<img src="packaging/io.github.prestonbrown.Meridian.svg" alt="" width="96" align="right">

# Meridian

Meridian calibrates displays on the COSMIC™ desktop. It measures each display with a colorimeter, sets the monitor's brightness and white point, and builds an ICC profile. It can also make several displays match.

![Main window](docs/screenshots/home.png)

This is an early version (0.1.1). It has been used with one meter, a Spyder 5, and two Dell monitors.

## What you need

- A colorimeter that [ArgyllCMS](https://www.argyllcms.com/) supports over USB. See [Meters](#meters). Without one, you can still match two displays by eye.
- COSMIC on Wayland.
- Monitors that accept settings over DDC/CI, if you want Meridian to adjust them for you. Many have a DDC/CI switch in their own menu. For a display without it, such as a laptop panel, Meridian shows you what to change.

## Using it

1. Pick what you are going for.
2. Press **Calibrate**.
3. Hang the meter on the screen when asked. A run with a Spyder 5 takes about 10 minutes per display.
4. Look at the result, then keep it or undo it.

Turn off Night Light and other color tints first. They change the light the meter sees, so Meridian stops and names the display when it finds one.

| Goal | White | Brightness | Colors |
|---|---|---|---|
| Vivid | D65 | 160 cd/m² | Everything the display has |
| Accurate | D65 | 120 cd/m² | sRGB, on monitors with that mode |
| Photo editing | D65 | 120 cd/m² | Everything the display has, with a more detailed profile |
| Print matching | D50 | 100 cd/m² | Everything the display has, with a more detailed profile |

Every goal has a **Brightness** slider, for a brighter or dimmer result than the table. Matching displays stay at what the dimmest one can reach.

**Expert details** has the numbers behind the goal, the measurements and the history of each display.

**Check** measures a calibrated display again and tells you whether it has drifted.

![Result](docs/screenshots/review.png)

## Matching by eye

![Matching two displays by eye](docs/screenshots/by-eye.jpg)

Meters can misread some panels, and two panels that measure the same can still look different. **Match by eye** fills both displays with the same white, gray or photo. You adjust one until it looks like the other, and can make both brighter or dimmer together. It needs no meter, and it can follow a calibration.

The result is your own judgment. Meridian records it as matched by eye and shows no accuracy for it.

With **Follow my match by eye** on, later calibrations that match displays keep what you saw. Meridian sets both displays as they were when they looked the same, measures the difference, and aims at that.

A Flatpak cannot cover the displays, so there you open the same page or photo on both yourself.

## Setups

A setup is the brightness, contrast, color mode and color settings of all displays under a name. Save one for day and one for night, or one vivid and one matched, and press **Use** to change every display at once.

## What changes on the desktop

- **Brightness and white** are set in the monitor, so they apply to everything.
- **The color profile** applies only in apps that use profiles, such as GIMP, darktable and Krita. Choose the Meridian profile in the app. COSMIC does not apply display profiles to other windows yet.
- Profiles are saved in `~/.local/share/icc`. Meridian does not register them with colord.

If a wide-gamut monitor looks oversaturated next to a standard one, use the Accurate goal. It switches the monitor to its sRGB mode, if it has one.

## Your monitor's settings

Meridian saves a monitor's settings before it changes anything. Cancel, Undo, Esc and closing the window all put them back. If the computer stops partway through, Meridian offers to put them back the next time it starts.

On a display Meridian cannot control, you change the settings yourself, and they stay as you leave them. That includes two identical monitors that the graphics driver does not tell apart.

## Install

### Debian, Ubuntu, Pop!_OS

Download the `.deb` from the [releases page](https://github.com/prestonbrown/cosmic-ext-meridian/releases). It needs Ubuntu 24.04 or newer, or Debian 13.

```sh
sudo apt install ./cosmic-ext-meridian_*_amd64.deb
```

### Flatpak

There is no ready-made Flatpak yet. The manifest is in `packaging/flatpak` and includes the ArgyllCMS tools.

A Flatpak cannot give itself access to the hardware. On the host, install the `ddcutil` and `argyll` packages, or copy `packaging/60-meridian-i2c.rules` to `/etc/udev/rules.d/`, load the `i2c-dev` module, and install ArgyllCMS's `55-Argyll.rules`.

### From source

```sh
sudo apt install argyll libwayland-dev libxkbcommon-dev
cargo build --release
```

## Meters

| Meter | State |
|---|---|
| Spyder 5 | Tested |
| Spyder 1 to 4, i1Display Pro, ColorMunki Display and Smile, i1 Display 1 and 2, Huey, DTP92, DTP94, ColorHug, HCFR, EX1 | Should work, not tested |
| Spyder X and X2, i1 Pro, ColorMunki Photo, i1 Studio | Should work, not tested. These are zeroed before each display, and Meridian tells you how. |
| Meters on a serial port, such as Klein and JETI | Not supported |

Reports about meters that are not tested are welcome.

The Spyder 4 and 5 need display data from Datacolor's own installer. If it is missing, Meridian shows **Import Spyder data**. Choose the installer file that came with the meter.

## Trying it without a meter

`meridian --demo` uses two simulated displays and a simulated meter. It changes nothing on your system.

## License

GPL-3.0-or-later. The ArgyllCMS tools are separate programs under their own license, the AGPL 3. `THIRD-PARTY-LICENSES.md` lists the Rust crates.

COSMIC is a trademark of System76, Inc. Meridian is an independent project and is not affiliated with or endorsed by System76.
