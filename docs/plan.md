# Meridian phase 1 build plan

Design: `docs/design.md`. Each milestone lands on `main` by fast-forward from a branch in
`.worktrees/<name>`, and leaves the CI gates green:
`cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`,
`cargo test --locked --workspace`. Rust 1.95.0 (pinned in `rust-toolchain.toml`, as Faro).

## Layout

- `meridian-core/`: library, no UI, no hardware access. All logic with tests lives here.
  - `color.rs`: `Xyz`, `Yxy`, CCT/white-point helpers, ΔE2000.
  - `goal.rs`: `Goal` enum and `Target { white: Chromaticity, luminance: f64, tone: ToneCurve, gamut: Gamut }`; the one table of defaults.
  - `matching.rs`: `fn shared_target(goal: &Target, displays: &[DisplayCapability]) -> SharedTarget`.
  - `ddc.rs`: `trait MonitorControl { fn get(&mut self, Vcp) -> Result<u16>; fn set(&mut self, Vcp, u16) -> Result<()>; }`,
    `Snapshot` (capture also finds the preset that holds adjustable gains; `restore` writes the original preset last).
  - `adjust.rs`: white-point and luminance adjustment loop over `MonitorControl` + `trait Meter { fn read(&mut self) -> Result<Xyz>; }`.
  - `argyll/`: transcript parsing (`spotread` results, `.ti1` and `.ti3` files).
  - `sim.rs` (tests and demo mode): a simulated monitor whose white point and luminance follow its gains and brightness.
- `meridian-hw/`: hardware backends (DDC over i2c-dev, `spotread` session, patch screen,
  Argyll's profile tools), the calibration session, files on disk, and `meridian-probe`, the command for checking the engine on real hardware.
- `meridian/`: libcosmic app (main window and wizard).

## Milestones

1. **Core logic.** color, goal, matching, ddc snapshot/restore ordering, adjustment loop
   against `sim`, Argyll transcript parsing from recorded fixtures. Workspace, toolchain, CI.
2. **Hardware backends + probe CLI.** `meridian-probe list` shows displays (EDID id, DDC
   features) and the meter; `meridian-probe adjust --display NAME --white d65` runs the loop on real
   hardware with snapshot/restore. Verified on the two Dells.
3. **Measurement and profiles.** Patch screen, `targen`/`colprof`, install to
   `~/.local/share/icc`, verification run with ΔE report. Verified on hardware.
4. **UI.** Main window and wizard over `--demo`, then on hardware.
   Screenshots of every screen.
5. **Packaging.** `.deb` (udev rule, depends on argyll), Flatpak (bundled Argyll), release
   workflow.

Review (`/code-review`) runs once at the end of each milestone, not per task.
