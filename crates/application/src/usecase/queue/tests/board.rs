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
    let names: Vec<_> = board
        .queued
        .iter()
        .map(|e| e.display_name.as_str())
        .collect();
    assert_eq!(names, ["Headhunter", "Doom Visor"]);
    assert_eq!(
        board.queued[0].item.as_ref().unwrap().price_divine,
        Some(400.0)
    );
    assert_eq!(board.queued[1].added_by_name, display_name_of(&f.owner));
    assert_eq!(board.staged[0].display_name, "Maybe");
    assert_eq!(board.queued_total_exalted, 120_000.0);
    assert_eq!(board.queued_total_divine, Some(400.0));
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
                    kind: GemKind::default(),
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
            kind: GemKind::default(),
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
                    icon: priced
                        .then(|| ItemIcon::parse("https://web.poecdn.com/link/item.png"))
                        .flatten(),
                    category: None,
                    unique_name: priced.then(|| "Headhunter".to_string()),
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
    assert_eq!(
        board.purchased[0].icon_url,
        "https://web.poecdn.com/link/item.png"
    );
    assert_eq!(board.queued_total_exalted, 121_290.0);

    let icons: Vec<_> = board.queued.iter().map(|e| e.icon_url.as_str()).collect();
    let catalogue = "https://catalogue.test/unique/hh.png";
    assert_eq!(
        icons,
        [
            catalogue,
            catalogue,
            "https://web.poecdn.com/link/item.png",
            "https://web.poecdn.com/gem/Arc.png",
            "",
        ],
        "the catalogue's image first, then the trade link's, then the gem's"
    );
    let names: Vec<_> = board
        .queued
        .iter()
        .map(|e| e.listed_name.as_deref())
        .collect();
    assert_eq!(
        names,
        [None, None, Some("Headhunter"), None, None],
        "listed names only for custom entries"
    );
    assert_eq!(board.queued_unpriced, 1);
}

/// Never searches: boards read cached prices only.
struct NoTrade;
#[async_trait]
impl crate::port::outbound::trade::TradeSearch for NoTrade {
    async fn gem_listings(
        &self,
        _: &League,
        _: &GemTarget,
        _: crate::port::outbound::trade::TradePriority,
    ) -> Result<crate::port::outbound::trade::GemListings, crate::port::outbound::trade::TradeError>
    {
        unreachable!("boards don't search")
    }
    async fn link_listings(
        &self,
        _: &poe_queue_domain::trade::TradeSearchLink,
        _: crate::port::outbound::trade::TradePriority,
    ) -> Result<
        crate::port::outbound::trade::SearchListings,
        crate::port::outbound::trade::TradeError,
    > {
        unreachable!("boards don't search")
    }
    fn link_category(&self, _: &poe_queue_domain::trade::TradeSearchLink) -> Option<ItemCategory> {
        None
    }
}

use crate::testing::{MemGemPrices, MemLinkPrices, MemPriceHistory};
use crate::usecase::trade_link::RefreshPolicy;

async fn seed_board(
    uc: &QueueUseCase,
    gem_prices: &MemGemPrices,
    link_prices: &MemLinkPrices,
    owner: &UserId,
    group_id: &GroupId,
    league: &League,
    n: usize,
) {
    use crate::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
    use crate::port::outbound::trade_link_price_repo::{
        LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
    };
    use poe_queue_domain::trade::TradeSearchLink;

    for i in 0..n {
        let name = format!("Gem{i}");
        let target = GemTarget::new(&name).unwrap();
        gem_prices
            .save(&GemPriceRecord {
                league: league.clone(),
                target: target.clone(),
                known: true,
                kind: None,
                price_exalted: Some(100.0),
                listings: 3,
                search_url: String::new(),
                icon: None,
                fetched_at: poe_queue_domain::time::now(),
            })
            .await
            .unwrap();
        let link = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{i}");
        link_prices
            .save(&TradeLinkPriceRecord {
                link: TradeSearchLink::parse(&link).unwrap(),
                outcome: LinkSearchOutcome::Priced,
                price_exalted: Some(50.0),
                listings: 5,
                icon: None,
                unique_name: None,
                fetched_at: poe_queue_domain::time::now(),
            })
            .await
            .unwrap();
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
    use crate::testing::{MemGemPrices, MemLinkPrices};
    use crate::usecase::crafting::gem::GemCraftUseCase;
    use crate::usecase::trade_link::TradeLinkPriceUseCase;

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
    let gem_prices = Arc::new(MemGemPrices::default());
    let link_prices = Arc::new(MemLinkPrices::default());
    let events = Arc::new(RecordedEvents::default());
    let craft = GemCraftUseCase::new(
        items.clone(),
        gem_prices.clone(),
        Arc::new(NoTrade),
        queues.clone(),
        events.clone(),
        Duration::minutes(15),
        100,
    );
    let links = TradeLinkPriceUseCase::new(
        items.clone(),
        link_prices.clone(),
        Arc::new(MemPriceHistory::default()),
        Arc::new(NoTrade),
        queues.clone(),
        events.clone(),
        RefreshPolicy {
            cache_for: Duration::minutes(15),
            sweep_limit: 100,
        },
    );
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
    .with_trade_links(Arc::new(links));

    seed_board(
        &uc,
        &gem_prices,
        &link_prices,
        &owner,
        group.id(),
        &league,
        n,
    )
    .await;
    let before = [
        &groups.calls,
        &items.calls,
        &queues.calls,
        &users.calls,
        &gem_prices.calls,
        &link_prices.calls,
    ]
    .map(Calls::count)
    .iter()
    .sum::<usize>();
    let board = uc
        .board(group.id(), Some(&owner), PurchasedShown::Latest(5))
        .await
        .unwrap();
    assert!(board.queued.iter().all(|e| e.value.is_some()));
    let after = [
        &groups.calls,
        &items.calls,
        &queues.calls,
        &users.calls,
        &gem_prices.calls,
        &link_prices.calls,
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
