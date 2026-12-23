//! The limiter against a plain model of a sliding window, and the client
//! address logic against hostile `X-Forwarded-For` lines. Run longer with
//! `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release rate_limit::fuzz_tests`.

use std::net::Ipv6Addr;

use axum::http::HeaderValue;
use proptest::prelude::*;

use super::*;

#[derive(Debug, Clone)]
enum Op {
    Reserve(usize),
    Release(usize),
    Clear(usize),
    Sweep,
}

fn ops() -> impl Strategy<Value = Vec<(u64, Op)>> {
    prop::collection::vec(
        (
            0u64..40_000,
            prop_oneof![
                8 => (0usize..3).prop_map(Op::Reserve),
                2 => (0usize..3).prop_map(Op::Release),
                1 => (0usize..3).prop_map(Op::Clear),
                1 => Just(Op::Sweep),
            ],
        ),
        0..120,
    )
}

proptest! {
    /// A hit is allowed exactly when fewer than `limit` earlier hits of the
    /// key are still inside the window, and the wait names when one leaves.
    #[test]
    fn the_window_slides_like_the_model(limit in 1usize..6, window_ms in 1u64..30_000, ops in ops()) {
        let window = Duration::from_millis(window_ms);
        let rl = RateLimiter::new(limit, window);
        let base = Instant::now();
        let mut model: [Vec<u64>; 3] = Default::default();
        let mut held: [Vec<(u64, Hit)>; 3] = Default::default();
        let mut clock = 0u64;
        for (step, op) in ops {
            clock += step;
            let at = clock;
            match op {
                Op::Reserve(k) => {
                    let live: Vec<_> = model[k].iter().copied().filter(|t| at - *t < window_ms).collect();
                    let got = rl.reserve_at(&format!("k{k}"), base + Duration::from_millis(at));
                    if live.len() < limit {
                        let hit = got.map_err(|w| format!("refused with {w:?}")).unwrap();
                        model[k] = live;
                        model[k].push(at);
                        held[k].push((at, hit));
                    } else {
                        let wait = got.unwrap_err();
                        prop_assert_eq!(wait, Duration::from_millis(window_ms - (at - live[0])));
                        prop_assert!(wait > Duration::ZERO && wait <= window);
                        model[k] = live;
                    }
                }
                Op::Release(k) => {
                    if let Some((t, hit)) = held[k].pop() {
                        rl.release(&format!("k{k}"), hit);
                        if let Some(i) = model[k].iter().position(|m| *m == t) {
                            model[k].remove(i);
                        }
                    }
                }
                Op::Clear(k) => {
                    rl.clear(&format!("k{k}"));
                    model[k].clear();
                    held[k].clear();
                }
                Op::Sweep => rl.sweep(),
            }
        }
    }

    #[test]
    fn email_keys_are_bounded_trimmed_and_case_blind(email in "\\PC{0,600}") {
        let key = email_key(&email);
        prop_assert!(key.len() <= MAX_EMAIL_LEN);
        prop_assert_eq!(email_key(&format!(" {email}\t")), key.clone());
        prop_assert_eq!(email_key(&email.to_ascii_uppercase()), email_key(&email.to_ascii_lowercase()));
    }

    #[test]
    fn ipv6_addresses_share_a_key_exactly_within_a_64(a in any::<u128>(), b in any::<u128>()) {
        let (a, b) = (Ipv6Addr::from(a), Ipv6Addr::from(b));
        // Addresses mapped from IPv4 are keyed as that IPv4 address: see below.
        prop_assume!(a.to_ipv4_mapped().is_none() && b.to_ipv4_mapped().is_none());
        let same_64 = a.segments()[..4] == b.segments()[..4];
        prop_assert_eq!(rate_key(IpAddr::V6(a)) == rate_key(IpAddr::V6(b)), same_64);
    }

    #[test]
    #[ignore = "F-rate-mapped: IPv4 clients seen as ::ffff:a.b.c.d share one /64 key"]
    fn mapped_ipv4_clients_do_not_share_a_key(a in any::<u32>(), b in any::<u32>()) {
        prop_assume!(a != b);
        let (a, b) = (Ipv4Addr::from(a), Ipv4Addr::from(b));
        prop_assert_ne!(
            rate_key(IpAddr::V6(a.to_ipv6_mapped())),
            rate_key(IpAddr::V6(b.to_ipv6_mapped()))
        );
    }

    #[test]
    fn the_client_is_the_peer_or_an_entry_from_the_end(
        lines in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..40), 0..4),
        hops in 0usize..6,
    ) {
        let peer: IpAddr = "10.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        for line in &lines {
            if let Ok(v) = HeaderValue::from_bytes(line) {
                headers.append("x-forwarded-for", v);
            }
        }
        let got = client_ip(peer, &headers, hops);
        if hops == 0 {
            prop_assert_eq!(got, peer);
        } else if got != peer {
            // It must be a whole entry that parses, counted from the end.
            let entries: Vec<&[u8]> = headers
                .get_all("x-forwarded-for")
                .iter()
                .rev()
                .flat_map(|l| l.as_bytes().rsplit(|b| *b == b','))
                .collect();
            let entry = std::str::from_utf8(entries[hops - 1]).unwrap().trim();
            prop_assert_eq!(entry.parse::<IpAddr>().unwrap(), got);
        }
    }

    #[test]
    fn retry_messages_say_at_least_a_minute(secs in any::<u64>()) {
        let text = retry_message(Duration::from_secs(secs));
        prop_assert!(text.starts_with("Too many attempts. Try again in "));
        prop_assert!(!text.contains(" 0 "), "{text}");
    }
}
