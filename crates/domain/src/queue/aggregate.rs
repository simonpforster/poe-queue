use super::entity::QueueItem;
use super::error::QueueError;
use super::value::{Destination, EntryDetails, Position, QueueItemId, QueueStatus};
use crate::group::value::GroupId;
use crate::item::value::PoeItemId;
use crate::user::value::UserId;

/// What [`GroupQueue::move_entry`] changed, matching the button that makes
/// the same change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    Unchanged,
    /// Moved within the queue.
    Reordered {
        from: Position,
        to: Position,
    },
    /// Staged → queue.
    Promoted,
    /// Queued or purchased → staging.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue, or
    /// [`QueueError::InvalidTransition`] when the entry is already staged.
    Demoted,
    /// Queued → purchased.
    Purchased,
}

/// All queue and staging entries of one group.
///
/// Invariants:
/// - queued entries have contiguous positions `0..n`;
/// - staged and purchased entries have no position;
/// - every entry references a catalogue item or has a custom name.
#[derive(Debug, Clone)]
pub struct GroupQueue {
    group_id: GroupId,
    entries: Vec<QueueItem>,
    removed: Vec<QueueItemId>,
}

impl GroupQueue {
    /// Build from stored entries, repairing positions if they drifted
    /// (gaps or ties are resolved by position, then age).
    #[must_use]
    pub fn load(group_id: GroupId, entries: Vec<QueueItem>) -> Self {
        let mut queue = Self {
            group_id,
            entries,
            removed: vec![],
        };
        queue.renumber();
        queue
    }

    #[must_use]
    pub fn group_id(&self) -> &GroupId {
        &self.group_id
    }

    /// Every entry, in no particular order.
    #[must_use]
    pub fn entries(&self) -> &[QueueItem] {
        &self.entries
    }

    /// Entries removed since loading; the repository deletes these.
    #[must_use]
    pub fn removed(&self) -> &[QueueItemId] {
        &self.removed
    }

    #[must_use]
    pub fn get(&self, id: &QueueItemId) -> Option<&QueueItem> {
        self.entries.iter().find(|e| e.id() == id)
    }

    /// Queued entries in purchase order.
    #[must_use]
    pub fn queued(&self) -> Vec<&QueueItem> {
        let mut v: Vec<_> = self.with_status(QueueStatus::Queued).collect();
        v.sort_by_key(|e| e.position().copied());
        v
    }

    /// Staged entries, oldest first.
    #[must_use]
    pub fn staged(&self) -> Vec<&QueueItem> {
        let mut v: Vec<_> = self.with_status(QueueStatus::Staged).collect();
        v.sort_by_key(|e| *e.created_at());
        v
    }

    /// Purchased entries, most recently purchased first.
    #[must_use]
    pub fn purchased(&self) -> Vec<&QueueItem> {
        let mut v: Vec<_> = self.with_status(QueueStatus::Purchased).collect();
        v.sort_by_key(|e| std::cmp::Reverse(*e.updated_at()));
        v
    }

    /// Adds an entry to staging or the end of the queue.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::MissingItem`] when there is neither a `PoE` item nor a custom name.
    pub fn add(
        &mut self,
        poe_item_id: Option<PoeItemId>,
        added_by: UserId,
        details: EntryDetails,
        destination: Destination,
    ) -> Result<QueueItemId, QueueError> {
        if poe_item_id.is_none() && details.custom_name.is_none() {
            return Err(QueueError::MissingItem);
        }
        let (status, position) = match destination {
            Destination::Staging => (QueueStatus::Staged, None),
            Destination::Queue => (QueueStatus::Queued, Some(self.next_position())),
        };
        let entry = QueueItem::new(
            self.group_id.clone(),
            poe_item_id,
            added_by,
            details,
            status,
            position,
        );
        let id = entry.id().clone();
        self.entries.push(entry);
        Ok(id)
    }

    /// Staged → end of the queue.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue, or
    /// [`QueueError::InvalidTransition`] when the entry isn't staged.
    pub fn promote(&mut self, id: &QueueItemId) -> Result<(), QueueError> {
        let next = self.next_position();
        let entry = self.entry_mut(id)?;
        expect_status(entry, &[QueueStatus::Staged], "add to queue")?;
        entry.set_status(QueueStatus::Queued, Some(next));
        Ok(())
    }

    /// Queued or purchased → staging.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue, or
    /// [`QueueError::InvalidTransition`] when the entry is already staged.
    pub fn demote(&mut self, id: &QueueItemId) -> Result<(), QueueError> {
        let entry = self.entry_mut(id)?;
        expect_status(
            entry,
            &[QueueStatus::Queued, QueueStatus::Purchased],
            "move to staging",
        )?;
        entry.set_status(QueueStatus::Staged, None);
        self.renumber();
        Ok(())
    }

    /// Queued → purchased (leaves the ordering).
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue, or
    /// [`QueueError::InvalidTransition`] when the entry isn't queued.
    pub fn mark_purchased(&mut self, id: &QueueItemId) -> Result<(), QueueError> {
        let entry = self.entry_mut(id)?;
        expect_status(entry, &[QueueStatus::Queued], "mark purchased")?;
        entry.set_status(QueueStatus::Purchased, None);
        self.renumber();
        Ok(())
    }

    /// Takes an entry out of the queue and remembers it as removed.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue.
    pub fn remove(&mut self, id: &QueueItemId) -> Result<QueueItem, QueueError> {
        let idx = self
            .entries
            .iter()
            .position(|e| e.id() == id)
            .ok_or(QueueError::NotFound)?;
        let entry = self.entries.remove(idx);
        self.removed.push(entry.id().clone());
        self.renumber();
        Ok(entry)
    }

    /// Move a queued entry to `index` (clamped to the end of the queue).
    /// Returns whether its position changed.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue, or
    /// [`QueueError::InvalidTransition`] when the entry isn't queued.
    pub fn move_to(&mut self, id: &QueueItemId, index: usize) -> Result<bool, QueueError> {
        expect_status(self.entry_mut(id)?, &[QueueStatus::Queued], "reorder")?;
        let mut order: Vec<QueueItemId> = self.queued().iter().map(|e| e.id().clone()).collect();
        let from = order
            .iter()
            .position(|e| e == id)
            .ok_or(QueueError::NotFound)?;
        let to = index.min(order.len() - 1);
        if from == to {
            return Ok(false);
        }
        let moved = order.remove(from);
        order.insert(to, moved);
        for (i, entry_id) in order.iter().enumerate() {
            self.entry_mut(entry_id)?.set_position(Some(position_at(i)));
        }
        Ok(true)
    }

    /// Move an entry to another list, or within the queue, as one change.
    ///
    /// Only the queue is ordered: `index` places the entry in the queue
    /// (clamped to its end) and is ignored for staging and purchased, which
    /// keep their own order (oldest first, most recently purchased first).
    /// Allowed moves are the ones the buttons make: staged → queue, queued →
    /// staging or purchased, purchased → staging. Dropping a staged or
    /// purchased entry back into its own list changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue, or
    /// [`QueueError::InvalidTransition`] for a move the buttons don't offer.
    pub fn move_entry(
        &mut self,
        id: &QueueItemId,
        target: QueueStatus,
        index: usize,
    ) -> Result<MoveOutcome, QueueError> {
        let from = *self.get(id).ok_or(QueueError::NotFound)?.status();
        match (from, target) {
            (QueueStatus::Queued, QueueStatus::Queued) => {
                let before = self.get(id).and_then(|e| e.position().copied());
                if !self.move_to(id, index)? {
                    return Ok(MoveOutcome::Unchanged);
                }
                let after = self.get(id).and_then(|e| e.position().copied());
                match (before, after) {
                    (Some(from), Some(to)) => Ok(MoveOutcome::Reordered { from, to }),
                    _ => Ok(MoveOutcome::Unchanged),
                }
            }
            (QueueStatus::Staged, QueueStatus::Staged)
            | (QueueStatus::Purchased, QueueStatus::Purchased) => Ok(MoveOutcome::Unchanged),
            (QueueStatus::Staged, QueueStatus::Queued) => {
                self.promote(id)?;
                self.move_to(id, index)?;
                Ok(MoveOutcome::Promoted)
            }
            (_, QueueStatus::Staged) => {
                self.demote(id)?;
                Ok(MoveOutcome::Demoted)
            }
            (_, QueueStatus::Purchased) => {
                self.mark_purchased(id)?;
                Ok(MoveOutcome::Purchased)
            }
            (QueueStatus::Purchased, QueueStatus::Queued) => Err(QueueError::InvalidTransition {
                from,
                action: "add to queue",
            }),
        }
    }

    /// Purchased entries are refused: they are history, and an edit would make
    /// one look like the latest purchase.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError::NotFound`] when `id` isn't in the queue,
    /// [`QueueError::EditPurchased`] for a purchased entry, or
    /// [`QueueError::MissingItem`] when the edit would leave it with no item or name.
    pub fn update_details(
        &mut self,
        id: &QueueItemId,
        details: EntryDetails,
    ) -> Result<(), QueueError> {
        let entry = self.entry_mut(id)?;
        if *entry.status() == QueueStatus::Purchased {
            return Err(QueueError::EditPurchased);
        }
        if entry.poe_item_id().is_none() && details.custom_name.is_none() {
            return Err(QueueError::MissingItem);
        }
        entry.set_details(details);
        Ok(())
    }

    fn with_status(&self, status: QueueStatus) -> impl Iterator<Item = &QueueItem> {
        self.entries.iter().filter(move |e| *e.status() == status)
    }

    fn next_position(&self) -> Position {
        position_at(self.with_status(QueueStatus::Queued).count())
    }

    fn entry_mut(&mut self, id: &QueueItemId) -> Result<&mut QueueItem, QueueError> {
        self.entries
            .iter_mut()
            .find(|e| e.id() == id)
            .ok_or(QueueError::NotFound)
    }

    fn renumber(&mut self) {
        let mut queued: Vec<(Option<Position>, crate::time::Timestamp, QueueItemId)> = self
            .with_status(QueueStatus::Queued)
            .map(|e| (e.position().copied(), *e.created_at(), e.id().clone()))
            .collect();
        // Entries missing a position sort last.
        queued.sort_by_key(|(p, created, _)| (p.is_none(), *p, *created));
        let order: Vec<QueueItemId> = queued.into_iter().map(|(_, _, id)| id).collect();
        for entry in &mut self.entries {
            let position = order
                .iter()
                .position(|id| id == entry.id())
                .map(position_at);
            if entry.position() != position.as_ref() {
                entry.set_position(position);
            }
        }
    }
}

/// A queue can't hold `i32::MAX` entries, so saturating never matters.
fn position_at(index: usize) -> Position {
    Position::new(i32::try_from(index).unwrap_or(i32::MAX))
}

fn expect_status(
    entry: &QueueItem,
    allowed: &[QueueStatus],
    action: &'static str,
) -> Result<(), QueueError> {
    if allowed.contains(entry.status()) {
        Ok(())
    } else {
        Err(QueueError::InvalidTransition {
            from: *entry.status(),
            action,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(name: &str) -> EntryDetails {
        EntryDetails::new(Some(name), None, None).unwrap()
    }

    fn names(entries: &[&QueueItem]) -> Vec<String> {
        entries
            .iter()
            .map(|e| e.custom_name().unwrap().to_string())
            .collect()
    }

    fn positions(q: &GroupQueue) -> Vec<i32> {
        q.queued()
            .iter()
            .map(|e| e.position().unwrap().as_i32())
            .collect()
    }

    fn queue_of(n: usize) -> (GroupQueue, Vec<QueueItemId>) {
        let mut q = GroupQueue::load(GroupId::new(), vec![]);
        let ids = (0..n)
            .map(|i| {
                q.add(
                    None,
                    UserId::new(),
                    details(&format!("e{i}")),
                    Destination::Queue,
                )
                .unwrap()
            })
            .collect();
        (q, ids)
    }

    #[test]
    fn add_appends_to_queue_or_stages() {
        let (mut q, _) = queue_of(2);
        q.add(None, UserId::new(), details("s"), Destination::Staging)
            .unwrap();
        assert_eq!(names(&q.queued()), ["e0", "e1"]);
        assert_eq!(positions(&q), [0, 1]);
        assert_eq!(names(&q.staged()), ["s"]);
        assert!(q.staged()[0].position().is_none());
    }

    #[test]
    fn add_requires_item_or_name() {
        let mut q = GroupQueue::load(GroupId::new(), vec![]);
        assert_eq!(
            q.add(
                None,
                UserId::new(),
                EntryDetails::default(),
                Destination::Queue
            ),
            Err(QueueError::MissingItem)
        );
        assert!(
            q.add(
                Some(PoeItemId::new()),
                UserId::new(),
                EntryDetails::default(),
                Destination::Queue
            )
            .is_ok()
        );
    }

    #[test]
    fn move_to_reorders_and_clamps() {
        let (mut q, ids) = queue_of(4);
        assert!(q.move_to(&ids[3], 0).unwrap());
        assert_eq!(names(&q.queued()), ["e3", "e0", "e1", "e2"]);
        assert!(q.move_to(&ids[3], 99).unwrap());
        assert_eq!(names(&q.queued()), ["e0", "e1", "e2", "e3"]);
        assert!(!q.move_to(&ids[0], 0).unwrap());
        assert_eq!(positions(&q), [0, 1, 2, 3]);
    }

    #[test]
    fn status_transitions_keep_positions_contiguous() {
        let (mut q, ids) = queue_of(3);
        q.mark_purchased(&ids[1]).unwrap();
        assert_eq!(names(&q.queued()), ["e0", "e2"]);
        assert_eq!(positions(&q), [0, 1]);
        assert_eq!(names(&q.purchased()), ["e1"]);

        q.demote(&ids[0]).unwrap();
        assert_eq!(names(&q.queued()), ["e2"]);
        assert_eq!(positions(&q), [0]);

        q.promote(&ids[0]).unwrap();
        assert_eq!(names(&q.queued()), ["e2", "e0"]);

        // Purchased entries can go back to staging (undo), not straight to the queue.
        assert!(matches!(
            q.promote(&ids[1]),
            Err(QueueError::InvalidTransition { .. })
        ));
        q.demote(&ids[1]).unwrap();
        assert_eq!(names(&q.staged()), ["e1"]);
    }

    #[test]
    fn invalid_transitions() {
        let (mut q, ids) = queue_of(1);
        assert!(matches!(
            q.promote(&ids[0]),
            Err(QueueError::InvalidTransition {
                from: QueueStatus::Queued,
                ..
            })
        ));
        q.demote(&ids[0]).unwrap();
        assert!(q.mark_purchased(&ids[0]).is_err());
        assert!(q.move_to(&ids[0], 0).is_err());
        assert_eq!(q.promote(&QueueItemId::new()), Err(QueueError::NotFound));
    }

    #[test]
    fn remove_tracks_removed_and_renumbers() {
        let (mut q, ids) = queue_of(3);
        q.remove(&ids[0]).unwrap();
        assert_eq!(q.removed(), &[ids[0].clone()]);
        assert_eq!(names(&q.queued()), ["e1", "e2"]);
        assert_eq!(positions(&q), [0, 1]);
    }

    #[test]
    fn load_repairs_gaps_and_ties() {
        let (q, _) = queue_of(3);
        let mut entries = q.entries().to_vec();
        // Simulate drift from concurrent writers: positions 5, 5, 9.
        for (e, p) in entries.iter_mut().zip([5, 5, 9]) {
            e.set_position(Some(Position::new(p)));
        }
        let repaired = GroupQueue::load(q.group_id().clone(), entries);
        assert_eq!(positions(&repaired), [0, 1, 2]);
        assert_eq!(names(&repaired.queued()), ["e0", "e1", "e2"]);
    }

    #[test]
    fn details_are_validated_and_normalised() {
        let d = EntryDetails::new(Some("  Doom Visor "), Some(" "), Some("")).unwrap();
        assert_eq!(d.custom_name.as_deref(), Some("Doom Visor"));
        assert_eq!(d.trade_link, None);
        assert_eq!(d.notes, None);

        let invisible = EntryDetails::new(Some("\u{200b}\u{202e}"), None, None).unwrap();
        assert_eq!(invisible.custom_name, None);

        assert!(
            EntryDetails::new(
                None,
                Some("https://www.pathofexile.com/trade2/search/x"),
                None
            )
            .is_ok()
        );
        for bad in [
            "javascript:alert(1)",
            "ftp://x",
            "https://a b",
            "www.example.com",
        ] {
            assert!(
                matches!(
                    EntryDetails::new(None, Some(bad), None),
                    Err(QueueError::InvalidTradeLink { .. })
                ),
                "{bad} should be rejected"
            );
        }
        assert!(EntryDetails::new(Some(&"x".repeat(65)), None, None).is_err());
        assert!(EntryDetails::new(None, None, Some(&"x".repeat(501))).is_err());
    }

    #[test]
    fn custom_entries_must_keep_a_name() {
        let (mut q, ids) = queue_of(1);
        assert_eq!(
            q.update_details(&ids[0], EntryDetails::default()),
            Err(QueueError::MissingItem)
        );
    }

    #[test]
    fn purchased_entries_cannot_be_edited() {
        let (mut q, ids) = queue_of(2);
        q.mark_purchased(&ids[0]).unwrap();
        let bought_at = *q.get(&ids[0]).unwrap().updated_at();
        assert_eq!(
            q.update_details(&ids[0], details("new")),
            Err(QueueError::EditPurchased)
        );
        assert_eq!(names(&q.purchased()), ["e0"]);
        assert_eq!(*q.get(&ids[0]).unwrap().updated_at(), bought_at);

        q.demote(&ids[0]).unwrap();
        q.update_details(&ids[0], details("new")).unwrap();
        assert_eq!(names(&q.staged()), ["new"]);
    }

    #[test]
    fn move_entry_between_lists() {
        let (mut q, ids) = queue_of(3);
        q.add(None, UserId::new(), details("s"), Destination::Staging)
            .unwrap();
        let s = q.staged()[0].id().clone();

        // Staging → queue at a chosen index.
        assert_eq!(
            q.move_entry(&s, QueueStatus::Queued, 1),
            Ok(MoveOutcome::Promoted)
        );
        assert_eq!(names(&q.queued()), ["e0", "s", "e1", "e2"]);
        assert_eq!(positions(&q), [0, 1, 2, 3]);

        // Within the queue.
        assert_eq!(
            q.move_entry(&s, QueueStatus::Queued, 99),
            Ok(MoveOutcome::Reordered {
                from: Position::new(1),
                to: Position::new(3)
            })
        );
        assert_eq!(
            q.move_entry(&s, QueueStatus::Queued, 3),
            Ok(MoveOutcome::Unchanged)
        );

        // Queue → purchased, queue → staging; the index doesn't matter there.
        assert_eq!(
            q.move_entry(&ids[0], QueueStatus::Purchased, 0),
            Ok(MoveOutcome::Purchased)
        );
        assert_eq!(
            q.move_entry(&ids[1], QueueStatus::Staged, 5),
            Ok(MoveOutcome::Demoted)
        );
        assert_eq!(names(&q.queued()), ["e2", "s"]);
        assert_eq!(positions(&q), [0, 1]);
        assert_eq!(names(&q.purchased()), ["e0"]);
        assert_eq!(names(&q.staged()), ["e1"]);

        // Purchased → staging undoes the purchase.
        assert_eq!(
            q.move_entry(&ids[0], QueueStatus::Staged, 0),
            Ok(MoveOutcome::Demoted)
        );
        assert_eq!(names(&q.staged()), ["e0", "e1"]);
        assert!(q.purchased().is_empty());

        // Unordered lists: dropping back in place is a no-op.
        assert_eq!(
            q.move_entry(&ids[0], QueueStatus::Staged, 1),
            Ok(MoveOutcome::Unchanged)
        );
    }

    #[test]
    fn move_entry_rejects_moves_the_buttons_cannot_make() {
        let (mut q, ids) = queue_of(2);
        q.mark_purchased(&ids[0]).unwrap();
        assert_eq!(
            q.move_entry(&ids[0], QueueStatus::Queued, 0),
            Err(QueueError::InvalidTransition {
                from: QueueStatus::Purchased,
                action: "add to queue"
            })
        );
        q.demote(&ids[1]).unwrap();
        assert!(matches!(
            q.move_entry(&ids[1], QueueStatus::Purchased, 0),
            Err(QueueError::InvalidTransition {
                from: QueueStatus::Staged,
                ..
            })
        ));
        assert_eq!(
            q.move_entry(&QueueItemId::new(), QueueStatus::Queued, 0),
            Err(QueueError::NotFound)
        );
        // Nothing changed.
        assert_eq!(names(&q.purchased()), ["e0"]);
        assert_eq!(names(&q.staged()), ["e1"]);
    }
}
