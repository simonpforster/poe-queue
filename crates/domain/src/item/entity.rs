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
