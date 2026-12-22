use super::*;

#[tokio::test]
async fn lifecycle_and_reorder_audit() {
    let f = fixture().await;
    let a =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("A"), Destination::Queue),
        )
        .await
        .unwrap();
    let b =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("B"), Destination::Queue),
        )
        .await
        .unwrap();

    f.uc.move_entry(&f.owner, &f.group, &b, QueueStatus::Queued, 0)
        .await
        .unwrap();
    let last = f.audit.entries().last().unwrap().clone();
    assert_eq!(*last.action(), AuditAction::QueueReordered);
    assert_eq!(last.details(), Some("B: #2 \u{2192} #1"));

    // A no-op move writes and publishes nothing.
    let before = f.audit.entries().len();
    f.events.take();
    f.uc.move_entry(&f.owner, &f.group, &b, QueueStatus::Queued, 0)
        .await
        .unwrap();
    assert_eq!(f.audit.entries().len(), before);
    assert_eq!(f.events.take(), Vec::new());

    f.uc.mark_purchased(&f.owner, &f.group, &b).await.unwrap();
    f.uc.demote(&f.owner, &f.group, &a).await.unwrap();
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    assert!(board.queued.is_empty());
    assert_eq!(board.purchased[0].display_name, "B");
    assert_eq!(board.staged[0].display_name, "A");

    f.uc.promote(&f.owner, &f.group, &a).await.unwrap();
    f.uc.remove(&f.owner, &f.group, &b).await.unwrap();
    let changed = DomainEvent::QueueChanged {
        group_id: f.group.clone(),
    };
    assert_eq!(f.events.take(), vec![changed; 4]);
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    assert_eq!(board.queued.len(), 1);
    assert!(board.purchased.is_empty());
}

#[tokio::test]
async fn validation_and_errors() {
    let f = fixture().await;
    assert!(matches!(
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(Some(PoeItemId::new()), None, Destination::Queue)
        )
        .await,
        Err(QueueServiceError::ItemNotFound)
    ));
    assert!(matches!(
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, None, Destination::Queue)
        )
        .await,
        Err(QueueServiceError::Queue(QueueError::MissingItem))
    ));
    let mut bad = new_entry(None, Some("X"), Destination::Queue);
    bad.trade_link = Some("javascript:alert(1)".into());
    assert!(matches!(
        f.uc.add(&f.owner, &f.group, bad).await,
        Err(QueueServiceError::Queue(
            QueueError::InvalidTradeLink { .. }
        ))
    ));

    assert!(
        f.events.take().is_empty(),
        "rejected changes publish nothing"
    );

    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("X"), Destination::Queue),
        )
        .await
        .unwrap();
    f.uc.edit(
        &f.owner,
        &f.group,
        &id,
        EntryEdit {
            custom_name: Some("Y".into()),
            trade_link: Some("https://www.pathofexile.com/trade2/search/poe2/x".into()),
            notes: Some("buy at 5 div".into()),
        },
    )
    .await
    .unwrap();
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    assert_eq!(board.queued[0].display_name, "Y");
    assert_eq!(board.queued[0].notes.as_deref(), Some("buy at 5 div"));
}

#[tokio::test]
async fn access_control() {
    let f = fixture().await;
    let stranger = UserId::new();
    assert!(matches!(
        f.uc.board(&f.group, Some(&stranger), PurchasedShown::All)
            .await,
        Err(QueueServiceError::GroupNotFound)
    ));
    assert!(matches!(
        f.uc.add(
            &stranger,
            &f.group,
            new_entry(None, Some("X"), Destination::Queue)
        )
        .await,
        Err(QueueServiceError::GroupNotFound)
    ));

    // Public: strangers can view read-only but not modify.
    let mut group = f.uc.groups.find_by_id(&f.group).await.unwrap().unwrap();
    group.set_visibility(&f.owner, Visibility::Public).unwrap();
    f.uc.groups.save(&group).await.unwrap();
    let board =
        f.uc.board(&f.group, None, PurchasedShown::All)
            .await
            .unwrap();
    assert!(!board.can_modify);
    assert!(matches!(
        f.uc.add(
            &stranger,
            &f.group,
            new_entry(None, Some("X"), Destination::Queue)
        )
        .await,
        Err(QueueServiceError::NotAMember)
    ));
}

#[tokio::test]
async fn moves_between_lists_are_audited_like_the_buttons() {
    let f = fixture().await;
    let add = |name: &'static str, dest| {
        f.uc.add(&f.owner, &f.group, new_entry(None, Some(name), dest))
    };
    let a = add("A", Destination::Queue).await.unwrap();
    add("B", Destination::Queue).await.unwrap();
    let s = add("S", Destination::Staging).await.unwrap();
    f.events.take();
    let last = || f.audit.entries().last().unwrap().clone();

    // Staging → queue at index 0.
    f.uc.move_entry(&f.owner, &f.group, &s, QueueStatus::Queued, 0)
        .await
        .unwrap();
    assert_eq!(*last().action(), AuditAction::ItemPromotedToQueue);
    assert_eq!(last().details(), Some("S"));
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    let names: Vec<_> = board
        .queued
        .iter()
        .map(|e| e.display_name.as_str())
        .collect();
    assert_eq!(names, ["S", "A", "B"]);

    // Queue → purchased, then purchased → staging (undo).
    f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Purchased, 0)
        .await
        .unwrap();
    assert_eq!(*last().action(), AuditAction::ItemMarkedPurchased);
    f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Staged, 0)
        .await
        .unwrap();
    assert_eq!(*last().action(), AuditAction::ItemDemotedToStaging);
    assert_eq!(f.events.take().len(), 3);

    // Rejected and no-op moves write and publish nothing.
    let before = f.audit.entries().len();
    assert!(matches!(
        f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Purchased, 0)
            .await,
        Err(QueueServiceError::Queue(
            QueueError::InvalidTransition { .. }
        ))
    ));
    f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Staged, 3)
        .await
        .unwrap();
    assert_eq!(f.audit.entries().len(), before);
    assert_eq!(f.events.take(), Vec::new());
}
