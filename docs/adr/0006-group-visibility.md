# ADR 0006: Public/Private Group Visibility

## Status

Accepted

## Context

Some users want to share their purchase queue publicly (e.g., for stream viewers, guild members, or community coordination). Others want private groups only accessible to invited members.

## Decision

Add a `Visibility` enum to the Group aggregate with two variants:

- **Private** (default): Only authenticated members can view the group queue, staging area, and audit log. Requires invite code to join.
- **Public**: Anyone (including unauthenticated users) can view the group queue, staging area, and audit log in read-only mode. Only authenticated members can modify the queue. Still requires invite code to become a member with write access.

### Rules

- Only the group owner can change visibility
- Changing visibility is logged in the audit log
- Public groups are viewable at `/groups/:id` without authentication
- Public groups do not expose the invite code to non-members
- WebSocket connections for real-time updates on public groups do not require authentication (read-only broadcast)

## Consequences

- Public groups enable community use cases (streamers, guilds)
- The auth middleware must distinguish between "can view" (public or member) and "can modify" (member only)
- Public groups increase server load from unauthenticated traffic — may need rate limiting per IP later
