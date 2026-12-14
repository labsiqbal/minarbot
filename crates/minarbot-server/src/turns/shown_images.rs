//! Which turns have their own attached images in front of the model right
//! now, so `read_attachment` claims an image is already included only when
//! it really was sent as a picture.

use crate::sync::Mutex;
use std::{collections::HashMap, sync::Arc};

/// The turns whose running engine call carries their attached images.
#[derive(Clone, Default)]
pub(crate) struct ShownImages(Arc<Mutex<HashMap<String, usize>>>);

impl ShownImages {
    /// Marks `turn` as showing its images until the returned guard drops.
    pub(crate) fn show(&self, turn: &str) -> Shown {
        *self.0.lock().entry(turn.to_owned()).or_default() += 1;
        Shown {
            turns: self.clone(),
            turn: turn.to_owned(),
        }
    }

    /// Whether an engine call of `turn` carries its attached images.
    pub(crate) fn shown(&self, turn: &str) -> bool {
        self.0.lock().contains_key(turn)
    }
}

/// Keeps a turn marked as showing its images.
pub(crate) struct Shown {
    turns: ShownImages,
    turn: String,
}

impl Drop for Shown {
    fn drop(&mut self) {
        let mut turns = self.turns.0.lock();
        if let Some(count) = turns.get_mut(&self.turn) {
            *count -= 1;
            if *count == 0 {
                turns.remove(&self.turn);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_shows_its_images_while_a_call_holds_them() {
        let turns = ShownImages::default();
        assert!(!turns.shown("turn"));
        let first = turns.show("turn");
        let second = turns.show("turn");
        assert!(turns.shown("turn") && !turns.shown("other"));
        drop(first);
        assert!(turns.shown("turn"));
        drop(second);
        assert!(!turns.shown("turn"));
    }
}
