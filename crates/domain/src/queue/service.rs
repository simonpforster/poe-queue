use super::entity::QueueItem;
use super::value::{Position, QueueItemId};

pub struct QueueReorderService;

impl QueueReorderService {
    pub fn reorder(
        items: &mut Vec<QueueItem>,
        moved_item_id: &QueueItemId,
        target_position: Position,
    ) {
        items.sort_by_key(|i| i.position().map(|p| p.as_i32()).unwrap_or(i32::MAX));

        let old_idx = items.iter().position(|i| i.id() == moved_item_id);
        if let Some(old_idx) = old_idx {
            let target = target_position.as_i32() as usize;
            let item = items.remove(old_idx);
            let insert_at = target.min(items.len());
            items.insert(insert_at, item);
            for (i, item) in items.iter_mut().enumerate() {
                item.reposition(Position::new(i as i32));
            }
        }
    }
}
