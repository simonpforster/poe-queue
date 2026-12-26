use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::QueueItem;
use poe_queue_domain::queue::value::{Destination, EntryDetails, QueueItemId};
use poe_queue_domain::user::value::UserId;

use super::EntryIconUseCase;
use crate::port::inbound::entry_icon::KeepEntryIcons;
use crate::port::inbound::trade_link::{PriceTradeLinks, TradeLinkPrice, TradeLinkServiceError};
use crate::port::outbound::events::RecordedEvents;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::testing::{MemItems, MemQueues};

const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/abc";

fn icon(name: &str) -> ItemIcon {
    ItemIcon::parse(&format!("https://web.poecdn.com/{name}.png")).unwrap()
}

fn catalogue_item(api_id: &str, name: &str, icon_url: &str) -> PoeItem {
    PoeItem::new(
        api_id.into(),
        name.into(),
        None,
        "currency".into(),
        icon_url.into(),
        false,
    )
}

/// Answers each link with the image in its table; `fail` makes every call error.
#[derive(Default)]
struct FakeLinks {
    icons: HashMap<String, ItemIcon>,
    fail: bool,
}

#[async_trait]
impl PriceTradeLinks for FakeLinks {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        if self.fail {
            return Err(TradeLinkServiceError::Internal("down".into()));
        }
        Ok(links
            .iter()
            .map(|l| TradeLinkPrice {
                league: None,
                exalted: None,
                listings: 0,
                fetched_at: None,
                category: None,
                icon: self.icons.get(*l).cloned(),
                unique_name: None,
                problem: None,
            })
            .collect())
    }
}

struct Setup {
    uc: EntryIconUseCase,
    queues: Arc<MemQueues>,
    items: Arc<MemItems>,
    events: Arc<RecordedEvents>,
}

fn setup(links: FakeLinks) -> Setup {
    let queues = Arc::new(MemQueues::default());
    let items = Arc::new(MemItems::default());
    let events = Arc::new(RecordedEvents::default());
    let uc = EntryIconUseCase::new(
        queues.clone(),
        items.clone(),
        Arc::new(links),
        None,
        events.clone(),
    );
    Setup {
        uc,
        queues,
        items,
        events,
    }
}

impl Setup {
    async fn catalogue(&self, items: &[PoeItem]) {
        self.items
            .upsert_catalogue(&League::standard(), items)
            .await
            .unwrap();
    }

    async fn entry(
        &self,
        item: Option<&PoeItemId>,
        name: Option<&str>,
        link: Option<&str>,
        stored: Option<&ItemIcon>,
    ) -> QueueItemId {
        let group = poe_queue_domain::group::value::GroupId::new();
        let mut queue = GroupQueue::load(group, vec![]);
        let details = EntryDetails::new(name, link, None).unwrap();
        let id = queue
            .add(item.cloned(), UserId::new(), details, Destination::Queue)
            .unwrap();
        self.queues.save(&queue).await.unwrap();
        if let Some(icon) = stored {
            self.queues
                .remember_icons(&[(id.clone(), icon.clone())])
                .await
                .unwrap();
        }
        id
    }

    async fn stored(&self, id: &QueueItemId) -> Option<ItemIcon> {
        self.entry_of(id).await.icon().cloned()
    }

    async fn entry_of(&self, id: &QueueItemId) -> QueueItem {
        let all = self.queues.all_entries().await.unwrap();
        all.into_iter()
            .map(|(_, e)| e)
            .find(|e| e.id() == id)
            .unwrap()
    }
}

fn refreshed() -> Vec<DomainEvent> {
    vec![DomainEvent::PricesRefreshed]
}

#[tokio::test]
async fn refresh_stores_the_catalogue_image_of_an_entry_s_item_and_announces_it() {
    let s = setup(FakeLinks::default());
    let item = catalogue_item("a", "Alpha", icon("alpha").as_str());
    s.catalogue(&[item]).await;
    let id = s.items.all().await.unwrap()[0].id().clone();
    let entry = s.entry(Some(&id), None, None, None).await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 1);
    assert_eq!(s.stored(&entry).await, Some(icon("alpha")));
    assert_eq!(s.events.take(), refreshed());
}

#[tokio::test]
async fn refresh_counts_only_entries_whose_image_changes() {
    let s = setup(FakeLinks::default());
    s.catalogue(&[
        catalogue_item("a", "Alpha", icon("alpha").as_str()),
        catalogue_item("b", "Beta", icon("beta").as_str()),
    ])
    .await;
    let items = s.items.all().await.unwrap();
    let id_of = |n: &str| items.iter().find(|i| i.name() == n).unwrap().id().clone();
    let same = s
        .entry(Some(&id_of("Alpha")), None, None, Some(&icon("alpha")))
        .await;
    let stale = s
        .entry(Some(&id_of("Beta")), None, None, Some(&icon("old")))
        .await;
    let fresh = s.entry(Some(&id_of("Alpha")), None, None, None).await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 2);
    assert_eq!(s.stored(&same).await, Some(icon("alpha")));
    assert_eq!(s.stored(&stale).await, Some(icon("beta")));
    assert_eq!(s.stored(&fresh).await, Some(icon("alpha")));
}

#[tokio::test]
async fn refresh_with_nothing_new_writes_and_announces_nothing() {
    let s = setup(FakeLinks::default());
    s.catalogue(&[catalogue_item("a", "Alpha", icon("alpha").as_str())])
        .await;
    let id = s.items.all().await.unwrap()[0].id().clone();
    s.entry(Some(&id), None, None, Some(&icon("alpha"))).await;
    s.entry(None, Some("zzzz unknown"), None, None).await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 0);
    assert_eq!(s.events.take(), vec![]);
}

#[tokio::test]
async fn refresh_ignores_catalogue_items_without_a_usable_image() {
    let s = setup(FakeLinks::default());
    s.catalogue(&[
        catalogue_item("a", "Alpha", ""),
        catalogue_item("b", "Beta", "https://elsewhere.test/beta.png"),
    ])
    .await;
    let items = s.items.all().await.unwrap();
    let mut seen = vec![];
    for item in &items {
        seen.push(s.entry(Some(item.id()), None, None, None).await);
    }
    let guessed = s.entry(None, Some("Alpha"), None, None).await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 0);
    for id in seen.iter().chain([&guessed]) {
        assert_eq!(s.stored(id).await, None);
    }
}

#[tokio::test]
async fn refresh_guesses_an_image_from_the_name_only_for_entries_without_one() {
    let s = setup(FakeLinks::default());
    s.catalogue(&[catalogue_item("h", "Headhunter", icon("hh").as_str())])
        .await;
    let bare = s.entry(None, Some("Headhunter"), None, None).await;
    let kept = s
        .entry(None, Some("Headhunter"), None, Some(&icon("mine")))
        .await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 1);
    assert_eq!(s.stored(&bare).await, Some(icon("hh")));
    assert_eq!(s.stored(&kept).await, Some(icon("mine")));
}

#[tokio::test]
async fn refresh_prefers_the_item_image_over_a_listing_and_a_guess() {
    let mut links = FakeLinks::default();
    links.icons.insert(LINK.into(), icon("listing"));
    let s = setup(links);
    s.catalogue(&[
        catalogue_item("a", "Alpha", icon("alpha").as_str()),
        catalogue_item("h", "Headhunter", icon("hh").as_str()),
    ])
    .await;
    let items = s.items.all().await.unwrap();
    let alpha = items.iter().find(|i| i.name() == "Alpha").unwrap().id();
    let entry = s
        .entry(Some(alpha), Some("Headhunter"), Some(LINK), None)
        .await;

    s.uc.refresh_stored().await.unwrap();
    assert_eq!(s.stored(&entry).await, Some(icon("alpha")));
}

#[tokio::test]
async fn refresh_fills_a_gap_with_the_listing_image_before_a_guess() {
    let mut links = FakeLinks::default();
    links.icons.insert(LINK.into(), icon("listing"));
    let s = setup(links);
    s.catalogue(&[catalogue_item("h", "Headhunter", icon("hh").as_str())])
        .await;
    let entry = s.entry(None, Some("Headhunter"), Some(LINK), None).await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 1);
    assert_eq!(s.stored(&entry).await, Some(icon("listing")));
}

#[tokio::test]
async fn refresh_replaces_a_guess_with_the_listing_image_but_not_a_listing_with_a_newer_one() {
    let mut links = FakeLinks::default();
    links.icons.insert(LINK.into(), icon("listing"));
    let s = setup(links);
    s.catalogue(&[catalogue_item("h", "Headhunter", icon("hh").as_str())])
        .await;
    let guessed = s
        .entry(None, Some("Headhunter"), Some(LINK), Some(&icon("hh")))
        .await;
    let listed = s
        .entry(None, Some("Headhunter"), Some(LINK), Some(&icon("older")))
        .await;

    assert_eq!(s.uc.refresh_stored().await.unwrap(), 1);
    assert_eq!(s.stored(&guessed).await, Some(icon("listing")));
    assert_eq!(s.stored(&listed).await, Some(icon("older")));
}

#[tokio::test]
async fn refresh_falls_back_to_the_guess_when_the_tracker_has_no_image_or_fails() {
    for links in [
        FakeLinks::default(),
        FakeLinks {
            fail: true,
            ..FakeLinks::default()
        },
    ] {
        let s = setup(links);
        s.catalogue(&[catalogue_item("h", "Headhunter", icon("hh").as_str())])
            .await;
        let entry = s.entry(None, Some("Headhunter"), Some(LINK), None).await;

        assert_eq!(s.uc.refresh_stored().await.unwrap(), 1);
        assert_eq!(s.stored(&entry).await, Some(icon("hh")));
    }
}

#[tokio::test]
async fn find_prefers_the_catalogue_item_then_the_listing() {
    let mut links = FakeLinks::default();
    links.icons.insert(LINK.into(), icon("listing"));
    let s = setup(links);
    s.catalogue(&[
        catalogue_item("a", "Alpha", icon("alpha").as_str()),
        catalogue_item("b", "Beta", ""),
    ])
    .await;
    let items = s.items.all().await.unwrap();
    let id_of = |n: &str| items.iter().find(|i| i.name() == n).unwrap().id().clone();
    let league = League::standard();

    let both = s.entry(Some(&id_of("Alpha")), None, Some(LINK), None).await;
    let imageless_item = s.entry(Some(&id_of("Beta")), None, Some(LINK), None).await;
    let neither = s.entry(None, Some("zzzz"), None, None).await;

    assert_eq!(
        s.uc.find(&league, &s.entry_of(&both).await).await.unwrap(),
        Some(icon("alpha"))
    );
    assert_eq!(
        s.uc.find(&league, &s.entry_of(&imageless_item).await)
            .await
            .unwrap(),
        Some(icon("listing"))
    );
    assert_eq!(
        s.uc.find(&league, &s.entry_of(&neither).await)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn guess_matches_a_name_to_a_catalogue_image() {
    let s = setup(FakeLinks::default());
    s.catalogue(&[
        catalogue_item("h", "Headhunter", icon("hh").as_str()),
        catalogue_item("b", "Beta", ""),
    ])
    .await;

    assert_eq!(
        s.uc.guess("Headhunter, good roll").await.unwrap(),
        Some(icon("hh"))
    );
    assert_eq!(s.uc.guess("Beta").await.unwrap(), None);
    assert_eq!(s.uc.guess("nothing like it").await.unwrap(), None);
}
