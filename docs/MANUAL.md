# Meridian manual

Meridian calibrates displays on the COSMIC desktop. Calibrating means measuring what a display really shows
and adjusting it toward a chosen target. For installing and building, see the [README](../README.md).

## Contents

- [Before you start](#before-you-start)
- [The main window](#the-main-window)
- [Goals and targets](#goals-and-targets)
- [Calibrating with a colorimeter](#calibrating-with-a-colorimeter)
- [Reading the result](#reading-the-result)
- [Going back](#going-back)
- [Matching by eye](#matching-by-eye)
- [Checking for drift](#checking-for-drift)
- [Setups](#setups)
- [Using the color profile](#using-the-color-profile)
- [Expert details](#expert-details)
- [Meters](#meters)
- [Keyboard reference](#keyboard-reference)
- [Command line](#command-line)
- [Files](#files)
- [Troubleshooting](#troubleshooting)

## Before you start

**With a colorimeter**, a small USB sensor that you lay against the screen, Meridian can set brightness and
white to numbers, build a color profile and tell you how accurate the result is. See [Meters](#meters).

**Without one**, you can only [match displays by eye](#matching-by-eye): make two or more look like the one you
like best. A single display cannot be calibrated by eye.

On the monitor:

- Turn on **DDC/CI** in the monitor's own menu, if it has that switch. It lets the computer change the
  monitor's settings. Laptop screens usually have no DDC/CI.
- Turn off automatic brightness and picture modes that change with the content.
- Let the display be on for 15 minutes.

On the computer, turn off Night Light and other color tints. Leave the brightness keys alone during a run.

## The main window

![The main window after a calibration](screenshots/home.png)

From the top:

- A drawing of your displays as they sit on the desktop. A green mark means a display is calibrated; an amber
  one means a calibrated display has changed or drifted.
- The goal, the brightness slider and the **Make my displays match** switch.
- One line per display with its state.
- [Setups](#setups), when at least one monitor can be read over DDC/CI.
- The meter's state and the **Calibrate** button. When calibrating is not possible, the reason is shown here.

## Goals and targets

A target is what a calibration aims for.

- **White point**: the tint of white. It is named by numbers such as D65. A lower number is warmer (more
  yellow), a higher one cooler (more blue). D65 is the usual white of computer screens; D50 is close to paper
  under a viewing lamp.
- **Brightness**: how much light white gives off, in cd/m² (candelas per square meter). About 120 is
  comfortable in an ordinary room; a bright room needs more.
- **Color range**: how saturated the strongest colors are. sRGB is the range most photos and web pages are
  made for. Many newer monitors can show more, which makes ordinary pictures look oversaturated.
- **Gamma**: how quickly shades get lighter between black and white. Monitors are normally set to 2.2.
  Meridian does not change it. Choose it in the monitor's menu if it offers a choice; the color profile records
  what the display does.

| Goal | White point | Brightness | Color range | Choose it for |
|---|---|---|---|---|
| Vivid | D65 | 160 cd/m² | Everything the display has | Games, video, a bright room |
| Accurate | D65 | 120 cd/m² | sRGB, on monitors with that mode | Everyday work and the web |
| Photo editing | D65 | 120 cd/m² | Everything the display has | Editing in apps that use profiles |
| Print matching | D50 | 100 cd/m² | Everything the display has | Comparing the screen with prints |

Accurate is the choice if you are unsure. Photo editing and Print matching build a more detailed profile.

A monitor's sRGB mode has a fixed white, so with Accurate the white can stay slightly off. If that bothers you,
or two displays should look as alike as possible, try Vivid.

The **Brightness** slider (80 to 300) changes the chosen goal's brightness from the next calibration on.

**Make my displays match** (shown with two or more, on at first) gives them the same white and brightness. A
dim display limits the others. It does not give them the same color range.

## Calibrating with a colorimeter

1. Plug in the meter. The line beside the button says when it is connected.
2. For a Spyder 4 or 5, press **Import Spyder data…** if it is shown, and choose the installer file that came
   with the meter. You do this once.
3. Pick a goal and press **Calibrate**. With matching off, each display has its own **Calibrate…** button.
4. **Let your displays warm up.** The count is 15 minutes from when Meridian opened. If the displays have been
   on for a while, press **Start now**.
5. Some meters first ask to be zeroed: put the cap on or set the meter on its base, as the screen says, and
   press **Continue**.
6. Put the meter flat against the glass near the middle of the display named. Tilt the screen back a little so
   the meter rests on it, then press **The meter is in place. Start**.

   ![Meridian asking for the meter on one display](screenshots/meter.png)

7. The display fills with changing colors while Meridian adjusts and measures it. Do not move the meter. A
   caption along the bottom shows the step and the time left.
8. With several displays, move the meter when asked.
9. Look at the [result](#reading-the-result) and press **Keep** or **Undo**.

With a Spyder 5, a run takes about 10 minutes per display. Meridian may measure a display again if a later one
cannot get as bright.

To stop, press Esc or **Cancel**; the monitor's settings are put back. With more than one display, the colored
screen does not take the keyboard, so you can keep working on another one. Click it first to use Esc there.

### Adjusting a monitor by hand

If Meridian cannot control a monitor, it shows bars for red, green, blue and brightness, with one instruction
such as "Lower red a little". Write down the monitor's own values first: Cancel, Undo and setups may not be
able to change them back. Then use the monitor's buttons until every bar is centered, and press **Continue**, or
Enter on the colored screen.

## Reading the result

![The result for two displays](screenshots/review.png)

- **Side by side** (two matched displays): whether the brightness and the whites match.
- **Color range**: the triangles are what each display can show. The dashed one is sRGB.
- **White before** and **White after**: the two squares show the tint.
- **Brightness**: what was measured and what was aimed for.
- **Colors**: each square is one test color, the wanted one on the left and the measured one on the right. A
  visible seam means that color is off. The accuracy line applies to apps that use the profile.

**Keep** installs the profile and leaves the monitor as it is now. **Undo** puts the monitor back. Esc or
closing the window at this point is the same as Undo.

Later, **Results** on a display's line shows its last result again.

## Going back

| When | What to do |
|---|---|
| During a run | **Cancel** or Esc |
| On the result page | **Undo** |
| After **Keep** | Press **Use** on **Before calibration**, or on a setup you saved |
| The computer or Meridian stopped partway | Open Meridian and press **Put settings back** |

Before Meridian first calibrates a display or matches it by eye, it saves how that display is set in a
[setup](#setups) named **Before calibration**. Press **Use** on it to go back.

- It holds each monitor's color mode, brightness, contrast and color values.
- A display you calibrate later is added to it. One that is already in it is not saved again.
- A display that cannot be read over DDC/CI is left out. The window says so and the run goes on. The next run
  tries again and saves the display as it is then.
- To save the displays afresh at the next run, delete the setup.
- If you calibrated with version 0.1.1 or older, it holds those calibrated settings. Older versions did not save
  the ones before.

A setup only holds the color mode in use when it was saved. If calibration changed the color values of another
mode (often called User or Custom), those stay. The monitor menu's factory reset clears them.

To stop using a profile, pick another one in the app that uses it, or delete the file from `~/.local/share/icc`.

**Put settings back** appears at the top of the window after an interrupted run. If it fails, you can try again
or press **Keep current settings**.

## Matching by eye

Two displays can measure the same and still look different, and matching by eye also works with no meter. You
need two or more displays, and DDC/CI on each one you move.

![The same photo on two displays, with sliders on the lower one](screenshots/by-eye.jpg)

1. Press **Match by eye…**.
2. Choose the display that looks right to you.
3. The same picture fills both displays. A card with sliders is on the one to change.
4. With **White** shown, move **Cooler/Warmer** and **Pinker/Greener** until the two whites agree.
5. Set **Dimmer/Brighter**. **Both displays** moves the two together.
6. Check with **Gray** and **Photo**.
7. Press **They match. Keep**. With three or more displays, **Next display** comes first.

**Start over** returns the sliders to where they were. **Undo** puts both monitors back.

A display in its sRGB mode has a fixed color, so only its brightness can move. To match color, make that one
the display that looks right.

No accuracy is shown, because nothing was measured. The next calibration replaces the match. With **Follow my
match by eye** on (shown once you have matched), a matching calibration aims at what looked the same to you
instead of equal readings.

In a Flatpak the displays are not covered: the sliders are in the window, and you open the same white page or
photo on both.

## Checking for drift

Displays change as they age. **Check** on a display's line measures it against its last calibration, in about a
minute, without changing the monitor. It needs the meter.

The line then says either that the display is still accurate or that it drifted. Drifted means the white moved,
brightness changed by more than 10%, or colors are visibly off. Calibrate it again.

## Setups

A setup is how all displays are set, under a name: for example one for day and one for night.

- **Save**: set the monitors as you like, type a name under **Setups** and press **Save**. An existing name
  shows **Replace**.
- **Use**: changes every connected display the setup knows. If one refuses, the others are put back.
- The trash button deletes a setup. **Undo** in the message that follows brings it back. Only **Before
  calibration** asks first, and cannot be brought back.

Displays that cannot be read over DDC/CI are left out. Identical monitors without a serial number are told apart
by the port they are on, so keep each on its port.

## Using the color profile

Brightness and white are stored in the monitor and apply everywhere. The profile is a file that describes the
display's colors, and only apps that use profiles read it.

In such an app (GIMP, darktable and Krita are examples), open its color management settings and choose the file
for that display from `~/.local/share/icc`. The files are named `meridian-<display>-<number>.icc`, and the
highest number is the newest. In the app's list the profile is called after the monitor, followed by
"(Meridian" and the date and time it was made, such as "(Meridian 2026-12-22 14:05)".

COSMIC does not apply profiles to other windows. Meridian does not register profiles with colord.

## Expert details

Press **Expert details** at the bottom of the window.

![Expert details](screenshots/expert.png)

| Setting | Values | Default |
|---|---|---|
| White point | D50, D55, D65, D75 | The goal's |
| Brightness | 40 to 500 cd/m², in steps of 5 | The goal's |
| Measurement | Fast (90 color patches) or Thorough (400) | Fast |
| Backlight, per display | The types your meter knows | White LED |

- White point and brightness belong to the chosen goal. **Use default** restores them.
- Thorough takes about half an hour per display with a Spyder 5.
- Set **Backlight** to what your monitor's specifications say. The wrong one skews the measured white.

Below are the measured white and its distance from the target, brightness, color error, the monitor's settings,
and the last eight results. Color error is ΔE2000: about 1 is hard to see. Meridian calls a result accurate at
2 or less on average and 5 or less at worst. **Open folder** shows the measurement files.

## Meters

| Meter | State |
|---|---|
| Spyder 5 | Tested |
| Spyder 1 to 4, i1Display Pro, ColorMunki Display and Smile, i1 Display 1 and 2, Huey, DTP92, DTP94, ColorHug, HCFR, EX1 | Should work, not tested |
| Spyder X and X2, i1 Pro, ColorMunki Photo, i1 Studio | Should work, not tested. Meridian asks you to zero them. |
| Meters on a serial port, such as Klein and JETI | Not supported |

With several meters plugged in, ArgyllCMS's first one is used. Reports about untested meters are welcome on the
[issues page](https://github.com/prestonbrown/cosmic-ext-meridian/issues).

## Keyboard reference

| Key | Does |
|---|---|
| Esc | Stops a run or match and puts the settings back |
| Esc | On a new result, the same as **Undo** |
| Esc | Closes the About panel, or leaves the warm-up and result pages |
| Tab, Shift+Tab | Moves to the next or previous button or field |
| Space or Enter | Presses the button that has the keyboard |
| Enter | On the colored screen while adjusting by hand, continues |
| Enter | In the setup name field, saves |

Sliders, switches and drop-down lists cannot be reached with the keyboard. Space does not press the window's own
minimize, maximize and close buttons; Enter does.

## Command line

| Command | Does |
|---|---|
| `meridian` | Opens the window, or brings the open one forward |
| `meridian --demo` | Uses two simulated displays and a simulated meter |
| `meridian --help` | Lists these options |
| `meridian --version` | Prints the version |

Any other option prints an error and exits with status 2.

Close Meridian before starting the demo. The demo needs ArgyllCMS, does not touch your monitors or your saved
data, and keeps its files in a temporary folder.

## Files

| Where | What |
|---|---|
| `~/.config/meridian/settings.json` | Goal, matching, targets you changed, patch count, backlight types |
| `~/.local/share/meridian/<display>/` | One `.json` per calibration, check or match by eye, and `.ti3` measurements |
| `~/.local/share/meridian/setups.json` | Setups |
| `~/.local/share/icc/` | Color profiles |
| `~/.local/state/meridian/restore/` | Monitor settings saved while they are being changed |
| `~/.local/share/ArgyllCMS/` | Imported Spyder data |

A Flatpak keeps the first three and the restore folder under `~/.var/app/io.github.prestonbrown.Meridian/`.

## Troubleshooting

**"ArgyllCMS is not installed. Meridian needs it to measure."** Install the `argyll` package.

**"Connect your colorimeter to begin."** Plug the meter into USB. Only [USB meters](#meters) are found.

**"Getting the meter ready…" does not go away.** ArgyllCMS cannot open the meter. Plug it in again, close other
programs that use it, and check that ArgyllCMS's udev rules are installed.

**"The meter did not see this display."** Check that it is on the display named, with the sensor against the
glass.

**"The meter did not answer."** Check the cable, then press Start again.

**"… is tinted by Night Light or another color tool."** Turn it off, then calibrate again.

**"The brightness of … changed … during the run."** A brightness key or applet changed it. Start again and leave
it alone.

**Meridian asks you to use the monitor's buttons.** Turn on DDC/CI in the monitor's menu. Some docks and
adapters do not pass it on; try a direct cable. If you have only just installed Meridian, restart the computer. Some monitors have
no adjustable color settings.

**"… cannot be adjusted from the computer."** In matching by eye, choose that display as the one that looks
right. A setup cannot change it.

**"… did not answer, so its settings were not saved."** Try saving again; check DDC/CI.

**"… still has changed settings"** or **"Not everything could be put back".** Check that the monitor is on and
connected, then press **Put settings back**. With identical monitors, connect each to the port it was on.

**"the meter needs zeroing again."** Start over. A Thorough run can outlast a meter's zero; use Fast.

**"Nothing was imported: …"** Choose the installer file that came with the Spyder.

**No result is accurate.** Check the **Backlight** setting and that no tint or automatic picture mode is on.

For anything else, run `meridian` in a terminal and include what it prints in a
[report](https://github.com/prestonbrown/cosmic-ext-meridian/issues).
