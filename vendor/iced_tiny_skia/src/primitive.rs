use crate::core::Rectangle;

#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    /// A path filled with some paint.
    Fill {
        /// The path to fill.
        path: tiny_skia::Path,
        /// The paint to use.
        paint: tiny_skia::Paint<'static>,
        /// The fill rule to follow.
        rule: tiny_skia::FillRule,
    },
    /// A path stroked with some paint.
    Stroke {
        /// The path to stroke.
        path: tiny_skia::Path,
        /// The paint to use.
        paint: tiny_skia::Paint<'static>,
        /// The stroke settings.
        stroke: tiny_skia::Stroke,
    },
}

impl Primitive {
    /// Returns the visible bounds of the [`Primitive`].
    pub fn visible_bounds(&self) -> Rectangle {
        // TuxFlow patch 2 (VENDOR.md): the ink reaches past the path by half
        // the stroke (more at a mitered corner) and its antialiased edge.
        let (bounds, ink) = match self {
            Primitive::Fill { path, .. } => (path.bounds(), 0.0),
            Primitive::Stroke { path, stroke, .. } => {
                let reach = match stroke.line_join {
                    tiny_skia::LineJoin::Miter
                    | tiny_skia::LineJoin::MiterClip => {
                        stroke.miter_limit.max(1.0)
                    }
                    _ => 1.0,
                };

                (path.bounds(), stroke.width / 2.0 * reach)
            }
        };

        Rectangle {
            x: bounds.x(),
            y: bounds.y(),
            width: bounds.width(),
            height: bounds.height(),
        }
        .expand(ink + 1.0)
    }
}
