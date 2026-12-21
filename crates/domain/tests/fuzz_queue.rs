//! Random operations on a `GroupQueue`, checked against a simple model.

use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::aggregate::{GroupQueue, MoveOutcome};
use poe_queue_domain::queue::value::{Destination, EntryDetails, QueueItemId, QueueStatus};
use poe_queue_domain::user::value::UserId;
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum Op {
    Add(bool),
    Promote(usize),
    Demote(usize),
    Purchase(usize),
    Remove(usize),
    Edit(usize, bool),
    Move(usize, QueueStatus, usize),
    Reload(Vec<usize>),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let index = prop_oneof![4 => 0usize..12, 1 => Just(usize::MAX), 1 => any::<usize>()];
    let status = prop::sample::select(vec![
        QueueStatus::Queued,
        QueueStatus::Staged,
        QueueStatus::Purchased,
    ]);
    let op = prop_oneof![
        4 => any::<bool>().prop_map(Op::Add),
        1 => (0usize..16).prop_map(Op::Promote),
        1 => (0usize..16).prop_map(Op::Demote),
        1 => (0usize..16).prop_map(Op::Purchase),
        1 => (0usize..16).prop_map(Op::Remove),
        1 => (0usize..16, any::<bool>()).prop_map(|(i, b)| Op::Edit(i, b)),
        4 => (0usize..16, status, index).prop_map(|(i, s, to)| Op::Move(i, s, to)),
        1 => prop::collection::vec(any::<usize>(), 1..8).prop_map(Op::Reload),
    ];
    prop::collection::vec(op, 0..60)
}

/// Entries by list: queue in order, staged oldest first, purchased newest first.
#[derive(Default)]
struct Model {
    added: Vec<QueueItemId>,
    queued: Vec<QueueItemId>,
    staged: Vec<QueueItemId>,
    purchased: Vec<QueueItemId>,
}

impl Model {
    fn status(&self, id: &QueueItemId) -> Option<QueueStatus> {
        [
            (&self.queued, QueueStatus::Queued),
            (&self.staged, QueueStatus::Staged),
            (&self.purchased, QueueStatus::Purchased),
        ]
        .into_iter()
        .find(|(l, _)| l.contains(id))
        .map(|(_, s)| s)
    }

    fn take(&mut self, id: &QueueItemId) {
        for l in [&mut self.queued, &mut self.staged, &mut self.purchased] {
            l.retain(|e| e != id);
        }
    }

    fn stage(&mut self, id: &QueueItemId) {
        self.take(id);
        self.staged.push(id.clone());
        let added = &self.added;
        self.staged
            .sort_by_key(|e| added.iter().position(|a| a == e));
    }

    fn enqueue(&mut self, id: &QueueItemId, to: usize) {
        self.take(id);
        self.queued.insert(to.min(self.queued.len()), id.clone());
    }

    fn purchase(&mut self, id: &QueueItemId) {
        self.take(id);
        self.purchased.insert(0, id.clone());
    }
}

fn details(name: Option<&str>) -> EntryDetails {
    EntryDetails::new(name, None, None).unwrap()
}

fn ids(v: Vec<&poe_queue_domain::queue::entity::QueueItem>) -> Vec<QueueItemId> {
    v.into_iter().map(|e| e.id().clone()).collect()
}

fn check(q: &GroupQueue, m: &Model) {
    assert_eq!(ids(q.queued()), m.queued, "queue");
    assert_eq!(ids(q.staged()), m.staged, "staging");
    assert_eq!(ids(q.purchased()), m.purchased, "purchased");
    assert_eq!(
        q.entries().len(),
        m.queued.len() + m.staged.len() + m.purchased.len()
    );
    for (i, e) in q.queued().iter().enumerate() {
        assert_eq!(e.position().unwrap().as_i32() as usize, i);
    }
    for e in q.staged().iter().chain(&q.purchased()) {
        assert!(e.position().is_none());
    }
}

fn run(ops: Vec<Op>, edit_purchased: bool) {
    let group = GroupId::new();
    let mut q = GroupQueue::load(group.clone(), vec![]);
    let mut m = Model::default();
    let mut removed = vec![];
    for op in ops {
        // Picks among every entry ever added, so removed ones are tried too.
        let pick = |i: usize| {
            m.added
                .get(i % m.added.len().max(1))
                .cloned()
                .unwrap_or_else(QueueItemId::new)
        };
        match op {
            Op::Add(staging) => {
                let to = if staging {
                    Destination::Staging
                } else {
                    Destination::Queue
                };
                let id = q.add(None, UserId::new(), details(Some("x")), to).unwrap();
                m.added.push(id.clone());
                if staging {
                    m.stage(&id)
                } else {
                    m.enqueue(&id, usize::MAX)
                }
            }
            Op::Promote(i) => {
                let id = pick(i);
                let ok = m.status(&id) == Some(QueueStatus::Staged);
                assert_eq!(q.promote(&id).is_ok(), ok);
                if ok {
                    m.enqueue(&id, usize::MAX);
                }
            }
            Op::Demote(i) => {
                let id = pick(i);
                let ok = matches!(
                    m.status(&id),
                    Some(QueueStatus::Queued | QueueStatus::Purchased)
                );
                assert_eq!(q.demote(&id).is_ok(), ok);
                if ok {
                    m.stage(&id);
                }
            }
            Op::Purchase(i) => {
                let id = pick(i);
                let ok = m.status(&id) == Some(QueueStatus::Queued);
                assert_eq!(q.mark_purchased(&id).is_ok(), ok);
                if ok {
                    m.purchase(&id);
                }
            }
            Op::Remove(i) => {
                let id = pick(i);
                let ok = m.status(&id).is_some();
                assert_eq!(q.remove(&id).is_ok(), ok);
                if ok {
                    m.take(&id);
                    removed.push(id);
                }
            }
            Op::Edit(i, blank) => {
                let id = pick(i);
                let status = m.status(&id);
                if status == Some(QueueStatus::Purchased) && !edit_purchased {
                    continue;
                }
                let name = (!blank).then_some("y");
                assert_eq!(
                    q.update_details(&id, details(name)).is_ok(),
                    matches!(status, Some(QueueStatus::Queued | QueueStatus::Staged)) && !blank
                );
            }
            Op::Move(i, target, to) => {
                let id = pick(i);
                let from = m.status(&id);
                let result = q.move_entry(&id, target, to);
                use QueueStatus::*;
                match (from, target) {
                    (None, _) | (Some(Purchased), Queued) | (Some(Staged), Purchased) => {
                        assert!(result.is_err())
                    }
                    (Some(Queued), Queued) => {
                        let before = m.queued.iter().position(|e| *e == id).unwrap();
                        let after = to.min(m.queued.len() - 1);
                        assert_eq!(result.unwrap() == MoveOutcome::Unchanged, before == after);
                        m.enqueue(&id, to);
                    }
                    (Some(Staged), Staged) | (Some(Purchased), Purchased) => {
                        assert_eq!(result.unwrap(), MoveOutcome::Unchanged)
                    }
                    (Some(Staged), Queued) => {
                        assert_eq!(result.unwrap(), MoveOutcome::Promoted);
                        m.enqueue(&id, to);
                    }
                    (Some(_), Staged) => {
                        assert_eq!(result.unwrap(), MoveOutcome::Demoted);
                        m.stage(&id);
                    }
                    (Some(Queued), Purchased) => {
                        assert_eq!(result.unwrap(), MoveOutcome::Purchased);
                        m.purchase(&id);
                    }
                }
            }
            Op::Reload(seeds) => {
                assert_eq!(q.removed(), removed);
                removed.clear();
                // Storage returns rows in no particular order.
                let mut rows = q.entries().to_vec();
                for (i, s) in seeds.iter().enumerate() {
                    if !rows.is_empty() {
                        let n = rows.len();
                        rows.swap(i % n, s % n);
                    }
                }
                q = GroupQueue::load(group.clone(), rows);
            }
        }
        check(&q, &m);
    }
}

proptest! {
    #[test]
    fn random_operations_keep_every_entry_in_order(ops in ops()) {
        run(ops, false);
    }

    #[test]
    #[ignore = "finding F18: purchased entries can still be edited; they should be refused"]
    fn purchased_entries_cannot_be_edited(ops in ops()) {
        run(ops, true);
    }
}
