//! Scroll a card inside a scrollable into view, with its group if it fits.
//!
//! iced has no "scroll into view": `scroll_to` wants an offset, and a
//! card's offset is known only to the layout. So one operation walks the
//! tree after the rebuild, notes the scrollable's viewport and the card's
//! bounds, and chains the `scroll_to` that brings the card in — or
//! nothing, when it is already fully visible. Layout bounds inside a
//! scrollable are in content space (the translation applies at draw), so
//! the card's offset is its top minus the content's top.
//!
//! The group is what the user wants to see together (the running
//! projects). Brought in alone, a card started from the bottom of the list
//! landed at the viewport's top edge with the rest of its group above it.

use iced::advanced::widget::operation::{Outcome, Scrollable, scrollable};
use iced::advanced::widget::{Operation, operate};
use iced::widget::Id;
use iced::widget::operation::AbsoluteOffset;
use iced::{Rectangle, Task, Vector};

/// Space kept between the card and the viewport edge it is brought to —
/// the sidebar list's own vertical padding, so the first and last cards
/// land exactly at the ends of the list.
const MARGIN: f32 = 12.0;

/// Scroll `scroll` so that the container `card` inside it is visible, and
/// every container of `group` with it when the viewport is tall enough for
/// all of them; otherwise the card, among as many of them as fit.
pub fn reveal<T: Send + 'static>(scroll: Id, card: Id, group: Vec<Id>) -> Task<T> {
    operate::<()>(Reveal {
        scroll,
        card,
        group,
        viewport: None,
        found: None,
        together: None,
    })
    .discard()
}

struct Reveal {
    scroll: Id,
    card: Id,
    group: Vec<Id>,
    /// The scrollable's bounds, content bounds and current translation.
    viewport: Option<(Rectangle, Rectangle, Vector)>,
    found: Option<Rectangle>,
    /// The bounds around the group's cards.
    together: Option<Rectangle>,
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
        if id.is_some_and(|id| self.group.contains(id)) {
            self.together = Some(self.together.map_or(bounds, |t| t.union(&bounds)));
        }
    }

    fn finish(&self) -> Outcome<()> {
        let (Some((bounds, content, translation)), Some(card)) = (self.viewport, self.found) else {
            return Outcome::None;
        };
        let in_content = |r: Rectangle| Rectangle {
            y: r.y - content.y,
            ..r
        };
        match offset_to_show(
            bounds.height,
            content.height,
            translation.y,
            in_content(card),
            self.together.map(in_content),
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

/// The scroll offset that shows `card` and its `group` (content space, the
/// other arguments as [`offset_for`] takes them). A group taller than the
/// viewport leaves a card that is visible already where it is; one brought
/// in lands at the bottom, with the group's cards above it in view, or
/// higher where too few of them come before it to fill the viewport.
fn offset_to_show(
    view: f32,
    content: f32,
    scrolled: f32,
    card: Rectangle,
    group: Option<Rectangle>,
) -> Option<f32> {
    let all = group.map_or(card, |group| group.union(&card));
    if all.height + 2.0 * MARGIN <= view {
        return offset_for(view, content, scrolled, all.y, all.height);
    }
    offset_for(view, content, scrolled, card.y, card.height)?;
    let room = view - 2.0 * MARGIN;
    if card.height > room {
        return offset_for(view, content, scrolled, card.y, card.height);
    }
    let top = (card.y + card.height - room).max(all.y);
    offset_for(view, content, scrolled, top, room)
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
    use super::{offset_for, offset_to_show};
    use iced::Rectangle;

    fn at(y: f32, height: f32) -> Rectangle {
        Rectangle {
            x: 10.0,
            y,
            width: 200.0,
            height,
        }
    }

    #[test]
    fn a_card_comes_with_its_group_while_they_fit() {
        // Three running cards of 100, the started one last; from the bottom
        // of the list, that is its top.
        let y = offset_to_show(
            400.0,
            5000.0,
            4000.0,
            at(212.0, 100.0),
            Some(at(12.0, 300.0)),
        );
        assert_eq!(y, Some(0.0));
        // A card outside the group (its run failed at once) joins it.
        let y = offset_to_show(
            400.0,
            5000.0,
            4000.0,
            at(212.0, 100.0),
            Some(at(12.0, 200.0)),
        );
        assert_eq!(y, Some(0.0));
        // The card shows, the group's first one does not.
        let y = offset_to_show(400.0, 5000.0, 60.0, at(212.0, 100.0), Some(at(12.0, 300.0)));
        assert_eq!(y, Some(0.0));
        // All of it shows: nothing moves.
        let y = offset_to_show(400.0, 5000.0, 5.0, at(212.0, 100.0), Some(at(12.0, 300.0)));
        assert_eq!(y, None);
    }

    #[test]
    fn a_group_too_tall_shows_the_card_with_those_before_it() {
        let group = Some(at(12.0, 1000.0));
        // The last of the group: at the viewport's bottom.
        let y = offset_to_show(400.0, 5000.0, 4000.0, at(912.0, 100.0), group);
        assert_eq!(y, Some(1012.0 + 12.0 - 400.0));
        // The first: at its top, the group going on below.
        let y = offset_to_show(400.0, 5000.0, 4000.0, at(12.0, 100.0), group);
        assert_eq!(y, Some(0.0));
        // Visible already: left where it is.
        let y = offset_to_show(400.0, 5000.0, 850.0, at(912.0, 100.0), group);
        assert_eq!(y, None);
    }

    #[test]
    fn a_card_without_a_group_moves_as_little_as_needed() {
        let y = offset_to_show(400.0, 1200.0, 600.0, at(100.0, 80.0), None);
        assert_eq!(y, Some(88.0));
        // Taller than the viewport: its title.
        let y = offset_to_show(400.0, 1200.0, 0.0, at(500.0, 600.0), None);
        assert_eq!(y, Some(488.0));
    }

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
