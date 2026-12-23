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
                Op::Sweep => {
                    rl.sweep_at(base + Duration::from_millis(at));
                    // Exactly the keys with a hit still in the window stay.
                    let live = model.iter().filter(|m| m.iter().any(|t| at - *t < window_ms)).count();
                    prop_assert_eq!(rl.hits.lock().unwrap().len(), live);
                }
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

    /// One bit apart: the same key exactly when the bit is in the host half.
    #[test]
    fn ipv6_addresses_share_a_key_exactly_within_a_64(a in any::<u128>(), bit in 0u32..128, noise in any::<u64>()) {
        let first = Ipv6Addr::from(a);
        let flipped = Ipv6Addr::from(a ^ (1u128 << bit));
        // The host half may differ wholesale and still share the key.
        let rehosted = Ipv6Addr::from((a & !u128::from(u64::MAX)) | u128::from(noise));
        prop_assume!(first.to_ipv4_mapped().is_none() && flipped.to_ipv4_mapped().is_none());
        prop_assume!(rehosted.to_ipv4_mapped().is_none());
        let key = |ip: Ipv6Addr| rate_key(IpAddr::V6(ip));
        prop_assert_eq!(key(first) == key(flipped), bit < 64);
        prop_assert_eq!(key(first), key(rehosted));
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
        lines in prop::collection::vec(prop::collection::vec(entry(), 0..5), 0..4),
        spaced in any::<bool>(),
        hops in 0usize..8,
    ) {
        let peer: IpAddr = "10.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        let glue: &[u8] = if spaced { b", " } else { b"," };
        for line in &lines {
            let bytes = line.iter().map(Entry::bytes).collect::<Vec<_>>().join(glue);
            headers.append("x-forwarded-for", HeaderValue::from_bytes(&bytes).unwrap());
        }
        // Counted from the end across every line, as the proxies appended them.
        // An empty line still holds one entry, an empty one.
        let blank = Entry::Junk(Vec::new());
        let from_end: Vec<&Entry> = lines
            .iter()
            .rev()
            .flat_map(|l| if l.is_empty() { vec![&blank] } else { l.iter().rev().collect() })
            .collect();
        let want = match hops.checked_sub(1).and_then(|n| from_end.get(n)) {
            Some(Entry::Ip(ip)) => *ip,
            _ => peer,
        };
        prop_assert_eq!(client_ip(peer, &headers, hops), want);
    }

    #[test]
    fn retry_messages_say_at_least_a_minute(secs in any::<u64>()) {
        let text = retry_message(Duration::from_secs(secs));
        prop_assert!(text.starts_with("Too many attempts. Try again in "));
        prop_assert!(!text.contains(" 0 "), "{text}");
    }
}

/// One `X-Forwarded-For` entry: an address, or whatever a client might send.
#[derive(Debug, Clone)]
enum Entry {
    Ip(IpAddr),
    Junk(Vec<u8>),
}

impl Entry {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Ip(ip) => format!(" {ip}\t").into_bytes(),
            Self::Junk(b) => b.clone(),
        }
    }
}

fn entry() -> impl Strategy<Value = Entry> {
    prop_oneof![
        3 => any::<u32>().prop_map(|n| Entry::Ip(IpAddr::V4(Ipv4Addr::from(n)))),
        2 => any::<u128>().prop_map(|n| Entry::Ip(IpAddr::V6(Ipv6Addr::from(n)))),
        // Printable and high bytes, never a comma, and never an address.
        2 => prop::collection::vec(
                prop_oneof![0x20u8..0x2c, 0x2du8..0x7f, 0x80u8..=0xff], 0..12)
            .prop_filter("not an address", |b| {
                std::str::from_utf8(b).ok().and_then(|s| s.trim().parse::<IpAddr>().ok()).is_none()
            })
            .prop_map(Entry::Junk),
    ]
}
