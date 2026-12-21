//! End-to-end tests of live group page updates over the WebSocket (ADR 0008).

mod support;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use support::{between, next_html, next_push, spawn, Pushed, Via};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

#[tokio::test]
async fn members_see_each_others_changes() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;

    let mut ws = app.connect_ws(&group, Some(&bob), None).await.unwrap();
    // The first message brings the page up to date.
    let first = next_html(&mut ws).await;
    for region in [
        r#"<div id="board">"#,
        r#"id="invite""#,
        r#"id="members""#,
        r#"id="activity""#,
    ] {
        assert!(first.contains(region), "missing {region}");
    }
    assert!(first.contains("Queue (0)"));

    app.add_entry(&alice, &group, "Mirror Shard", false).await;
    let pushed = next_html(&mut ws).await;
    assert!(pushed.contains("Mirror Shard") && pushed.contains("Queue (1)"));
    assert!(pushed.contains("added an item to the queue"));

    app.post(
        &format!("/groups/{group}/invite/regenerate"),
        Some(&alice),
        Via::Page,
        &[],
    )
    .await;
    let pushed = next_html(&mut ws).await;
    let new_code = between(&pushed, r#"<code class="code">"#, "<");
    assert_ne!(new_code, code);
}

#[tokio::test]
async fn handshake_checks_origin_and_access() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    let status = |r: Result<support::Socket, WsError>| match r {
        Err(WsError::Http(res)) => res.status().as_u16(),
        Ok(_) => 101,
        Err(e) => panic!("{e}"),
    };
    let evil = app
        .connect_ws(&group, Some(&alice), Some("https://evil.example"))
        .await;
    assert_eq!(status(evil), StatusCode::FORBIDDEN.as_u16());
    let anon = app.connect_ws(&group, None, None).await;
    assert_eq!(status(anon), StatusCode::NOT_FOUND.as_u16());
    let own_origin = app.connect_ws(&group, Some(&alice), Some(&app.base)).await;
    assert_eq!(status(own_origin), 101);
}

#[tokio::test]
async fn losing_access_closes_the_socket_for_a_reload() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;

    let mut bob_ws = app.connect_ws(&group, Some(&bob), None).await.unwrap();
    next_html(&mut bob_ws).await;
    let mut alice_ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    let page = next_html(&mut alice_ws).await;
    let kick = between(&page, "/members/", "/kick");

    app.post(
        &format!("/groups/{group}/members/{kick}/kick"),
        Some(&alice),
        Via::Page,
        &[],
    )
    .await;
    assert!(matches!(next_push(&mut bob_ws).await, Pushed::Closed(4001)));
    // The owner just sees the member list shrink.
    assert!(next_html(&mut alice_ws).await.contains("Members (1)"));

    app.post(
        &format!("/groups/{group}/delete"),
        Some(&alice),
        Via::Page,
        &[],
    )
    .await;
    assert!(matches!(
        next_push(&mut alice_ws).await,
        Pushed::Closed(4001)
    ));
}

#[tokio::test]
async fn shutting_down_closes_sockets_so_clients_reconnect() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let mut ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    next_html(&mut ws).await;

    app.shutdown.send(true).unwrap();
    // 1001 "going away": the client retries with backoff rather than reloading.
    assert!(matches!(next_push(&mut ws).await, Pushed::Closed(1001)));
}

#[tokio::test]
async fn oversized_messages_close_the_socket() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let mut ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    next_html(&mut ws).await;

    ws.send(Message::Text("hi".into())).await.unwrap();
    app.add_entry(&alice, &group, "Mirror Shard", false).await;
    assert!(next_html(&mut ws).await.contains("Mirror Shard"));

    // The server may hang up before everything is sent.
    let _ = ws.send(Message::Binary(vec![0; 64 * 1024].into())).await;
    let next = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("still open after 5s");
    assert!(
        matches!(next, None | Some(Err(_) | Ok(Message::Close(_)))),
        "{next:?}"
    );
}
