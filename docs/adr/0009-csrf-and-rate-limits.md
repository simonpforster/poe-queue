# ADR 0009: CSRF Protection and Auth Rate Limits

## Status

Accepted

## Context

Every state change is a form POST authenticated by the session cookie, so another site could submit forms on a logged-in user's behalf (cross-site request forgery). The `SameSite=Lax` cookie already blocks most of this, but not from sibling subdomains or older browsers, and it shouldn't be the only defence.

The login and register forms had no limits: anyone could guess passwords as fast as the server hashes them, or create accounts in bulk. Argon2 is deliberately slow, so unlimited attempts also cost CPU.

## Decision

### CSRF: check where the request came from, not tokens

`reject_cross_origin` (`crates/adapter/src/inbound/http/origin.rs`) wraps the whole router. For any method that isn't safe (not GET, HEAD, OPTIONS or TRACE):

1. If `Sec-Fetch-Site` is present (every current browser sends it), only `same-origin` and `none` (the user started the request themselves) pass. `same-site` is refused, so a sibling subdomain can't forge requests either.
2. Otherwise, if `Origin` is present, its host must equal `Host`. `Origin: null` never matches.
3. A request with neither header isn't from a modern browser and passes. Old browsers that send neither still have the `SameSite=Lax` cookie.

A blocked request gets `403` and a warning in the log. This follows the approach of Go 1.25's `CrossOriginProtection`. Compared with synchronizer tokens it needs no hidden fields in forms, no extra header from fixi or the drag-and-drop `fetch`, and no server state, and it works the same with or without JavaScript.

GET handlers never change state, which this relies on. The WebSocket handshake is a GET and keeps its own `Origin` check (ADR 0008).

### Rate limits on login and register

`crates/adapter/src/inbound/http/rate_limit.rs` holds sliding-window limiters in memory:

| Limit | Allowance | Counts |
|-------|-----------|--------|
| Login, per client address | 20 per 15 minutes | failed logins |
| Login, per email (case-insensitive) | 10 per 15 minutes | failed logins |
| Register, per client address | 10 per hour (`REGISTER_LIMIT`) | every attempt |

- An attempt is counted before the password is hashed, in the same step as the check, so parallel guesses can't share one allowance.
- Only failed logins stay counted: the hit is taken back when the login succeeds or fails on our side. A client that hangs up before the answer still counts. A successful login clears that email's count.
- Emails are normalised as for the account lookup, and cut to 254 bytes (at a character boundary), before they become limiter keys. IPv6 addresses are limited by their /64 prefix, as one host usually holds a whole /64.
- An unknown email costs a password hash too, so response times don't reveal which emails have accounts.
- Once limited, every attempt is refused (including a correct password) until the window frees up, so a limited attacker learns nothing from the response. The response is `429` with `Retry-After` and the form with "Too many attempts. Try again in N minutes."
- The per-address limit is generous because players may share an address (NAT, a LAN party). The per-email limit stops one account being guessed from many addresses. It also lets anyone who knows an email lock that account out for as long as they keep failing logins, one window after another, on purpose. That is the current trade-off; it is not mitigated yet.
- A background job forgets expired entries every 5 minutes.
- Hashing runs on at most one slot per core. A request that waits more than 5 seconds for a slot is answered `503` "busy, try again" instead of queueing without bound, and its login attempt isn't counted.

### Client address

By default the client is the TCP peer. Behind reverse proxies, set `TRUSTED_PROXY_HOPS` to the number of proxies that append to `X-Forwarded-For`. The client is then that many entries from the end, and anything before it (which the client can forge) is ignored. Repeated `X-Forwarded-For` lines count as one list, in order, since a proxy may add its own line instead of extending the client's. A missing or malformed header falls back to the peer.

## Consequences

- No CSRF tokens to thread through templates; new forms are protected automatically
- Limits reset on restart and assume one server process, like the queue lock (ADR 0007) and the broadcaster (ADR 0008)
- A wrong `TRUSTED_PROXY_HOPS` either lumps every user under the proxy's address (too low) or lets clients choose their own address (too high)
