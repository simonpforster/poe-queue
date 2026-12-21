use chrono::{DateTime, Utc};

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
    last_price_update: Option<DateTime<Utc>>,
    cached_at: DateTime<Utc>,
}

impl PoeItem {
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
            cached_at: Utc::now(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reconstitute(
        id: PoeItemId,
        api_id: String,
        name: String,
        base_type: Option<String>,
        category: String,
        icon_url: String,
        current_price: Option<Price>,
        is_currency: bool,
        last_price_update: Option<DateTime<Utc>>,
        cached_at: DateTime<Utc>,
    ) -> Self {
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
        }
    }

    pub fn update_price(&mut self, price: Price) {
        self.current_price = Some(price);
        self.last_price_update = Some(Utc::now());
    }

    pub fn is_price_stale(&self, max_age: chrono::Duration) -> bool {
        match self.last_price_update {
            Some(updated) => Utc::now() - updated > max_age,
            None => true,
        }
    }

    pub fn id(&self) -> &PoeItemId {
        &self.id
    }

    pub fn api_id(&self) -> &str {
        &self.api_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn base_type(&self) -> Option<&str> {
        self.base_type.as_deref()
    }

    pub fn category(&self) -> &str {
        &self.category
    }

    pub fn icon_url(&self) -> &str {
        &self.icon_url
    }

    pub fn current_price(&self) -> Option<&Price> {
        self.current_price.as_ref()
    }

    pub fn last_price_update(&self) -> Option<&DateTime<Utc>> {
        self.last_price_update.as_ref()
    }

    pub fn is_currency(&self) -> bool {
        self.is_currency
    }

    pub fn cached_at(&self) -> &DateTime<Utc> {
        &self.cached_at
    }
}
