# Verite

Verite makes AI-generated photos look like real, unedited camera frames. It rebuilds skin and hair
texture and leaves light, color and identity alone. Everything runs on the Mac, inside the app:
no account, no subscription, no upload.

- **Platform:** macOS 14+, Apple Silicon
- **Stack:** Rust · `verite-core` (engine) · `verite` (egui/eframe interface) · `verite-cli` (test tool)
- **Version:** 2.0.1

## Working in Verite

**A project is a set of photos.** Drop one photo or fifty: they line up in the strip on the left
and each keeps its own look. Verite saves the project by itself and offers "Continue where you left
off" on the next launch. *Save Project As…* writes a `.veriteproject` file you can move together with
its photos. Originals are never changed.

**The inspector** on the right is a stack of sections, each with a switch and an AUTO button:

| Section | What it does |
|---|---|
| Look | Auto / Subtle / Strong, your presets, and "Apply to Other Photos…" |
| Skin & Hair Retexture | The AI model redraws fine texture. Light, color and shape stay from the original |
| Skin Finish | Tame Shine, Skin Richness, Balance Face Light (skin and hair only) |
| Pores & Fine Texture | Adds pores and fine furrows scaled to the face |
| Tone Recovery | Brings back the tone, shadow depth, midtones and contrast the retexture softened |
| Camera Feel | Lens softness, sensor grain, color fringing, vignette |
| Fade the Whole Image | Global contrast and saturation changes. Off by default: they wash a photo out |
| What Verite Found | The analysis the Auto values come from |

Sliders are bars: click or drag anywhere on one, hold Shift for fine steps, double-click to return
to the Auto value.

**Presets.** Press + in Look to keep the current look. A preset can be *fixed* (every photo gets
exactly these values) or *adaptive* (only the changes you made are carried over, and each photo
keeps the values its own analysis asks for). From a preset's ⋯ menu: apply it to every photo in
the project, use it for new photos, update it, rename it, export it as a `.veritepreset` file.

**Batch editing.** Select photos in the strip (⌘-click, ⇧-click, ⌘A), then "Apply to Other
Photos…" or Copy Look / Paste Look. Each photo can still be adjusted on its own afterwards.

**Export.** One sheet for one photo, the selection or the whole project: JPEG, PNG or 16-bit PNG,
next to each original or into one folder. Existing files are never overwritten. Photos that have
not been retextured yet go through the model during export.

### Shortcuts

| | |
|---|---|
| ⌘O / ⌘N / ⌘S / ⇧⌘S | Add photos / new project / save / save as |
| ⌘E / ⇧⌘E | Export / export all |
| ⇧⌘C / ⇧⌘V | Copy look / paste look onto the selection |
| ⌘Z / ⇧⌘Z | Undo / redo |
| ⌘R | Retexture |
| ← → ↑ ↓ | Previous / next photo |
| C · Z · hold M | Compare modes · 100% and fit · show the original |

## How it works

0. **Bit depth** — an 8-bit source is expanded losslessly to floating point (rounding back to
   8 bits returns the source exactly), so later tone curves do not band.
1. **Analysis** — an embedded segmentation model (MediaPipe Selfie Multiclass, run in pure Rust)
   finds hair, face skin, body skin and clothing; skin texture, shine and face light are measured.
2. **Retexture** — Z-Image Turbo redraws the frame at low noise. The result itself is not used:
   luminance is split into three bands (2.5 / 7 / 18 px) and, on skin and hair, those bands are
   replaced with the model's. Large-scale light, color and shape come from the source. Identity
   guards keep distinctive source detail (scars, tears, lashes, catchlights), hold back where the
   model changed shape, and reject invented marks and lines.
3. **Skin finish** — shine, richness and face light, on skin and hair only.
4. **Tone recovery** — matches the result's large-scale tone to the source without boosting local
   contrast, restores shadow depth, and offers two-way gamma and contrast with fixed endpoints.
5. **Pores** — procedural pores and furrows, scaled to face size, tone-neutral.
6. **Camera** — lens softness, slight fringing, luminance-dependent grain. No sharpening.

Retexture results are cached on disk (16-bit, up to 6 GB, oldest removed first), so reopening a
project or exporting it does not run the model again.

## Memory

The texture model is large (about 11 GB for the best-quality version, 6 GB for the smaller one),
and a Mac that runs out of memory and swap stops responding. Verite therefore:

- checks free memory before it loads the model, and holds an automatic retexture back when there
  is not enough room (it says how much is needed and how much is free; "Retexture Anyway" overrides);
- watches memory while the model loads and runs, and shuts the model down at once if the system
  reports critical pressure or starts paying for the run with swap;
- caps the model's buffer cache at 1 GB and returns unused buffers after every tile;
- unloads the model after 2.5 minutes without use, or within seconds when memory gets tight.

The thresholds live in `core/src/sysmem.rs`.

## Files on disk

`~/Library/Application Support/Verite`: `env/`, `python/`, `hf/` (model weights), `cache/textures/`,
`presets/`, `logs/`, `session.veriteproject`, `preferences.json`. Deleting the app does
not delete this folder; *Texture Model → Remove Model…* removes the model, or delete the folder.

## Source layout

| Path | Contents |
|---|---|
| `core/src/pipeline.rs` | Flow, Auto values, section switches |
| `core/src/presets.rs` | Presets, fixed and adaptive looks |
| `core/src/project.rs` | Project files |
| `core/src/cache.rs` | Retexture cache |
| `core/src/sysmem.rs` | Free-memory checks that guard the model |
| `core/src/seg.rs`, `analyze.rs` | Segmentation and measurements |
| `core/src/texture.rs`, `tiles.rs` | Retexture transfer, identity guards, tiling |
| `core/src/tone.rs`, `repair.rs`, `skin.rs`, `camera.rs`, `depth.rs` | The other stages |
| `core/src/model.rs`, `assets/worker.py` | Model setup (uv + mlx-gen) and the Python worker |
| `app/src/main.rs` | App state, shortcuts, toolbar |
| `app/src/inspector.rs`, `strip.rs`, `sheets.rs`, `viewer.rs` | Interface parts |
| `app/src/widgets.rs`, `theme.rs` | Glass surfaces, bar slider, section cards, colors, fonts |
| `app/src/engine.rs` | Background engine: open, render, retexture, export, batch |
| `tools/macos/` | Cross-compiling from Linux and building the DMG |

## Build and test

```bash
cargo test --workspace
cargo run -p verite -- photo.png
cargo run -p verite-cli -- render in.png out.png oto
bash tools/macos/build_dmg.sh             # on Linux, writes dist/Verite.dmg
```

Third-party components and licenses: `assets/LICENSES.txt`.
