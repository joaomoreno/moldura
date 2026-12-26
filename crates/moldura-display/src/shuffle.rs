use std::collections::HashSet;

use moldura_core::PhotoId;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};

/// Maintains a non-repeating shuffle permutation across photo reloads.
#[derive(Debug)]
pub struct ShuffleDeck {
    rng: StdRng,
    deck: Vec<PhotoId>,
    cursor: usize,
}

impl ShuffleDeck {
    /// Creates a new `ShuffleDeck` seeded deterministically.
    pub fn new(seed: u64) -> Self {
        Self {
            rng: StdRng::seed_from_u64(seed),
            deck: Vec::new(),
            cursor: 0,
        }
    }

    /// Updates the deck with the current set of photo IDs.
    ///
    /// Removed IDs are dropped in-place without disturbing the remaining order.
    /// Newly added IDs are inserted at random positions after the current
    /// cursor so they appear in the remaining cycle without scrambling existing
    /// entries.
    pub fn set_photos(&mut self, ids: &[PhotoId]) {
        if ids.is_empty() {
            self.deck.clear();
            self.cursor = 0;
            return;
        }

        if self.deck.is_empty() {
            self.deck = ids.to_vec();
            self.deck.shuffle(&mut self.rng);
            self.cursor = 0;
            return;
        }

        let new_set: HashSet<&PhotoId> = ids.iter().collect();
        let last_shown = self.deck.get(self.cursor).cloned();

        // Remove deleted photos while keeping cursor aligned with the current photo.
        let mut removed_before_cursor = 0usize;
        let mut current_removed = false;
        let mut idx = 0usize;
        self.deck.retain(|id| {
            let keep = new_set.contains(id);
            if !keep {
                if idx < self.cursor {
                    removed_before_cursor += 1;
                } else if idx == self.cursor {
                    current_removed = true;
                }
            }
            idx += 1;
            keep
        });

        self.cursor = self.cursor.saturating_sub(removed_before_cursor);
        if current_removed && !self.deck.is_empty() && self.cursor >= self.deck.len() {
            self.cursor = 0;
        }

        // Collect newly added IDs (preserving determinism by iterating `ids` in order).
        let existing: HashSet<PhotoId> = self.deck.iter().cloned().collect();
        let mut added: Vec<PhotoId> = ids
            .iter()
            .filter(|id| !existing.contains(*id))
            .cloned()
            .collect();

        if !added.is_empty() {
            added.shuffle(&mut self.rng);
            if self.deck.is_empty() {
                self.deck = added;
                self.cursor = 0;
            } else {
                let min_insert = (self.cursor + 1).min(self.deck.len());
                for id in added {
                    let pos = self.rng.gen_range(min_insert..=self.deck.len());
                    self.deck.insert(pos, id);
                }
            }
        }

        // If the deck wrapped around due to removals and we know the last shown ID,
        // ensure we don't repeat it if there are other photos.
        if current_removed && self.deck.len() > 1 {
            if let Some(last) = last_shown {
                if self.deck[self.cursor] == last {
                    self.cursor = (self.cursor + 1) % self.deck.len();
                }
            }
        }
    }

    /// Returns the currently active photo ID, if any.
    pub fn current(&self) -> Option<&PhotoId> {
        self.deck.get(self.cursor)
    }

    /// Peeks at the next photo ID without advancing the cursor.
    pub fn peek_next(&self) -> Option<&PhotoId> {
        if self.deck.is_empty() {
            return None;
        }
        let next_idx = (self.cursor + 1) % self.deck.len();
        self.deck.get(next_idx)
    }

    /// Peeks at the previous photo ID without moving the cursor.
    pub fn peek_prev(&self) -> Option<&PhotoId> {
        if self.deck.is_empty() {
            return None;
        }
        let prev_idx = if self.cursor == 0 {
            self.deck.len() - 1
        } else {
            self.cursor - 1
        };
        self.deck.get(prev_idx)
    }

    /// Advances to the next photo in the deck, reshuffling at the end of a cycle
    /// while avoiding repeating the just-shown photo first.
    pub fn advance(&mut self) -> Option<&PhotoId> {
        if self.deck.is_empty() {
            return None;
        }
        if self.deck.len() == 1 {
            self.cursor = 0;
            return self.deck.first();
        }

        let last_shown = self.deck.get(self.cursor).cloned();
        self.cursor += 1;

        if self.cursor >= self.deck.len() {
            self.deck.shuffle(&mut self.rng);
            self.cursor = 0;
            if let Some(last) = last_shown {
                if self.deck[0] == last {
                    let swap_idx = self.rng.gen_range(1..self.deck.len());
                    self.deck.swap(0, swap_idx);
                }
            }
        }

        self.deck.get(self.cursor)
    }

    /// Moves backward by one position in the deck, wrapping to the end if at 0.
    pub fn prev(&mut self) -> Option<&PhotoId> {
        if self.deck.is_empty() {
            return None;
        }
        if self.cursor == 0 {
            self.cursor = self.deck.len() - 1;
        } else {
            self.cursor -= 1;
        }
        self.deck.get(self.cursor)
    }

    /// Moves the cursor to `id` if it exists in the deck.
    pub fn jump_to(&mut self, id: &PhotoId) -> bool {
        if let Some(pos) = self.deck.iter().position(|item| item == id) {
            self.cursor = pos;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ids(count: usize) -> Vec<PhotoId> {
        (0..count)
            .map(|i| PhotoId::from_content(format!("photo-{i}").as_bytes()))
            .collect()
    }

    #[test]
    fn empty_and_single_photo_deck() {
        let mut empty = ShuffleDeck::new(42);
        assert_eq!(empty.current(), None);
        assert_eq!(empty.advance(), None);
        assert_eq!(empty.prev(), None);

        let one = make_ids(1);
        let mut single = ShuffleDeck::new(42);
        single.set_photos(&one);
        assert_eq!(single.current(), Some(&one[0]));
        assert_eq!(single.advance(), Some(&one[0]));
        assert_eq!(single.prev(), Some(&one[0]));
    }

    #[test]
    fn full_cycle_never_repeats_and_reshuffle_avoids_immediate_repeat() {
        let ids = make_ids(10);
        let mut deck = ShuffleDeck::new(12345);
        deck.set_photos(&ids);

        for _ in 0..5 {
            let mut seen = HashSet::new();
            let first = deck.current().unwrap().clone();
            seen.insert(first.clone());
            let mut last = first;
            for _ in 1..ids.len() {
                let next = deck.advance().unwrap().clone();
                assert!(seen.insert(next.clone()), "repeated photo within cycle");
                last = next;
            }
            assert_eq!(seen.len(), ids.len());

            // Advance into the next cycle and verify no immediate repeat.
            let next_cycle_first = deck.advance().unwrap().clone();
            assert_ne!(next_cycle_first, last);
        }
    }

    #[test]
    fn set_photos_preserves_order_and_inserts_new_after_cursor() {
        let ids = make_ids(6);
        let mut deck = ShuffleDeck::new(99);
        deck.set_photos(&ids);

        // Advance two steps so cursor is at index 2.
        let p0 = deck.current().unwrap().clone();
        let p1 = deck.advance().unwrap().clone();
        let p2 = deck.advance().unwrap().clone();
        assert_eq!(deck.cursor, 2);

        // Remove p0 (before cursor) and add 2 new photos.
        let mut updated: Vec<PhotoId> = ids.iter().filter(|id| *id != &p0).cloned().collect();
        let extra1 = PhotoId::from_content(b"extra-1");
        let extra2 = PhotoId::from_content(b"extra-2");
        updated.push(extra1.clone());
        updated.push(extra2.clone());

        deck.set_photos(&updated);

        // Current photo p2 must still be current.
        assert_eq!(deck.current(), Some(&p2));
        // Previously shown p1 must still precede p2 without scrambling.
        assert_eq!(deck.deck[0], p1);
        assert_eq!(deck.deck[1], p2);

        // Both new photos must appear in the remaining cycle (after cursor).
        let mut remaining = Vec::new();
        for _ in 0..(updated.len() - 2) {
            remaining.push(deck.advance().unwrap().clone());
        }
        assert!(remaining.contains(&extra1));
        assert!(remaining.contains(&extra2));
    }
}
