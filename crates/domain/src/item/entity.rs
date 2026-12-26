use crate::time::{Timestamp, now};

use super::value::{PoeItemId, Price};

#[derive(Debug, Clone)]
pub struct PoeItem {
    id: PoeItemId,
    api_id: String,
    name: String,
    base_type: Option<String>,
    category: String,
    icon_url: String,
    current_price: Option<Price>,
    is_currency: bool,
    last_price_update: Option<Timestamp>,
    cached_at: Timestamp,
    catalogue_id: Option<i64>,
}

/// The persisted fields of a [`PoeItem`], for rebuilding one from storage.
#[derive(Debug, Clone)]
pub struct PoeItemRecord {
    pub id: PoeItemId,
    pub api_id: String,
    pub name: String,
    pub base_type: Option<String>,
    pub category: String,
    pub icon_url: String,
    pub current_price: Option<Price>,
    pub is_currency: bool,
    pub last_price_update: Option<Timestamp>,
    pub cached_at: Timestamp,
    pub catalogue_id: Option<i64>,
}

impl PoeItem {
    #[must_use]
    pub fn new(
        api_id: String,
        name: String,
        base_type: Option<String>,
        category: String,
        icon_url: String,
        is_currency: bool,
    ) -> Self {
        Self {
            id: PoeItemId::new(),
            api_id,
            name,
            base_type,
            category,
            icon_url,
            current_price: None,
            is_currency,
            last_price_update: None,
            cached_at: now(),
            catalogue_id: None,
        }
    }

    #[must_use]
    pub fn reconstitute(record: PoeItemRecord) -> Self {
        let PoeItemRecord {
            id,
            api_id,
            name,
            base_type,
            category,
            icon_url,
            current_price,
            is_currency,
            last_price_update,
            cached_at,
            catalogue_id,
        } = record;
        Self {
            id,
            api_id,
            name,
            base_type,
            category,
            icon_url,
            current_price,
            is_currency,
            last_price_update,
            cached_at,
            catalogue_id,
        }
    }

    pub fn update_price(&mut self, price: Price) {
        self.current_price = Some(price);
        self.last_price_update = Some(now());
    }

    pub fn set_catalogue_id(&mut self, id: Option<i64>) {
        self.catalogue_id = id;
    }

    #[must_use]
    pub fn is_price_stale(&self, max_age: crate::time::Duration) -> bool {
        match self.last_price_update {
            Some(updated) => now() - updated > max_age,
            None => true,
        }
    }

    #[must_use]
    pub fn id(&self) -> &PoeItemId {
        &self.id
    }

    #[must_use]
    pub fn api_id(&self) -> &str {
        &self.api_id
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn base_type(&self) -> Option<&str> {
        self.base_type.as_deref()
    }

    #[must_use]
    pub fn category(&self) -> &str {
        &self.category
    }

    #[must_use]
    pub fn icon_url(&self) -> &str {
        &self.icon_url
    }

    #[must_use]
    pub fn current_price(&self) -> Option<&Price> {
        self.current_price.as_ref()
    }

    #[must_use]
    pub fn last_price_update(&self) -> Option<&Timestamp> {
        self.last_price_update.as_ref()
    }

    #[must_use]
    pub fn is_currency(&self) -> bool {
        self.is_currency
    }

    #[must_use]
    pub fn cached_at(&self) -> &Timestamp {
        &self.cached_at
    }

    /// The catalogue's own id for the item, when it has told us.
    #[must_use]
    pub fn catalogue_id(&self) -> Option<i64> {
        self.catalogue_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Duration;

    fn item(is_currency: bool) -> PoeItem {
        PoeItem::new(
            "a".into(),
            "Divine Orb".into(),
            None,
            "currency".into(),
            String::new(),
            is_currency,
        )
    }

    fn priced_ago(age: Duration) -> PoeItem {
        PoeItem::reconstitute(PoeItemRecord {
            id: PoeItemId::new(),
            api_id: "a".into(),
            name: "n".into(),
            base_type: None,
            category: "c".into(),
            icon_url: String::new(),
            current_price: Some(Price::exalted(1.0)),
            is_currency: false,
            last_price_update: Some(now() - age),
            cached_at: now(),
            catalogue_id: None,
        })
    }

    #[test]
    fn a_new_item_has_no_price_and_is_stale() {
        let item = item(false);
        assert!(item.current_price().is_none());
        assert!(item.last_price_update().is_none());
        assert!(item.catalogue_id().is_none());
        assert!(item.is_price_stale(Duration::days(3650)));
    }

    #[test]
    fn a_rebuilt_item_keeps_every_field() {
        let id = PoeItemId::new();
        let price = Price::exalted(3.5);
        let updated = now() - Duration::days(1);
        let cached = now() - Duration::days(2);
        let item = PoeItem::reconstitute(PoeItemRecord {
            id: id.clone(),
            api_id: "api-1".into(),
            name: "Name".into(),
            base_type: Some("Base".into()),
            category: "accessory".into(),
            icon_url: "https://icon".into(),
            current_price: Some(price),
            is_currency: true,
            last_price_update: Some(updated),
            cached_at: cached,
            catalogue_id: Some(9),
        });
        assert_eq!(item.id(), &id);
        assert_eq!(item.api_id(), "api-1");
        assert_eq!(item.name(), "Name");
        assert_eq!(item.base_type(), Some("Base"));
        assert_eq!(item.category(), "accessory");
        assert_eq!(item.icon_url(), "https://icon");
        assert_eq!(item.current_price(), Some(&price));
        assert_eq!(item.last_price_update(), Some(&updated));
        assert!(item.is_currency());
        assert_eq!(item.cached_at(), &cached);
        assert_eq!(item.catalogue_id(), Some(9));
    }

    #[test]
    fn is_currency_reports_what_it_was_built_with() {
        assert!(item(true).is_currency());
        assert!(!item(false).is_currency());
    }

    #[test]
    fn a_price_is_stale_once_older_than_the_max_age() {
        let max_age = Duration::hours(1);
        assert!(!priced_ago(Duration::minutes(59)).is_price_stale(max_age));
        assert!(priced_ago(Duration::minutes(61)).is_price_stale(max_age));
        assert!(!priced_ago(max_age - Duration::seconds(1)).is_price_stale(max_age));
        assert!(priced_ago(max_age + Duration::seconds(1)).is_price_stale(max_age));
    }

    #[test]
    fn updating_the_price_stores_it_and_makes_it_fresh() {
        let mut item = priced_ago(Duration::days(2));
        assert!(item.is_price_stale(Duration::hours(1)));
        item.update_price(Price::exalted(42.0));
        assert_eq!(item.current_price(), Some(&Price::exalted(42.0)));
        assert!(!item.is_price_stale(Duration::hours(1)));
        let age = now() - *item.last_price_update().unwrap();
        assert!(age < Duration::minutes(1));
    }

    #[test]
    fn the_catalogue_id_can_be_set_and_cleared() {
        let mut item = item(false);
        item.set_catalogue_id(Some(7));
        assert_eq!(item.catalogue_id(), Some(7));
        item.set_catalogue_id(None);
        assert_eq!(item.catalogue_id(), None);
    }
}
