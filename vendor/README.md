# Vendored crates

`epaint` and `egui_glow` are the 0.31.1 releases of two crates of [egui](https://github.com/emilk/egui)
by Emil Ernerfeldt and contributors (MIT or Apache-2.0; used here under the MIT licence in
[LICENSE-MIT](LICENSE-MIT)). `[patch.crates-io]` in the workspace's `Cargo.toml` puts them in place of
the published ones.

They are here for one reason: egui draws text without hinting and in grey, and SourceTree draws it
with the hinted ClearType of Windows. What was changed (marked `FastGitTree` in the code):

- `epaint/src/text/dwrite.rs` (new), `font.rs`, `fonts.rs`, `text_layout.rs`: on Windows, DirectWrite
  draws the glyphs, gives their widths (whole pixels, or exact ones for fonts named `…#ideal`), and
  kerning comes from the GPOS table. Fonts mixed in a row share its baseline.
- `epaint/src/text/font.rs`, `mod.rs`: `take_missing_char()` gives a character that no font had, so
  the application reads the large East Asian fonts only when text needs them.
- `epaint/src/image.rs`, `texture_atlas.rs`: the font texture has a coverage value for each of red,
  green and blue.
- `egui_glow/src/painter.rs`, `shader_version.rs`, `shader/fragment.glsl`: text is blended per colour
  channel (dual-source blending, OpenGL 3.3), with the gamma and contrast of WPF. Older OpenGL gets
  grey text.

Other systems keep egui's own text.

To update: copy the new releases over these, apply the changes again, and compare with
`diff -r ~/.cargo/registry/src/*/epaint-<version> vendor/epaint`.
