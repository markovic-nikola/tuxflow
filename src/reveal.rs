//! Scroll a card inside a scrollable into view.
//!
//! iced has no "scroll into view": `scroll_to` wants an offset, and a
//! card's offset is known only to the layout. So one operation walks the
//! tree after the rebuild, notes the scrollable's viewport and the card's
//! bounds, and chains the `scroll_to` that brings the card in — or
//! nothing, when it is already fully visible. Layout bounds inside a
//! scrollable are in content space (the translation applies at draw), so
//! the card's offset is its top minus the content's top.

use iced::advanced::widget::operation::{Outcome, Scrollable, scrollable};
use iced::advanced::widget::{Operation, operate};
use iced::widget::Id;
use iced::widget::operation::AbsoluteOffset;
use iced::{Rectangle, Task, Vector};

/// Space kept between the card and the viewport edge it is brought to —
/// the sidebar list's own vertical padding, so the first and last cards
/// land exactly at the ends of the list.
const MARGIN: f32 = 12.0;

/// Scroll `scroll` so that the container `card` inside it is visible.
pub fn reveal<T: Send + 'static>(scroll: Id, card: Id) -> Task<T> {
    operate::<()>(Reveal {
        scroll,
        card,
        viewport: None,
        found: None,
    })
    .discard()
}

struct Reveal {
    scroll: Id,
    card: Id,
    /// The scrollable's bounds, content bounds and current translation.
    viewport: Option<(Rectangle, Rectangle, Vector)>,
    found: Option<Rectangle>,
}

impl Operation for Reveal {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.scroll) {
            self.viewport = Some((bounds, content_bounds, translation));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.card) {
            self.found = Some(bounds);
        }
    }

    fn finish(&self) -> Outcome<()> {
        let (Some((bounds, content, translation)), Some(card)) = (self.viewport, self.found) else {
            return Outcome::None;
        };
        match offset_for(
            bounds.height,
            content.height,
            translation.y,
            card.y - content.y,
            card.height,
        ) {
            Some(y) => Outcome::Chain(Box::new(scrollable::scroll_to(
                self.scroll.clone(),
                AbsoluteOffset {
                    x: None,
                    y: Some(y),
                },
            ))),
            None => Outcome::None,
        }
    }
}

/// The scroll offset that shows a card at `top` (content space, `height`
/// tall) in a viewport of `view` over content `content` tall, scrolled to
/// `scrolled` — `None` when it is fully visible already. A card above the
/// viewport lands at its top, one below at its bottom; a card taller than
/// the viewport always shows its top, where its title is.
fn offset_for(view: f32, content: f32, scrolled: f32, top: f32, height: f32) -> Option<f32> {
    let max = (content - view).max(0.0);
    let bottom = top + height;
    let y = if top < scrolled || height + 2.0 * MARGIN > view {
        top - MARGIN
    } else if bottom > scrolled + view {
        bottom + MARGIN - view
    } else {
        return None;
    };
    let y = y.clamp(0.0, max);
    ((y - scrolled).abs() >= 0.5).then_some(y)
}

#[cfg(test)]
mod tests {
    use super::offset_for;

    #[test]
    fn a_visible_card_stays_put() {
        assert_eq!(offset_for(400.0, 1200.0, 300.0, 350.0, 80.0), None);
    }

    #[test]
    fn a_card_above_scrolls_up_to_its_top() {
        assert_eq!(offset_for(400.0, 1200.0, 600.0, 100.0, 80.0), Some(88.0));
        // The first card: all the way up.
        assert_eq!(offset_for(400.0, 1200.0, 600.0, 4.0, 80.0), Some(0.0));
    }

    #[test]
    fn a_card_below_scrolls_down_to_its_bottom() {
        assert_eq!(offset_for(400.0, 1200.0, 0.0, 500.0, 80.0), Some(192.0));
    }

    #[test]
    fn a_card_taller_than_the_view_shows_its_title() {
        assert_eq!(offset_for(400.0, 1200.0, 0.0, 500.0, 600.0), Some(488.0));
        // Already there.
        assert_eq!(offset_for(400.0, 1200.0, 488.0, 500.0, 600.0), None);
    }

    #[test]
    fn the_offset_never_passes_the_end() {
        assert_eq!(offset_for(400.0, 900.0, 0.0, 850.0, 40.0), Some(500.0));
    }
}
