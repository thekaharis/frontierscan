# frontierscan

Fast film-negative inversion and editing, written in Rust with a GPUI interface.

Supported inputs are JPEG, TIFF (8/16-bit), and Sony RAW (ARW/SRF/SR2). Other RAW formats that `rawler` reads (DNG, NEF, CR2/CR3, RAF, …) also work. Output is JPEG, 8-bit TIFF, or 16-bit TIFF. It handles colour negatives, B&W negatives, and slides.

```sh
cargo run --release                       # app
cargo run --release -- examples/*.jpg     # open files directly
cargo run --release --bin fscli -- --autocrop --out out/ examples/*.jpg   # headless batch + timings
cargo test --release
scripts/bundle-macos.sh                   # → dist/frontierscan.app
scripts/bundle-macos.sh --install         # …and copy to ~/Applications
```

The app bundle includes an icon rendered from [`assets/icon.svg`](assets/icon.svg) (via `tools/icongen`, a small resvg-based helper) and an ad-hoc signature. It registers as an *alternate* editor for JPEG, TIFF, PNG and camera RAW files, and for folders, so it shows up in Finder's "Open With" without taking over your defaults. Files dropped on the Dock icon open too.

## Updates

The app checks GitHub for a newer release a few seconds after launch and every six hours after that (*frontierscan → Check for Updates…* checks right away). When one is out, a slim bar along the bottom of the window says *Update available*. Click it for *Update Now*, *What's New* or *Later* (Later hides the bar until a newer release, or until you check by hand):

- **macOS:** on Apple Silicon the release's prebuilt `frontierscan.app` is downloaded and replaces the running one (or goes to `~/Applications` when you started a dev build). Intel Macs, or releases without a macOS build, download the source and build it with `scripts/bundle-macos.sh`, which needs Rust and the Command Line Tools; the source and its build folders stay in `~/Library/Caches/FrontierScan/updates`, so later updates only recompile what changed (`FRONTIERSCAN_UPDATE_FROM_SOURCE=1` forces this). When it's done, the bar says *Restart to update*.
- **Windows:** building needs the Windows SDK, so the release's prebuilt files are used: the installer when frontierscan was installed with it, otherwise the portable zip, whose `.exe` files are swapped in place.

The check needs no login. When a GitHub token is around (the GitHub CLI's login, or `GITHUB_TOKEN`, `GH_TOKEN` or `FRONTIERSCAN_GITHUB_TOKEN`), it's used for a higher API rate limit. `FRONTIERSCAN_NO_UPDATE_CHECK=1` turns the automatic check off. If an update fails, *Show log* reveals `update.log`.

**Releasing:** bump `version` in `Cargo.toml`, commit, then push the tag `v<version>`. The macOS and Windows workflows create the GitHub release and attach their builds (and fail if the tag and version disagree).

## How the inversion works

The model is the same one an enlarger and RA-4 paper implement (see `src/engine/pipeline.rs`).

1. **Density.** Scanner values are linearised to transmittance T, then converted with D = −log₁₀ T. JPEG/TIFF scans are treated as sRGB-encoded. RAW files are developed linear, with no gamma.
2. **Robust analysis.** Pixels are ranked by total density, which works as a luminance proxy and isn't thrown off by one noisy channel. The thinnest and densest *clip %* become the shadow and highlight reference patches. These patches are averaged in linear space before converting to density. That stops the heavily quantised, near-zero values of a dense blue layer from blowing up in log space. Pixels clipped by the scanner, or sitting at its noise floor, are ignored. The analysis runs inside the frame only: on import, the film rebate and scanner holder are detected and cropped automatically.
3. **Per-channel normalisation in log space.** This removes the orange mask and the different contrasts of the three dye layers in a single step. *Color balance* decides what counts as neutral:
   - **Highlights**: the densest patch is neutral.
   - **Average**: grey-world, applied in log space.
   - **Balanced** (default): a blend of the two. It was the most robust choice across the samples.
4. **Filtration and exposure** are additive offsets in log space, just like colour filters and exposure time on an enlarger. Underneath the sliders sits a print baseline of +0.5 EV, plus +25 warmth for colour negatives only, so sliders at 0 already look like a finished lab print.
5. **Virtual paper.** A sigmoid curve (Linear / Soft / Standard / Rich) maps the result to display values. After it come Whites/Blacks, Highlights/Shadows, and the monotone gradation curves (RGB + R/G/B). A single 3×3 matrix then applies saturation and hue.

### Speed

Steps 1–5 are per-channel functions of a 16-bit input, so they are baked into three 65,536-entry lookup tables. The table is rebuilt on every slider move. After that, each pixel costs three table lookups plus an optional matrix multiply. On the sample scans (M-series Mac):

| step | time |
|---|---|
| slider change, 1617×2400 preview (rebuild + render) | ~2.5 ms |
| frame analysis | ~2–3 ms |
| full-res 20 MP export to JPEG | ~350 ms |

The preview works on a 2400 px proxy that is decoded once per frame. Exports re-read the original at full resolution and reuse the preview's analysis, so the file matches what you saw on screen.

## The editor

- **Film:** Color / B&W / Slide, paper curve, colour-balance mode, auto-colour strength, black/white clip, *Lock roll* (freeze the analysis), and film-base picker.
- **Light:** Exposure (a log-space shift, like printing time), Brightness (a mid-tone gamma that keeps the black and white points fixed), Contrast, Highlights, Shadows, Whites, Blacks.
- **Color:** Temperature, Tint, Hue, Saturation.
- **Curve:** RGB plus per-channel. Click to add a point, drag to move it, double-click or right-click to remove it.
- **Profiles:** 18 built-in looks (neutral, warm, soft/faded, crisp/vivid, cinematic, four B&W), plus your own. *Save current…* stores the look as JSON in `~/Library/Application Support/FrontierScan/profiles`.
- **Crop & straighten:** with the crop tool active, a floating bar offers a *Straighten* slider (±45° in 0.05° steps) and *Level horizon*. With Level horizon on, draw a line along the horizon or a vertical edge, and the photo rotates so that line becomes exactly level or plumb. While straightening, the thirds turn into a dashed 3×3 grid. The crop is always kept inside the rotated picture (same aspect ratio, as large as fits); scrubbing the slider back towards 0° restores it. *0°* resets the angle.
- **Viewer toolbar:** Before (the raw negative), Crop with handles and rule of thirds, Auto crop, rotate, flip, *Film base* picker, *Neutral* white-balance picker, Fit/zoom.
- **Filmstrip and rolls:**
  - Drag photos to reorder them. Drag them into or out of roll folders, or drag a folder to move the whole roll.
  - Select several photos with ⌘-click, ⇧-click, or ⌘A. While more than one is selected, every edit (sliders, curves, profiles, film type, rotate/flip, undo) applies to all of them. Each changed setting is copied on its own, so editing Exposure keeps each photo's own Temperature.
  - *Group into roll* turns the selection into a roll. Opening a folder creates a roll named after it.
  - Clicking a roll folder selects the whole roll. The sidebar then shows the roll's name (kept unique), film stock, ISO, push/pull and notes. It also has *Select all*, *Sync to roll*, rotate-roll buttons, *Export…* (into a subfolder named after the roll) and *Ungroup*. The folder card itself shows the name, film, ISO and push.
- **Session-wide:** *Sync all*, copy/paste settings, *Export all*.
- **Catalogues (`.fscat`):** ⌘S saves the session (every photo's settings, the rolls with their film metadata, and the strip order) as a small JSON file. It holds no image data. Images are stored as paths relative to one root folder, which is the deepest folder that contains all of them. Opening a catalogue (⌘O, Finder, or drag & drop) replaces the current session. If the images aren't at the saved location, the app explains which are missing and offers *Locate Folder…*. The folder you pick must contain every referenced file under the same name and subfolder. Picking the folder it was moved *into* also works. If only some photos are missing, *Open Without Them* is offered too. After relocating, ⌘S stores the new location.

Double-click a slider to reset it. Pinch on the trackpad, Cmd/Ctrl-scroll or use the mouse wheel to zoom toward the cursor, from 20% up to 800%; the viewer is an open canvas, so drag or two-finger scroll to move the image anywhere. At 100% the whole image fits above the floating toolbars. Double-click the image to toggle between Fit and 250%.

The histogram stays pinned at the top of the sidebar while the adjustments scroll beneath it. Click a section header (Roll, Film, Light, Color, Curve, Profiles, Export) to fold it; Alt/⌥-click to keep only that section open. Folded sections are remembered between launches.

Roll text fields work like normal text boxes: click to place the caret, drag or Shift-click to select, double-click for a word, triple-click for everything, with copy, cut and paste.

| key | action |
|---|---|
| ⌘O / ⌘E / ⇧⌘E | open / export / export all |
| ⌘S / ⌥⌘S | save catalogue / save catalogue as |
| ⌘Z / ⇧⌘Z | undo / redo |
| ⇧⌘C / ⇧⌘V / ⇧⌘S | copy / paste / sync settings |
| `\` | before / after |
| C, B, W | crop, film-base picker, neutral picker |
| L | level horizon (draw a line), Esc cancels |
| ← → | previous / next frame |
| ⌘[ ⌘] | rotate |
| ⌘= ⌘- ⌘0 | zoom in / out / fit |
| ⌘A | select all (in the active roll) |
| Esc | collapse selection to the current photo |
| ⌫ | remove selected photos from session |

## Layout

```
src/engine/   decode (JPEG/TIFF/RAW → linear u16), params, curve, pipeline, export
src/ui/       GPUI app: theme, slider specs, frame state, editor view
src/catalog.rs    catalogue file format, relative paths, relocation check
src/bin/fscli.rs  headless converter / benchmark
```

Building on macOS uses GPUI's `runtime_shaders` feature, so you only need the Command Line Tools, not full Xcode.
