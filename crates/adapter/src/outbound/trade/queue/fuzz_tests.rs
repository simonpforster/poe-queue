//! Random mixes of callers, priorities, give-ups, rate limits and a panicking
//! upstream, in paused time. Run longer with
//! `PROPTEST_CASES=20000 cargo test -p poe-queue-adapter --release queue::fuzz_tests`.

use std::sync::atomic::{AtomicUsize, Ordering};

use proptest::prelude::*;

use super::*;

#[derive(Debug, Clone, Copy)]
enum Answer {
    Ok,
    Limited(u64),
    Down,
    Panic,
}

struct Fuzzy {
    answers: Vec<Answer>,
    calls: AtomicUsize,
}

#[async_trait]
impl Upstream for Arc<Fuzzy> {
    async fn run(&self, _: &TradeRequest) -> Reply {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(1)).await;
        match self.answers.get(n).copied().unwrap_or(Answer::Ok) {
            Answer::Ok => Ok(Outcome::Link(SearchListings {
                total: 1,
                listings: Vec::new(),
                icon: None,
                unique_name: None,
            })),
            Answer::Limited(s) => Err(TradeError::RateLimited {
                retry_after_secs: s,
            }),
            Answer::Down => Err(TradeError::Unavailable("down".into())),
            Answer::Panic => panic!("upstream panicked"),
        }
    }

    fn link_category(&self, _: &TradeSearchLink) -> Option<ItemCategory> {
        None
    }

    fn limit_state(&self) -> Option<LimitState> {
        None
    }
}

#[derive(Debug, Clone)]
struct Call {
    id: u8,
    priority: TradePriority,
    /// Seconds after the start; dropped by its caller this long after asking.
    give_up_after: Option<u64>,
    delay: u64,
}

fn link(id: u8) -> TradeSearchLink {
    TradeSearchLink::parse(&format!(
        "https://www.pathofexile.com/trade2/search/poe2/Standard/id{id}"
    ))
    .unwrap()
}

fn calls() -> impl Strategy<Value = Vec<Call>> {
    prop::collection::vec(
        (
            0u8..8,
            prop::sample::select(vec![
                TradePriority::Waiting,
                TradePriority::Interactive,
                TradePriority::Background,
            ]),
            prop::option::of(0u64..30),
            0u64..20,
        )
            .prop_map(|(id, priority, give_up_after, delay)| Call {
                id,
                priority,
                give_up_after,
                delay,
            }),
        1..40,
    )
}

fn answers() -> impl Strategy<Value = Vec<Answer>> {
    prop::collection::vec(
        prop_oneof![
            6 => Just(Answer::Ok),
            2 => (0u64..400).prop_map(Answer::Limited),
            1 => Just(Answer::Down),
            1 => Just(Answer::Panic),
        ],
        0..12,
    )
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    // The queue logs refusals. With no subscriber on this thread, the log
    // line's cached interest could race with the log-capturing tests that
    // run beside these: a sink subscriber keeps it enabled for them.
    let _quiet = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(std::io::sink)
            .finish(),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(f)
}

/// Fewer cases by default for the slow tests; `PROPTEST_CASES` still wins.
fn few(cases: u32) -> ProptestConfig {
    if std::env::var("PROPTEST_CASES").is_ok() {
        ProptestConfig::default()
    } else {
        ProptestConfig::with_cases(cases)
    }
}

proptest! {
    #![proptest_config(few(48))]

    #[test]
    fn every_caller_is_answered_and_the_queue_drains(
        calls in calls(),
        answers in answers(),
        capacity in 0usize..10,
        page_wait in 0u64..60,
    ) {
        run(async {
            let upstream = Arc::new(Fuzzy { answers, calls: AtomicUsize::new(0) });
            let queue = Arc::new(QueuedTradeSearch::with_upstream(
                upstream.clone(),
                capacity,
                Duration::from_secs(page_wait),
            ));
            let tasks: Vec<_> = calls
                .iter()
                .cloned()
                .map(|c| {
                    let queue = queue.clone();
                    let give_up = c.give_up_after;
                    let task = tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(c.delay)).await;
                        let link = link(c.id);
                        let ask = queue.link_listings(&link, c.priority);
                        match give_up {
                            // The caller walks away this long after asking.
                            Some(s) => tokio::time::timeout(Duration::from_secs(s), ask).await.ok(),
                            None => Some(ask.await),
                        }
                    });
                    (c, task)
                })
                .collect();
            let mut full = 0;
            for (_, task) in tasks {
                let done = tokio::time::timeout(Duration::from_secs(100_000), task)
                    .await
                    .expect("a caller was never answered")
                    .expect("a caller panicked");
                let Some(done) = done else { continue };
                match done {
                    Ok(_) | Err(TradeError::RateLimited { .. } | TradeError::Unavailable(_)) => {}
                    Err(TradeError::QueueFull) => full += 1,
                    Err(e) => prop_assert!(false, "unexpected {e:?}"),
                }
            }
            tokio::time::sleep(Duration::from_secs(100_000)).await;
            {
                let state = queue.shared.state();
                prop_assert!(state.pending.is_empty(), "{} still pending", state.pending.len());
                prop_assert!(state.interactive.is_empty() && state.background.is_empty());
                prop_assert!(state.paused_until.is_none());
            }

            let distinct = calls.iter().map(|c| c.id).collect::<std::collections::HashSet<_>>().len();
            prop_assert!(upstream.calls.load(Ordering::SeqCst) <= calls.len() * (MAX_LIMIT_HOLDS as usize + 1));
            // With room for every distinct search nothing is refused; this
            // mirrors the room `submit` leaves background requests.
            let room = capacity.max(1) - capacity.max(1) / 4;
            if distinct <= room {
                prop_assert_eq!(full, 0, "refused with room for {} in {}", distinct, room);
            }

            // A worker that panicked came back: a new search is answered.
            let after = queue.link_listings(&link(99), TradePriority::Interactive).await;
            prop_assert!(after.is_ok() || matches!(after, Err(TradeError::Unavailable(_) | TradeError::RateLimited { .. })), "{after:?}");
            Ok(())
        })?;
    }

    #[test]
    fn identical_requests_made_together_cost_one_search(n in 1usize..30, priority in 0usize..3) {
        run(async {
            let upstream = Arc::new(Fuzzy { answers: Vec::new(), calls: AtomicUsize::new(0) });
            let queue = Arc::new(QueuedTradeSearch::with_upstream(upstream.clone(), 2, Duration::from_secs(60)));
            let priority = [TradePriority::Waiting, TradePriority::Interactive, TradePriority::Background][priority];
            let tasks: Vec<_> = (0..n)
                .map(|_| {
                    let queue = queue.clone();
                    tokio::spawn(async move { queue.link_listings(&link(1), priority).await })
                })
                .collect();
            for t in tasks {
                prop_assert!(t.await.unwrap().is_ok());
            }
            prop_assert_eq!(upstream.calls.load(Ordering::SeqCst), 1);
            Ok(())
        })?;
    }
}
