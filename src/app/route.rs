//! Places a notification leads to: a tile or what needs attention.

/// A place inside Manycraft.
#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    /// The tile of game `key` in `batch`, selected and scrolled into view; the batch's attention tiles when the game is gone.
    Tile { batch: String, key: String },
    /// The grid of a batch, filtered to what needs attention.
    Attention(String),
}

/// Where a click on the notification `tag` about the games `keys` leads: the one tile, or the batch's attention tiles.
pub fn of_notification(tag: &str, keys: &[String]) -> Option<Route> {
    let batch = crate::app::reduce::attention_batch(tag)?;
    Some(match keys {
        [key] => Route::Tile { batch: batch.to_owned(), key: key.clone() },
        _ => Route::Attention(batch.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_about_one_game_opens_its_tile_and_one_about_many_the_batch() {
        let one = vec!["a".to_owned()];
        let two = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(of_notification("attention-b1", &one), Some(Route::Tile { batch: "b1".into(), key: "a".into() }));
        assert_eq!(of_notification("attention-b1", &two), Some(Route::Attention("b1".into())));
        assert_eq!(of_notification("attention-b1", &[]), Some(Route::Attention("b1".into())));
        assert_eq!(of_notification("update", &one), None);
    }

    #[test]
    fn the_tags_of_the_notifications_the_core_raises_lead_back_to_their_route() {
        use crate::app::reduce::attention_tag;
        let one = vec!["k".to_owned()];
        let many = vec!["k".to_owned(), "l".to_owned()];
        for batch in ["b1", "attention-x", "ü 1", ""] {
            let tag = attention_tag(batch);
            assert_eq!(of_notification(&tag, &one), Some(Route::Tile { batch: batch.into(), key: "k".into() }), "{batch}");
            assert_eq!(of_notification(&tag, &many), Some(Route::Attention(batch.into())), "{batch}");
        }
        assert_ne!(attention_tag("b1"), attention_tag("b2"));
        assert_eq!(of_notification("", &one), None);
    }
}
