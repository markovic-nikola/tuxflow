# Vendored iced renderers

`iced_wgpu` and `iced_tiny_skia`, both 0.14.0 as published on crates.io
(https://github.com/iced-rs/iced, commit
`3997291f318a8bc06fa522f5579836fb3feb94df`, MIT, LICENSE copied from the
`iced` crate). Copied: `src/` and `Cargo.toml`. The root `Cargo.toml` puts
them in place of the registry's through `[patch.crates-io]`.

(`iced_term` is a fork with a history of its own: `iced_term/VENDOR.md`.)

They are here for the canvas shapes: the status dots, the usage ring and the
sync spinner drew on Vulkan and nowhere else. Every change is marked
`TuxFlow patch N` in the source. When iced moves to a release that has a
crate's fixes, delete that crate and its `[patch]` entry; the e2e tests
`the_background_work_ring_draws_on_opengl` and `…_on_tiny_skia` say whether
it does.

## iced_wgpu

1. `triangle.rs`, `triangle/msaa.rs`: the scissor goes back to the whole
   target before a multisampled mesh pass ends. wgpu's OpenGL backend
   resolves the pass with `glBlitFramebuffer`, which obeys the scissor test,
   and the scissor was still the last mesh's clip: only shapes inside that
   clip reached the screen. The terminal is drawn last, so the whole sidebar
   lost its shapes. Seen on llvmpipe and on a real GPU (AMD, radeonsi).
   Vulkan resolves whole attachments and never showed it.

## iced_tiny_skia

1. `lib.rs`, `layer.rs`: a primitive group's clip is transformed once. The
   layer stores it already transformed and both the draw and the damage of a
   cached group applied the transformation again, moving the clip away from
   any canvas not at the window's origin.
2. `primitive.rs`: a primitive's damage covers its ink (half the stroke's
   width, a mitered corner, the antialiased edge), not its bare path. A
   turning arc left its outer edge behind and became a closed ring.
3. `engine.rs`: a quad's shadow is drawn through the clip mask, and also
   when only the shadow reaches into the clip. It was painted unclipped on
   every partial redraw, so a card with a shadow went black over time around
   whatever kept redrawing on it.
