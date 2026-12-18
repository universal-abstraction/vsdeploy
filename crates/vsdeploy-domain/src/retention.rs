//! Which entries a prune keeps: one rule for Releases and Revisions. Entries
//! come newest first, each with a [`Rank`]. Protected entries are always kept
//! and not counted; of the others, `keep` are kept, the preferred ones first
//! and then the rest, each group newest first. Everything else is removed,
//! oldest first, so a prune that stops halfway has removed the oldest.
use serde::Serialize;

/// How strongly an entry is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rank {
    /// Cannot be removed (used, active or prepared).
    Protected,
    /// Kept before the others (a Revision that has run).
    Preferred,
    Other,
}

/// The decision of a prune.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Retention<Id> {
    /// Newest first.
    pub kept: Vec<Id>,
    /// Oldest first: the order to remove them in.
    pub removed: Vec<Id>,
}

/// Decide a prune over `entries`, newest first.
pub fn retain<Id: Copy + PartialEq>(entries: &[(Id, Rank)], keep: usize) -> Retention<Id> {
    let mut chosen = Vec::new();
    for rank in [Rank::Preferred, Rank::Other] {
        chosen.extend(
            entries
                .iter()
                .filter(|(_, r)| *r == rank)
                .map(|(id, _)| *id)
                .take(keep.saturating_sub(chosen.len())),
        );
    }
    let kept_entry = |(id, rank): &(Id, Rank)| *rank == Rank::Protected || chosen.contains(id);
    Retention {
        kept: entries
            .iter()
            .filter(|entry| kept_entry(entry))
            .map(|(id, _)| *id)
            .collect(),
        removed: entries
            .iter()
            .rev()
            .filter(|entry| !kept_entry(entry))
            .map(|(id, _)| *id)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_entries_stay_and_do_not_count() {
        let entries = [
            (5, Rank::Protected),
            (4, Rank::Other),
            (3, Rank::Protected),
            (2, Rank::Other),
        ];
        let decided = retain(&entries, 1);
        assert_eq!(decided.kept, [5, 4, 3]);
        assert_eq!(decided.removed, [2]);
    }

    #[test]
    fn preferred_entries_are_kept_before_newer_others() {
        // 6 runs now; 5 was pushed but never ran; 4, 3 and 1 ran.
        let entries = [
            (6, Rank::Protected),
            (5, Rank::Other),
            (4, Rank::Preferred),
            (3, Rank::Preferred),
            (2, Rank::Other),
            (1, Rank::Preferred),
        ];
        let decided = retain(&entries, 2);
        assert_eq!(decided.kept, [6, 4, 3]);
        assert_eq!(decided.removed, [1, 2, 5], "oldest first");
        let more = retain(&entries, 4);
        assert_eq!(more.kept, [6, 5, 4, 3, 1]);
        assert_eq!(more.removed, [2]);
    }

    #[test]
    fn keep_zero_removes_all_but_the_protected() {
        let entries = [(3, Rank::Preferred), (2, Rank::Protected), (1, Rank::Other)];
        let decided = retain(&entries, 0);
        assert_eq!(decided.kept, [2]);
        assert_eq!(decided.removed, [1, 3]);
    }
}
