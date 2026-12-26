//! The group aggregate's permissions and the overlay token's rules under
//! random sequences of operations by owners, members and strangers. Run
//! longer with
//! `PROPTEST_CASES=200000 cargo test -p poe-queue-domain --release --test fuzz_group`.

use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::error::GroupError;
use poe_queue_domain::group::overlay::{
    OverlayDepth, OverlayLayout, OverlaySettings, OverlayToken, OverlayTokenHash,
};
use poe_queue_domain::group::value::{Role, Visibility};
use poe_queue_domain::league::League;
use poe_queue_domain::user::value::UserId;
use proptest::prelude::*;

/// Who is acting: the owner, two members (one joins later) or a stranger.
#[derive(Debug, Clone, Copy)]
enum Who {
    Owner,
    A,
    B,
    Stranger,
}

#[derive(Debug, Clone)]
enum Op {
    Join(Who),
    Leave(Who),
    Kick(Who, Who),
    Visibility(Who, bool),
    League(Who, bool),
    Invite(Who),
    Issue(Who, bool),
    Disable(Who),
    Settings(Who, u8, bool, bool),
    Delete(Who),
}

fn who() -> impl Strategy<Value = Who> {
    prop_oneof![
        Just(Who::Owner),
        Just(Who::A),
        Just(Who::B),
        Just(Who::Stranger)
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => who().prop_map(Op::Join),
        1 => who().prop_map(Op::Leave),
        2 => (who(), who()).prop_map(|(a, b)| Op::Kick(a, b)),
        1 => (who(), any::<bool>()).prop_map(|(a, p)| Op::Visibility(a, p)),
        1 => (who(), any::<bool>()).prop_map(|(a, h)| Op::League(a, h)),
        1 => who().prop_map(Op::Invite),
        3 => (who(), any::<bool>()).prop_map(|(a, r)| Op::Issue(a, r)),
        2 => who().prop_map(Op::Disable),
        3 => (who(), 1..=10u8, any::<bool>(), any::<bool>()).prop_map(|(a, d, v, p)| Op::Settings(a, d, v, p)),
        1 => who().prop_map(Op::Delete),
    ]
}

type Snapshot = (
    String,
    String,
    String,
    Visibility,
    Vec<(String, Role)>,
    OverlaySettings,
    Option<OverlayTokenHash>,
);

fn snapshot(g: &Group) -> Snapshot {
    (
        g.name().to_string(),
        g.invite_code().to_string(),
        g.league().as_str().to_string(),
        *g.visibility(),
        g.members()
            .iter()
            .map(|m| (m.user_id().as_uuid().to_string(), *m.role()))
            .collect(),
        *g.overlay_settings(),
        g.overlay_token_hash().cloned(),
    )
}

proptest! {
    #[test]
    fn only_the_owner_manages_and_nothing_else_moves(ops in prop::collection::vec(op(), 1..60)) {
        let ids = [UserId::new(), UserId::new(), UserId::new(), UserId::new()];
        let id = |w: Who| &ids[w as usize];
        let mut g = Group::create("Raiders", ids[0].clone(), League::standard()).unwrap();
        // The link that should be live now: made by the last issue, gone after a disable.
        let mut live: Option<OverlayToken> = None;
        for op in ops {
            // The use case deletes a group once it is empty.
            if g.is_empty() {
                break;
            }
            let before = snapshot(&g);
            // `Err(GroupError)` is expected, from anyone, for what they may not do.
            let (actor, result): (Who, Result<(), GroupError>) = match op.clone() {
                Op::Join(a) => (a, g.join(id(a).clone())),
                Op::Leave(a) => (a, g.leave(id(a))),
                Op::Kick(a, b) => (a, g.kick(id(a), id(b))),
                Op::Visibility(a, p) => (a, g.set_visibility(id(a), if p { Visibility::Public } else { Visibility::Private }).map(|_| ())),
                Op::League(a, h) => (a, g.set_league(id(a), League::new(if h { "Hardcore" } else { "Standard" }).unwrap()).map(|_| ())),
                Op::Invite(a) => (a, g.regenerate_invite_code(id(a))),
                Op::Issue(a, replace) => match g.issue_overlay_token(id(a), replace) {
                    Ok(t) => {
                        // Only the hash is kept, and it is this token's.
                        prop_assert_eq!(g.overlay_token_hash(), Some(&t.hash()));
                        let shown = format!("{t:?}");
                        prop_assert!(!shown.contains(t.as_str()));
                        live = Some(t);
                        (a, Ok(()))
                    }
                    Err(e) => (a, Err(e)),
                },
                Op::Disable(a) => (a, g.disable_overlay(id(a)).map(|_| ())),
                Op::Settings(a, d, v, p) => {
                    let s = OverlaySettings {
                        depth: OverlayDepth::new(d).unwrap(),
                        layout: if v { OverlayLayout::Vertical } else { OverlayLayout::Horizontal },
                        show_prices: p,
                    };
                    (a, g.set_overlay_settings(id(a), s).map(|_| ()))
                }
                Op::Delete(a) => (a, g.authorize_delete(id(a))),
            };
            if matches!(op, Op::Disable(_)) && result.is_ok() {
                live = None;
            }
            let after = snapshot(&g);
            let was_owner = before.4.iter().any(|(u, r)| *u == id(actor).as_uuid().to_string() && *r == Role::Owner);
            let owner_only = matches!(op, Op::Kick(..) | Op::Visibility(..) | Op::League(..) | Op::Issue(..) | Op::Disable(_) | Op::Settings(..) | Op::Delete(_) | Op::Invite(_));
            if owner_only && !was_owner {
                prop_assert!(result.is_err(), "{op:?} by a non-owner worked");
                prop_assert_eq!(&before, &after, "{:?} by a non-owner changed the group", op);
            }
            // One owner, always, while there are members; never two.
            let owners = after.4.iter().filter(|(_, r)| *r == Role::Owner).count();
            prop_assert!(owners <= 1, "{owners} owners");
            prop_assert!(after.4.is_empty() || owners == 1, "a group with members and no owner");
            // The overlay's depth stays in range, whatever happened.
            prop_assert!((1..=10).contains(&after.5.depth.get()));
            // Whatever else happened, the stored hash is the live link's, or none.
            let expected = live.as_ref().map(OverlayToken::hash);
            prop_assert_eq!(g.overlay_token_hash(), expected.as_ref());
        }
    }

    /// A link made twice without `replace` is an error, and `replace` retires the old one.
    #[test]
    fn a_link_is_replaced_only_on_purpose(n in 1usize..6) {
        let owner = UserId::new();
        let mut g = Group::create("G", owner.clone(), League::standard()).unwrap();
        prop_assert_eq!(g.issue_overlay_token(&owner, true).unwrap_err(), GroupError::OverlayNotEnabled);
        let mut tokens = vec![g.issue_overlay_token(&owner, false).unwrap()];
        for _ in 0..n {
            prop_assert_eq!(g.issue_overlay_token(&owner, false).unwrap_err(), GroupError::OverlayAlreadyEnabled);
            tokens.push(g.issue_overlay_token(&owner, true).unwrap());
        }
        let live = g.overlay_token_hash().unwrap().clone();
        let matching = tokens.iter().filter(|t| t.hash() == live).count();
        prop_assert_eq!(matching, 1, "exactly the newest link works");
        prop_assert!(tokens.last().unwrap().hash() == live);
        prop_assert!(g.disable_overlay(&owner).unwrap());
        prop_assert!(!g.disable_overlay(&owner).unwrap());
        prop_assert!(tokens.iter().all(|t| Some(&t.hash()) != g.overlay_token_hash()));
    }

    #[test]
    fn hashes_are_stable_lowercase_hex_and_distinct_for_distinct_input(a in any::<String>(), b in any::<String>()) {
        let (ha, hb) = (OverlayTokenHash::of(&a), OverlayTokenHash::of(&b));
        prop_assert_eq!(ha.as_str().len(), 64);
        prop_assert!(ha.as_str().bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
        prop_assert_eq!(ha == hb, a == b);
        prop_assert_eq!(OverlayTokenHash::from_stored(ha.as_str().to_string()), ha);
    }

    #[test]
    fn layouts_parse_only_their_own_names(s in any::<String>()) {
        match s.parse::<OverlayLayout>() {
            Ok(l) => prop_assert_eq!(l.to_string(), s),
            Err(e) => prop_assert!(!e.is_empty()),
        }
    }

    #[test]
    fn depth_accepts_exactly_one_to_ten(d in any::<u8>()) {
        prop_assert_eq!(OverlayDepth::new(d).is_ok(), (1..=10).contains(&d));
    }
}

/// Tokens come from a CSPRNG: no two alike, no pattern in the shape.
#[test]
fn many_tokens_are_distinct_and_have_the_shape_the_route_expects() {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..2000 {
        let t = OverlayToken::generate();
        let s = t.as_str();
        assert_eq!(s.len(), 64);
        assert!(
            s.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
        assert!(seen.insert(s.to_string()), "a token was made twice");
    }
}
