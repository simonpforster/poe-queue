use super::*;
use poe_queue_domain::crafting::gem::GemKind;

#[tokio::test]
async fn board_shows_entries_with_prices_and_totals() {
    let f = fixture().await;
    f.uc.add(
        &f.owner,
        &f.group,
        new_entry(Some(f.hh.clone()), None, Destination::Queue),
    )
    .await
    .unwrap();
    f.uc.add(
        &f.owner,
        &f.group,
        new_entry(None, Some("Doom Visor"), Destination::Queue),
    )
    .await
    .unwrap();
    f.uc.add(
        &f.owner,
        &f.group,
        new_entry(None, Some("Maybe"), Destination::Staging),
    )
    .await
    .unwrap();

    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    assert!(board.can_modify);
    assert_eq!(board.queued_unpriced, 1);

    let actions: Vec<_> = f.audit.entries().iter().map(|a| *a.action()).collect();
    assert_eq!(
        actions,
        [
            AuditAction::ItemAddedToQueue,
            AuditAction::ItemAddedToQueue,
            AuditAction::ItemAddedToStaging
        ]
    );
}

/// Records what it was asked and answers with an empty comparison.
#[derive(Default)]
struct AskedCraft(StdMutex<Vec<String>>);
#[async_trait]
impl CompareGemCraft for AskedCraft {
    async fn compare(
        &self,
        _: &League,
        _: &GemTarget,
        _: TradeLookup,
    ) -> Result<GemCraftView, crate::port::inbound::crafting::CraftServiceError> {
        unreachable!("boards compare in batches")
    }
    async fn compare_cached(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemCraftView>, crate::port::inbound::crafting::CraftServiceError>
    {
        let mut asked = self.0.lock().unwrap();
        Ok(targets
            .iter()
            .map(|t| {
                asked.push(t.name().to_string());
                let view = GemCraftView {
                    league: league.clone(),
                    target: t.clone(),
                    kind: Some(GemKind::default()),
                    craft_problem: None,
                    recipe: poe_queue_domain::crafting::gem::CorruptionRecipe::LEVEL_21,
                    inputs: vec![],
                    estimate: None,
                    divine_rate: None,
                    buy: None,
                    search_url: None,
                    icon: None,
                    problem: None,
                    verdict: None,
                };
                (t.key(), view)
            })
            .collect())
    }
}

#[tokio::test]
async fn gem_entries_compare_craft_and_buy_from_cache() {
    let craft = Arc::new(AskedCraft::default());
    let f = fixture_with(Some(craft.clone())).await;
    for (name, dest) in [
        ("Spark 21/20", Destination::Queue),
        ("Herald of Ice 21/20", Destination::Staging),
        ("Doom Visor", Destination::Queue),
        ("Arc 21/20", Destination::Queue),
    ] {
        f.uc.add(&f.owner, &f.group, new_entry(None, Some(name), dest))
            .await
            .unwrap();
    }
    let arc =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap()
            .queued[2]
            .id
            .clone();
    f.uc.mark_purchased(&f.owner, &f.group, &arc).await.unwrap();
    craft.0.lock().unwrap().clear();

    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    let mut asked = craft.0.lock().unwrap().clone();
    asked.sort();
    assert_eq!(
        asked,
        ["Arc", "Herald of Ice", "Spark"],
        "every 21/20 gem entry, purchased too, once, and never a trade search"
    );
    assert!(board.queued[0].gem_craft.is_some());
    assert!(board.queued[1].gem_craft.is_none(), "not a 21/20 gem");
    assert!(board.staged[0].gem_craft.is_some());
    assert!(board.purchased[0].gem_craft.is_some());
}

/// Spark has listings, Arc only a craft estimate, Frost Bomb neither.
struct PricedCraft;
#[async_trait]
impl CompareGemCraft for PricedCraft {
    async fn compare(
        &self,
        _: &League,
        _: &GemTarget,
        _: TradeLookup,
    ) -> Result<GemCraftView, crate::port::inbound::crafting::CraftServiceError> {
        unreachable!("boards compare in batches")
    }
    async fn compare_cached(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemCraftView>, crate::port::inbound::crafting::CraftServiceError>
    {
        Ok(targets
            .iter()
            .map(|t| (t.key(), Self::view(league, t)))
            .collect())
    }
}
impl PricedCraft {
    fn view(league: &League, target: &GemTarget) -> GemCraftView {
        let estimate = poe_queue_domain::crafting::odds::CraftEstimate {
            attempt_cost: 1.0,
            expected_attempts: 8.0,
            expected_cost: 90.0,
            unlucky_attempts: 18,
            unlucky_cost: 190.0,
        };
        let name = target.name();
        GemCraftView {
            league: league.clone(),
            target: target.clone(),
            kind: Some(GemKind::default()),
            craft_problem: None,
            recipe: poe_queue_domain::crafting::gem::CorruptionRecipe::LEVEL_21,
            inputs: vec![],
            estimate: (name != "Frost Bomb").then_some(estimate),
            divine_rate: Some(300.0),
            buy: (name == "Spark").then(|| crate::port::inbound::crafting::BuyPrice {
                exalted: 150.0,
                divine: Some(0.5),
                listings: 5,
                fetched_at: poe_queue_domain::time::now(),
            }),
            search_url: None,
            icon: ItemIcon::parse(&format!("https://web.poecdn.com/gem/{name}.png")),
            problem: None,
            verdict: None,
        }
    }
}

#[tokio::test]
async fn gems_are_valued_at_market_price_then_craft_cost() {
    let f = fixture_with(Some(Arc::new(PricedCraft))).await;
    for name in ["Spark 21/20", "Arc 21/20", "Frost Bomb 21/20"] {
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some(name), Destination::Queue),
        )
        .await
        .unwrap();
    }
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    let values: Vec<_> = board.queued.iter().map(|e| e.value).collect();
    assert_eq!(
        values,
        [
            Some(EntryValue {
                exalted: 150.0,
                divine: Some(0.5),
                source: crate::port::inbound::queue::ValueSource::Market,
            }),
            Some(EntryValue {
                exalted: 90.0,
                divine: Some(0.3),
                source: crate::port::inbound::queue::ValueSource::Craft,
            }),
            None,
        ],
        "market first, then the craft estimate"
    );
    assert_eq!(board.queued_total_exalted, 240.0);
    assert_eq!(board.queued_unpriced, 1);
}

/// Links ending in `/priced` are worth 600 exalted; others have no
/// listings. Records the links it was asked about.
#[derive(Default)]
struct FakeLinks(StdMutex<Vec<String>>);
#[async_trait]
impl PriceTradeLinks for FakeLinks {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, crate::port::inbound::trade_link::TradeLinkServiceError> {
        use crate::port::inbound::trade_link::TradeLinkProblem;
        self.0
            .lock()
            .unwrap()
            .extend(links.iter().map(ToString::to_string));
        Ok(links
            .iter()
            .map(|link| {
                let priced = link.ends_with("/priced");
                TradeLinkPrice {
                    league: Some(League::standard()),
                    exalted: priced.then_some(600.0),
                    listings: if priced { 9 } else { 0 },
                    fetched_at: None,
                    category: None,
                    icon: None,
                    unique_name: None,
                    problem: (!priced).then_some(TradeLinkProblem::NoListings),
                }
            })
            .collect())
    }
}

#[tokio::test]
async fn trade_links_come_first_then_catalogue_then_gem_prices() {
    use crate::port::inbound::queue::ValueSource;
    let links = Arc::new(FakeLinks::default());
    let f = fixture_full(Some(Arc::new(PricedCraft)), Some(links.clone())).await;
    let link = |id: &str| {
        Some(format!(
            "https://www.pathofexile.com/trade2/search/poe2/Standard/{id}"
        ))
    };
    let entries = [
        (Some(f.hh.clone()), None, link("priced")),
        (Some(f.hh.clone()), None, link("empty")),
        (None, Some("Spark 21/20"), link("priced")),
        (None, Some("Arc 21/20"), None),
        (None, Some("Doom Visor"), link("empty")),
        (None, Some("Bought"), link("priced")),
    ];
    for (item, name, trade_link) in entries {
        let mut e = new_entry(item, name, Destination::Queue);
        e.trade_link = trade_link;
        f.uc.add(&f.owner, &f.group, e).await.unwrap();
    }
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    let bought = board.queued[5].id.clone();
    f.uc.mark_purchased(&f.owner, &f.group, &bought)
        .await
        .unwrap();
    links.0.lock().unwrap().clear();

    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    let asked = links.0.lock().unwrap().len();
    assert_eq!(asked, 5, "every entry with a link, purchased too");
    let values: Vec<_> = board
        .queued
        .iter()
        .map(|e| e.value.map(|v| (v.exalted, v.source)))
        .collect();
    assert_eq!(
        values,
        [
            Some((600.0, ValueSource::TradeLink)),
            Some((120_000.0, ValueSource::Catalogue)),
            Some((600.0, ValueSource::TradeLink)),
            Some((90.0, ValueSource::Craft)),
            None,
        ],
        "a priced link beats the catalogue and gem prices; an unpriced one falls back"
    );
    assert_eq!(board.queued[0].value.unwrap().divine, Some(2.0));
    assert!(
        board.queued[4]
            .trade_price
            .as_ref()
            .unwrap()
            .problem
            .is_some()
    );
    assert_eq!(
        board.purchased[0].value.map(|v| (v.exalted, v.source)),
        Some((600.0, ValueSource::TradeLink)),
        "a purchased entry keeps its link's price"
    );
    assert_eq!(board.queued_total_exalted, 121_290.0);

    let icons: Vec<_> = board.queued.iter().map(|e| e.icon_url.as_str()).collect();
    let catalogue = "https://catalogue.test/unique/hh.png";
    assert_eq!(
        icons,
        [
            catalogue,
            catalogue,
            "https://web.poecdn.com/gem/Spark.png",
            "https://web.poecdn.com/gem/Arc.png",
            "",
        ],
        "the catalogue's image first, then the gem's; a link gives none of its own"
    );
    assert_eq!(board.queued_unpriced, 1);
}

use crate::port::inbound::trade_link::{PriceTradeLinks, TradeLinkPrice, TradeLinkServiceError};
use crate::testing::{Calls, MemGemKinds};

/// Prices every link at 50 exalted, counting its calls.
#[derive(Default)]
struct FixedLinks {
    calls: Calls,
}

#[async_trait]
impl PriceTradeLinks for FixedLinks {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        self.calls.hit();
        Ok(links
            .iter()
            .map(|_| TradeLinkPrice {
                league: None,
                exalted: Some(50.0),
                listings: 5,
                fetched_at: None,
                category: None,
                icon: None,
                unique_name: None,
                problem: None,
            })
            .collect())
    }
}

async fn seed_board(
    uc: &QueueUseCase,
    gem_kinds: &MemGemKinds,
    owner: &UserId,
    group_id: &GroupId,
    n: usize,
) {
    for i in 0..n {
        let name = format!("Gem{i}");
        let target = GemTarget::new(&name).unwrap();
        gem_kinds
            .kinds
            .lock()
            .unwrap()
            .insert(target.key(), GemKind::Skill);
        let link = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{i}");
        let gem = new_entry(None, Some(&format!("{name} 21/20")), Destination::Queue);
        uc.add(owner, group_id, gem).await.unwrap();
        let mut linked = new_entry(None, Some(&format!("Linked{i}")), Destination::Queue);
        linked.trade_link = Some(link);
        uc.add(owner, group_id, linked).await.unwrap();
        let bought = new_entry(None, Some(&format!("Gem{i} 21/20")), Destination::Queue);
        let id = uc.add(owner, group_id, bought).await.unwrap();
        uc.mark_purchased(owner, group_id, &id).await.unwrap();
    }
}

/// Repository calls to render a board with `n` priced 21/20 gems, `n`
/// priced trade links and `n` purchased gems.
async fn board_calls(n: usize) -> usize {
    use crate::usecase::crafting::gem::GemCraftUseCase;

    let league = League::standard();
    let owner = UserId::new();
    let group = Group::create("G", owner.clone(), league.clone()).unwrap();
    let groups = Arc::new(MemGroups::default());
    groups.create(&group).await.unwrap();
    let items = Arc::new(MemItems::default());
    let catalogue: Vec<PoeItem> = [
        ("divine", 300.0),
        ("gcp", 3.0),
        ("perfect-jewellers-orb", 150.0),
        ("vaal", 5.0),
        ("uncut-skill-gem-18", 1.0),
        ("uncut-skill-gem-20", 900.0),
        ("uncut-spirit-gem-18", 10.0),
        ("uncut-spirit-gem-20", 900.0),
    ]
    .iter()
    .map(|(api, ex)| priced(api, api, *ex))
    .collect();
    items.upsert_catalogue(&league, &catalogue).await.unwrap();
    let queues = Arc::new(MemQueues::default());
    let users = Arc::new(MemDisplayNames::default());
    let gem_kinds = Arc::new(MemGemKinds::default());
    let links = Arc::new(FixedLinks::default());
    let events = Arc::new(RecordedEvents::default());
    let craft = GemCraftUseCase::new(items.clone(), gem_kinds.clone(), None);
    let uc = QueueUseCase::new(
        groups.clone(),
        queues.clone(),
        items.clone(),
        users.clone(),
        Arc::new(MemAudit::default()),
        events,
        Duration::minutes(60),
    )
    .with_gem_craft(Arc::new(craft))
    .with_trade_links(links.clone());

    seed_board(&uc, &gem_kinds, &owner, group.id(), n).await;
    let before = [
        &groups.calls,
        &items.calls,
        &queues.calls,
        &users.calls,
        &gem_kinds.calls,
        &links.calls,
    ]
    .map(Calls::count)
    .iter()
    .sum::<usize>();
    let board = uc
        .board(group.id(), Some(&owner), PurchasedShown::Latest(5))
        .await
        .unwrap();
    assert!(!board.queued.is_empty());
    let after = [
        &groups.calls,
        &items.calls,
        &queues.calls,
        &users.calls,
        &gem_kinds.calls,
        &links.calls,
    ]
    .map(Calls::count)
    .iter()
    .sum::<usize>();
    after - before
}

#[tokio::test]
async fn rendering_a_board_costs_the_same_however_many_entries_it_has() {
    let (few, many) = (board_calls(1).await, board_calls(10).await);
    eprintln!("board render repository calls: 1 -> {few}, 10 -> {many}");
    assert_eq!(few, many);
}

#[tokio::test]
async fn overlay_entries_are_the_first_queued_in_order_priced_in_divine() {
    let f = fixture().await;
    let add = |item, name, dest| {
        let entry = new_entry(item, name, dest);
        f.uc.add(&f.owner, &f.group, entry)
    };
    add(Some(f.hh.clone()), None, Destination::Queue)
        .await
        .unwrap();
    add(None, Some("Doom Visor"), Destination::Queue)
        .await
        .unwrap();
    add(None, Some("Third"), Destination::Queue).await.unwrap();
    add(None, Some("Maybe"), Destination::Staging)
        .await
        .unwrap();
    let bought = add(None, Some("Bought"), Destination::Queue).await.unwrap();
    f.uc.mark_purchased(&f.owner, &f.group, &bought)
        .await
        .unwrap();

    let league = League::standard();
    let all = f.uc.overlay_entries(&f.group, &league, 10).await.unwrap();
    let names: Vec<_> = all.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Headhunter", "Doom Visor", "Third"]);
    assert_eq!(
        all[0].divine,
        Some(400.0),
        "120000 exalted at 300 per divine"
    );
    assert_eq!(all[1].divine, None, "a custom entry has no price");

    let two = f.uc.overlay_entries(&f.group, &league, 2).await.unwrap();
    assert_eq!(two.len(), 2);
    assert!(all.iter().all(|e| !e.estimated));
    let none = f.uc.overlay_entries(&f.group, &league, 0).await.unwrap();
    assert_eq!(none, []);
}
