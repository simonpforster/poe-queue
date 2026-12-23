//! Simultaneous changes to one group: none may undo another.

mod support;

use std::sync::Arc;

use reqwest::StatusCode;
use support::{Via, location, spawn, spawn_with};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_joins_all_count() {
    let app = Arc::new(spawn_with(|c| c.server.trusted_proxy_hops = 1).await);
    let owner = app.register_from(0).await;
    let group = app.create_group(&owner, "Raid").await;
    let code = app.invite_code(&owner, &group).await;
    let mut users = vec![];
    for i in 1..=8 {
        users.push(app.register_from(i).await);
    }
    let joins: Vec<_> = users
        .into_iter()
        .map(|u| {
            let (app, code) = (app.clone(), code.clone());
            tokio::spawn(async move {
                app.post(
                    "/groups/join",
                    Some(&u),
                    Via::Page,
                    &[("invite_code", &code)],
                )
                .await
                .status()
            })
        })
        .collect();
    let mut joined = 1;
    for j in joins {
        joined += i64::from(j.await.unwrap() == StatusCode::SEE_OTHER);
    }
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM group_members WHERE group_id = ?")
        .bind(&group)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(stored, joined, "members told they joined");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kicked_member_stays_out() {
    let app = spawn().await;
    let owner = app.register("Owner", "owner@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let mut back = 0;
    for round in 0..20 {
        let group = app.create_group(&owner, "Raid").await;
        let code = app.invite_code(&owner, &group).await;
        app.join(&bob, &code).await;
        let bob_id: String = sqlx::query_scalar(
            "SELECT user_id FROM group_members WHERE group_id = ? AND role = 'member'",
        )
        .bind(&group)
        .fetch_one(&app.db)
        .await
        .unwrap();
        let kick = format!("/groups/{group}/members/{bob_id}/kick");
        let regen = format!("/groups/{group}/invite/regenerate");
        let (k, r) = tokio::join!(
            app.post(&kick, Some(&owner), Via::Page, &[]),
            app.post(&regen, Some(&owner), Via::Page, &[]),
        );
        assert!(
            k.status() == StatusCode::SEE_OTHER && r.status() == StatusCode::SEE_OTHER,
            "round {round}"
        );
        back += i32::from(
            app.get(&format!("/groups/{group}"), Some(&bob))
                .await
                .status()
                == StatusCode::OK,
        );
    }
    assert_eq!(
        back, 0,
        "rounds of 20 in which the kicked member still had access"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_group_stays_deleted() {
    let app = spawn().await;
    let owner = app.register("Owner", "owner@example.test").await;
    let mut back = 0;
    for _ in 0..20 {
        let group = app.create_group(&owner, "Raid").await;
        let (delete, regen) = (
            format!("/groups/{group}/delete"),
            format!("/groups/{group}/invite/regenerate"),
        );
        let (d, _) = tokio::join!(
            app.post(&delete, Some(&owner), Via::Page, &[]),
            app.post(&regen, Some(&owner), Via::Page, &[]),
        );
        assert_eq!(location(&d), "/dashboard");
        back += i32::from(
            app.get(&format!("/groups/{group}"), Some(&owner))
                .await
                .status()
                == StatusCode::OK,
        );
    }
    assert_eq!(back, 0, "rounds of 20 in which the deleted group came back");
}
