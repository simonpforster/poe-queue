//! Reading the trade site's rate-limit headers.

use std::time::Duration;

use reqwest::header::HeaderMap;

/// The longest pause taken from a response's headers, whatever they say.
pub(super) const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// How long to pause an endpoint, from its rate-limit headers: e.g. rules
/// `Ip`, limits `5:10:60,15:60:300` (max hits : window secs : penalty) and
/// state `5:10:0,7:60:0` (hits : window : secs restricted). A full window
/// pauses until it ends; a restriction until it's lifted.
pub(super) fn wait_for_limits(headers: &HeaderMap) -> Option<Duration> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let triples = |s: &str| -> Vec<[u64; 3]> {
        s.split(',')
            .filter_map(|t| {
                let mut parts = t.trim().split(':').map(|n| n.parse::<u64>().ok());
                Some([parts.next()??, parts.next()??, parts.next()??])
            })
            .collect()
    };
    let mut wait = 0;
    for rule in header("x-rate-limit-rules")?.split(',') {
        let rule = rule.trim().to_ascii_lowercase();
        let limits = triples(header(&format!("x-rate-limit-{rule}")).unwrap_or(""));
        let states = triples(header(&format!("x-rate-limit-{rule}-state")).unwrap_or(""));
        for ([max, window, _], [hits, _, restricted]) in limits.into_iter().zip(states) {
            if restricted > 0 {
                wait = wait.max(restricted);
            } else if hits >= max {
                wait = wait.max(window);
            }
        }
    }
    (wait > 0).then(|| Duration::from_secs(wait).min(MAX_WAIT))
}

pub(super) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
        .map(|secs| Duration::from_secs(secs).min(MAX_WAIT))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn full_windows_and_restrictions_pause_requests() {
        let rules = ("x-rate-limit-rules", "Ip");
        let limits = ("x-rate-limit-ip", "5:10:60,15:60:300,30:300:1800");
        let ok = headers(&[
            rules,
            limits,
            ("x-rate-limit-ip-state", "1:10:0,4:60:0,4:300:0"),
        ]);
        assert_eq!(wait_for_limits(&ok), None);
        let full = headers(&[
            rules,
            limits,
            ("x-rate-limit-ip-state", "5:10:0,15:60:0,15:300:0"),
        ]);
        assert_eq!(
            wait_for_limits(&full),
            Some(Duration::from_secs(60)),
            "the longest full window"
        );
        let locked = headers(&[
            rules,
            limits,
            ("x-rate-limit-ip-state", "6:10:60,6:60:0,6:300:0"),
        ]);
        assert_eq!(wait_for_limits(&locked), Some(Duration::from_secs(60)));
        assert_eq!(wait_for_limits(&HeaderMap::new()), None);
        assert_eq!(
            retry_after(&headers(&[("retry-after", "42")])),
            Some(Duration::from_secs(42))
        );
    }

    #[test]
    fn huge_waits_are_capped() {
        let max = u64::MAX.to_string();
        assert_eq!(
            retry_after(&headers(&[("retry-after", &max)])),
            Some(MAX_WAIT)
        );
        let restricted = headers(&[
            ("x-rate-limit-rules", "Ip"),
            ("x-rate-limit-ip", "5:10:60"),
            ("x-rate-limit-ip-state", &format!("6:10:{max}")),
        ]);
        assert_eq!(wait_for_limits(&restricted), Some(MAX_WAIT));
    }
}
