//! The header's usage ring: how much of the tightest agent limit is used.
//!
//! A track with an arc filling clockwise from twelve o'clock. A canvas for
//! the reason the status dot is one — nothing below iced's canvas tier
//! draws an arc.

use std::f32::consts::{FRAC_PI_2, TAU};

use iced::mouse;
use iced::widget::canvas::path::Arc;
use iced::widget::canvas::stroke::LineCap;
use iced::widget::canvas::{Canvas, Frame, Geometry, Path, Program, Stroke};
use iced::{Color, Element, Point, Radians, Rectangle, Renderer, Theme};

/// Footprint: the toolbar's 16 px icon box, so the button matches its
/// neighbours.
pub const SIZE: f32 = 16.0;
const RADIUS: f32 = 5.6;
const WIDTH: f32 = 2.2;

struct Ring {
    /// 0–1; `None` before anything has been read (the track alone).
    fraction: Option<f32>,
    color: Color,
    track: Color,
}

pub fn ring<'a, Message: 'a>(
    fraction: Option<f32>,
    color: Color,
    track: Color,
) -> Element<'a, Message> {
    Canvas::new(Ring {
        fraction,
        color,
        track,
    })
    .width(SIZE)
    .height(SIZE)
    .into()
}

impl<Message> Program<Message> for Ring {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        frame.stroke(
            &Path::circle(center, RADIUS),
            Stroke::default().with_color(self.track).with_width(WIDTH),
        );
        // A sliver stays visible at 1 %, and 100 % closes the ring.
        if let Some(fraction) = self.fraction.map(|f| f.clamp(0.0, 1.0))
            && fraction > 0.0
        {
            let arc = Path::new(|builder| {
                builder.arc(Arc {
                    center,
                    radius: RADIUS,
                    start_angle: Radians(-FRAC_PI_2),
                    end_angle: Radians(-FRAC_PI_2 + TAU * fraction.max(0.03)),
                });
            });
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(self.color)
                    .with_width(WIDTH)
                    .with_line_cap(LineCap::Round),
            );
        }
        vec![frame.into_geometry()]
    }
}
