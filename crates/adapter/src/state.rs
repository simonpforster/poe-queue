use std::sync::Arc;

use poe_queue_application::port::inbound::trade_link::LinkPrices;
use poe_queue_application::usecase::auth::AuthUseCase;
use poe_queue_application::usecase::crafting::gem::GemCraftUseCase;
use poe_queue_application::usecase::group::GroupUseCase;
use poe_queue_application::usecase::item::ItemUseCase;
use poe_queue_application::usecase::league::LeagueUseCase;
use poe_queue_application::usecase::price_history::PriceHistoryUseCase;
use poe_queue_application::usecase::queue::QueueUseCase;
use poe_queue_application::usecase::view_reporter::ViewReporter;

use crate::inbound::http::rate_limit::AuthLimits;
use crate::outbound::realtime::GroupBroadcaster;

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthUseCase>,
    pub groups: Arc<GroupUseCase>,
    pub items: Arc<ItemUseCase>,
    pub crafting: Arc<GemCraftUseCase>,
    /// `None` when `TRACKER_URL=off`: trade links are not priced.
    pub trade_links: Option<Arc<dyn LinkPrices>>,
    pub leagues: Arc<LeagueUseCase>,
    pub queue: Arc<QueueUseCase>,
    pub price_history: Arc<PriceHistoryUseCase>,
    /// `None` unless the tracker has a service token and a client key secret.
    pub views: Option<Arc<ViewReporter>>,
    pub events: Arc<GroupBroadcaster>,
    pub limits: Arc<AuthLimits>,
    /// Becomes true when the server is shutting down: live sockets close so
    /// clients reconnect (to the next instance) instead of holding it open.
    pub shutdown: tokio::sync::watch::Receiver<bool>,
    /// Reverse proxies in front of the server that append to `X-Forwarded-For`.
    pub trusted_proxy_hops: usize,
    /// Prefix for invite links (`PUBLIC_URL`); empty uses the browser's address.
    pub invite_base: String,
}
