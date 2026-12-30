//! Which cards are on the panel and where. Pure geometry in logical pixels.

use barwren_protocol::TaskState;

use crate::card::{Anchor, Card};
use crate::face::Face;

/// Around the cards.
pub const SIDE: f32 = 12.0;
pub const LINE: f32 = 16.0;
const HEIGHT: f32 = 102.0;
const COMPACT_HEIGHT: f32 = 36.0;

/// A card on the panel. It stays for a moment after its job has left, to fade out.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub card: Card,
    pub leaving: bool,
}

/// Joins the new cards with the ones that are gone but still fade out. A leaving card keeps its
/// place directly above the card that was below it.
pub fn merge(shown: &[Entry], cards: &[Card]) -> Vec<Entry> {
    let mut result: Vec<Entry> = cards
        .iter()
        .map(|card| Entry {
            card: card.clone(),
            leaving: false,
        })
        .collect();
    for (i, entry) in shown.iter().enumerate().rev() {
        if cards.iter().any(|card| card.id == entry.card.id) {
            continue;
        }
        let below = shown.get(i + 1);
        let index = below
            .and_then(|below| result.iter().position(|r| r.card.id == below.card.id))
            .unwrap_or(result.len());
        result.insert(
            index,
            Entry {
                card: entry.card.clone(),
                leaving: true,
            },
        );
    }
    result
}

/// The height of a card with a message of `lines` lines.
pub fn card_height(face: &Face, compact: bool, lines: u32) -> f32 {
    match (compact, face.state) {
        (true, _) => COMPACT_HEIGHT,
        (false, TaskState::Failed) if lines == 0 => 64.0,
        (false, TaskState::Failed) => 72.0 + LINE * lines.min(2) as f32,
        (false, _) => HEIGHT,
    }
}

pub fn gap(compact: bool) -> f32 {
    if compact { 6.0 } else { 8.0 }
}

/// The height of the panel around cards of these heights.
pub fn total(heights: impl Iterator<Item = f32>, compact: bool) -> f32 {
    2.0 * SIDE + heights.map(|h| h + gap(compact)).sum::<f32>() - gap(compact)
}

/// The top of each card, from the edge of the panel that stays in place: positive from the top
/// edge, negative from the bottom edge. A card without a height (`None`) is leaving: the others
/// close its gap, and it stays where the next card is.
pub fn tops(heights: &[Option<f32>], compact: bool, anchor: Anchor) -> Vec<f32> {
    let total = total(heights.iter().flatten().copied(), compact);
    let mut top = SIDE - if anchor == Anchor::Bottom { total } else { 0.0 };
    heights
        .iter()
        .map(|height| {
            let place = top;
            top += height.map_or(0.0, |h| h + gap(compact));
            place
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::tests::card;

    fn shown(ids: &str) -> Vec<Entry> {
        merge(&[], &cards(ids))
    }

    fn cards(ids: &str) -> Vec<Card> {
        ids.chars().map(|id| card(&id.to_string())).collect()
    }

    /// Leaving cards in upper case.
    fn text(entries: &[Entry]) -> String {
        entries
            .iter()
            .map(|e| match e.leaving {
                true => e.card.id.to_uppercase(),
                false => e.card.id.clone(),
            })
            .collect()
    }

    #[test]
    fn a_leaving_card_keeps_its_place() {
        assert_eq!(text(&merge(&shown("abc"), &cards("ac"))), "aBc");
        assert_eq!(text(&merge(&shown("abc"), &cards("ab"))), "abC");
        assert_eq!(text(&merge(&shown("abc"), &cards(""))), "ABC");
    }

    #[test]
    fn a_new_card_goes_on_top_while_others_leave() {
        assert_eq!(text(&merge(&shown("ab"), &cards("nb"))), "nAb");
    }

    #[test]
    fn a_leaving_card_comes_back() {
        let leaving = merge(&shown("ab"), &cards("b"));
        assert_eq!(text(&merge(&leaving, &cards("ab"))), "ab");
    }

    #[test]
    fn the_same_cards_stay_at_the_edge_when_one_is_added() {
        let two = tops(&[Some(100.0); 2], false, Anchor::Bottom);
        let three = tops(&[Some(100.0); 3], false, Anchor::Bottom);
        assert_eq!(two, [-220.0, -112.0]);
        assert_eq!(three[1..], two);
        assert_eq!(tops(&[Some(100.0); 2], false, Anchor::Top), [12.0, 120.0]);
    }

    #[test]
    fn the_others_close_the_gap_of_a_leaving_card() {
        let places = tops(&[Some(100.0), None, Some(100.0)], false, Anchor::Bottom);
        assert_eq!(places, [-220.0, -112.0, -112.0]);
    }

    #[test]
    fn the_height_follows_the_message() {
        let mut card = card("a");
        assert_eq!(card_height(&Face::new(&card, false), false, 0), 102.0);
        card.state = TaskState::Failed;
        let face = Face::new(&card, false);
        assert_eq!(card_height(&face, false, 0), 64.0);
        assert_eq!(card_height(&face, false, 1), 88.0);
        assert_eq!(card_height(&face, false, 9), 104.0);
        assert_eq!(card_height(&face, true, 2), 36.0);
        assert_eq!(total([100.0, 100.0].into_iter(), false), 232.0);
    }
}
