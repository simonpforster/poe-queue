use super::*;
use crate::port::inbound::entry_icon::{EntryIconError, KeepEntryIcons};
use poe_queue_domain::queue::entity::QueueItem;

fn icon(name: &str) -> ItemIcon {
    ItemIcon::parse(&format!("https://web.poecdn.com/{name}.png")).unwrap()
}

#[derive(Default)]
struct Lookups {
    found: Option<ItemIcon>,
    guessed: Option<ItemIcon>,
    fail: bool,
}

#[derive(Default)]
struct FakeIcons {
    answers: StdMutex<Lookups>,
    leagues: StdMutex<Vec<League>>,
    guesses: StdMutex<Vec<String>>,
}

impl FakeIcons {
    fn answer(&self, found: Option<&str>, guessed: Option<&str>) {
        *self.answers.lock().unwrap() = Lookups {
            found: found.map(icon),
            guessed: guessed.map(icon),
            fail: false,
        };
    }

    fn fail(&self) {
        self.answers.lock().unwrap().fail = true;
    }

    fn guesses(&self) -> Vec<String> {
        self.guesses.lock().unwrap().clone()
    }
}

#[async_trait]
impl KeepEntryIcons for FakeIcons {
    async fn find(
        &self,
        league: &League,
        _: &QueueItem,
    ) -> Result<Option<ItemIcon>, EntryIconError> {
        self.leagues.lock().unwrap().push(league.clone());
        let answers = self.answers.lock().unwrap();
        if answers.fail {
            return Err(EntryIconError::Internal("down".into()));
        }
        Ok(answers.found.clone())
    }

    async fn guess(&self, name: &str) -> Result<Option<ItemIcon>, EntryIconError> {
        self.guesses.lock().unwrap().push(name.into());
        let answers = self.answers.lock().unwrap();
        if answers.fail {
            return Err(EntryIconError::Internal("down".into()));
        }
        Ok(answers.guessed.clone())
    }

    async fn refresh_stored(&self) -> Result<usize, EntryIconError> {
        Ok(0)
    }
}

async fn with_icons() -> (Fixture, Arc<FakeIcons>) {
    let icons = Arc::new(FakeIcons::default());
    let f = fixture().await;
    let f = Fixture {
        uc: f.uc.with_icons(icons.clone()),
        ..f
    };
    (f, icons)
}

async fn icon_of(f: &Fixture, id: &poe_queue_domain::queue::value::QueueItemId) -> String {
    let board =
        f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
            .await
            .unwrap();
    board
        .queued
        .into_iter()
        .find(|e| e.id == *id)
        .unwrap()
        .icon_url
}

fn named(name: &str) -> EntryEdit {
    EntryEdit {
        custom_name: Some(name.into()),
        trade_link: None,
        notes: None,
    }
}

#[tokio::test]
async fn a_new_entry_keeps_the_image_lookups_find_for_it_in_its_groups_league() {
    let (f, icons) = with_icons().await;
    icons.answer(Some("found"), Some("guessed"));

    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();

    assert_eq!(icon_of(&f, &id).await, "https://web.poecdn.com/found.png");
    assert_eq!(*icons.leagues.lock().unwrap(), vec![League::standard()]);
    assert_eq!(icons.guesses(), Vec::<String>::new());
}

#[tokio::test]
async fn a_new_entry_without_a_found_image_keeps_a_guess_from_its_name() {
    let (f, icons) = with_icons().await;
    icons.answer(None, Some("guessed"));

    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();

    assert_eq!(icon_of(&f, &id).await, "https://web.poecdn.com/guessed.png");
    assert_eq!(icons.guesses(), ["Spark"]);
}

#[tokio::test]
async fn a_new_entry_with_no_name_is_not_guessed() {
    let (f, icons) = with_icons().await;
    icons.answer(None, Some("guessed"));

    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(Some(f.hh.clone()), None, Destination::Queue),
        )
        .await
        .unwrap();

    assert_eq!(icons.guesses(), Vec::<String>::new());
    assert_eq!(
        icon_of(&f, &id).await,
        "https://catalogue.test/unique/hh.png"
    );
}

#[tokio::test]
async fn an_entry_whose_lookups_fail_is_still_added_without_an_image() {
    let (f, icons) = with_icons().await;
    icons.fail();

    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();

    assert_eq!(icon_of(&f, &id).await, "");
}

#[tokio::test]
async fn an_entry_added_without_image_lookups_has_no_image() {
    let f = fixture().await;
    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();

    assert_eq!(icon_of(&f, &id).await, "");
}

#[tokio::test]
async fn an_edit_that_keeps_the_name_guesses_only_for_an_entry_without_an_image() {
    let (f, icons) = with_icons().await;
    icons.answer(None, None);
    let bare =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();
    icons.answer(Some("found"), None);
    let pictured =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Arc"), Destination::Queue),
        )
        .await
        .unwrap();
    icons.answer(None, Some("guessed"));
    let seen = icons.guesses().len();

    f.uc.edit(&f.owner, &f.group, &pictured, named("Arc"))
        .await
        .unwrap();
    assert_eq!(icons.guesses().len(), seen, "kept its image, so no guess");
    assert_eq!(
        icon_of(&f, &pictured).await,
        "https://web.poecdn.com/found.png"
    );

    f.uc.edit(&f.owner, &f.group, &bare, named("Spark"))
        .await
        .unwrap();
    assert_eq!(icons.guesses().len(), seen + 1);
    assert_eq!(
        icon_of(&f, &bare).await,
        "https://web.poecdn.com/guessed.png"
    );
}

#[tokio::test]
async fn renaming_an_entry_guesses_again_even_when_it_has_an_image() {
    let (f, icons) = with_icons().await;
    icons.answer(Some("found"), None);
    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();
    icons.answer(None, Some("guessed"));

    f.uc.edit(&f.owner, &f.group, &id, named("Arc"))
        .await
        .unwrap();

    assert_eq!(icons.guesses(), ["Arc"]);
    assert_eq!(icon_of(&f, &id).await, "https://web.poecdn.com/guessed.png");
}

#[tokio::test]
async fn an_edit_that_finds_nothing_new_keeps_the_image_it_had() {
    let (f, icons) = with_icons().await;
    icons.answer(Some("found"), None);
    let id =
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Spark"), Destination::Queue),
        )
        .await
        .unwrap();
    icons.answer(None, None);

    f.uc.edit(&f.owner, &f.group, &id, named("Arc"))
        .await
        .unwrap();

    assert_eq!(icon_of(&f, &id).await, "https://web.poecdn.com/found.png");
}
