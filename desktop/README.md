# AetherFlow Desktop preview (native)

A parallel Rust + GPUI prototype. It does not replace the Electron application
in `app/`, read its settings, write its database, or register integrations.

## Run

From the repository root:

```sh
cargo run --locked --manifest-path desktop/Cargo.toml
cargo run --locked --manifest-path desktop/Cargo.toml -- --review
cargo run --locked --manifest-path desktop/Cargo.toml -- path/to/model.obj
```

On Linux the preview requires X11 and a Vulkan-capable renderer. Linux and
Windows are the only configured targets. It uses the original Obel Mono font;
the build script decodes the existing WOFF2 to OpenType for GPUI. See the font
license in `app/src/renderer/assets/fonts/obel-mono/OFL.txt`.

## Preview scope

- Monochrome dashboard, persistent ANSI wordmark and Gothic cathedral header.
  Both are drawn as styled monospace text: the cathedral is traced through
  procedural façade layers, while the wordmark is shaded from the original
  Obel Mono outlines. Neither is a screenshot, image texture, or animation clip.
- Animated glyph gradient at the bottom of the window, outside the viewer.
  Settings can pause the ambient motion.
- PNG and multi-resolution ICO in `assets/`, rendered from the ANSI grid
  sampled from the original AetherFlow dark icon. The ICO is configured as a
  resource for Windows-native builds.
- Model Review with one built-in 3D gate, front/side/back and stepped orbit,
  clay and wire displays. The native canvas draws projected triangles.
- Read-only local OBJ import (geometry only, up to 25,000 triangles; polygon
  faces use fan triangulation). No GLB, materials, rig or production renderer yet.
- The Tools tab demonstrates the ANSI loading transition. Codex/MCP, workspace
  migration, versions, and non-demo production tabs are not connected.

`cargo test --locked --manifest-path desktop/Cargo.toml` runs the mesh parser
and projection checks, not the original application or Unity. The vendored
xattr compatibility fix maps Linux/Android's missing old ENOATTR alias to
ENODATA for the GPUI dependency; it leaves other OS behavior unchanged.
