//! Infrastructure for poe-queue: HTTP and WebSocket handlers, SQLite
//! repositories and external API clients, plus the composition root that
//! wires them to the use cases. `main.rs` runs it; the integration tests
//! build the same app.

pub mod config;
pub mod inbound;
pub mod outbound;
pub mod password;
pub mod state;
pub mod url;

use std::sync::Arc;

use axum::Router;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use tower_sessions::cookie::time::Duration;
use tower_sessions::{Expiry, SessionManagerLayer};
use tower_sessions_sqlx_store::SqliteStore;

use poe_queue_application::port::inbound::trade_link::{LinkPrices, PriceTradeLinks};
use poe_queue_application::port::outbound::tracked_search_repo::TrackedSearchRepository;
use poe_queue_application::port::outbound::tracker::{PriceTracker, TrackerError};
use poe_queue_application::port::outbound::trade::GemSearches;
use poe_queue_application::usecase::auth::AuthUseCase;
use poe_queue_application::usecase::catalogue_history::CachedCatalogueHistory;
use poe_queue_application::usecase::crafting::gem::GemCraftUseCase;
use poe_queue_application::usecase::entry_icon::EntryIconUseCase;
use poe_queue_application::usecase::group::GroupUseCase;
use poe_queue_application::usecase::item::ItemUseCase;
use poe_queue_application::usecase::league::LeagueUseCase;
use poe_queue_application::usecase::price_history::PriceHistoryUseCase;
use poe_queue_application::usecase::queue::QueueUseCase;
use poe_queue_application::usecase::tracked::{Pacing, RegistrationGate};
use poe_queue_application::usecase::tracked_gem::{GemSources, TrackedGemPrices};
use poe_queue_application::usecase::tracked_link::{TrackedLinkPrices, UnconfiguredLinks};
use poe_queue_application::usecase::view_reporter::ViewReporter;

use crate::config::AppConfig;
use crate::inbound::http::middleware::security_headers;
use crate::inbound::http::rate_limit::AuthLimits;
use crate::inbound::http::router::build_router;
use crate::outbound::gem_names::GemNames;
use crate::outbound::persistence::audit_repo::SqliteAuditRepository;
use crate::outbound::persistence::gem_kind_repo::SqliteGemKindRepository;
use crate::outbound::persistence::group_repo::SqliteGroupRepository;
use crate::outbound::persistence::item_repo::SqliteItemRepository;
use crate::outbound::persistence::league_repo::SqliteLeagueRepository;
use crate::outbound::persistence::queue_repo::SqliteQueueRepository;
use crate::outbound::persistence::tracked_search_repo::SqliteTrackedSearchRepository;
use crate::outbound::persistence::user_repo::SqliteUserRepository;
use crate::outbound::poe2db::Poe2dbSpiritGems;
use crate::outbound::pricing::poe2scout::Poe2ScoutClient;
use crate::outbound::realtime::GroupBroadcaster;
use crate::outbound::repoe::RepoeGemNames;
use crate::outbound::tracker::HttpPriceTracker;
use crate::outbound::trade_query::LocalLinkCategories;
use crate::password::Argon2PasswordHasher;
use crate::state::AppState;
use poe_queue_application::port::outbound::pricing::PricingError;

/// Open the SQLite database (creating it if missing) and run migrations.
///
/// # Errors
///
/// Returns the database error when the connection fails or a migration fails.
pub async fn connect_database(
    path: impl AsRef<std::path::Path>,
) -> Result<SqlitePool, sqlx::Error> {
    let connect_options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(connect_options)
        .await?;

    sqlx::migrate!("../../migrations").run(&pool).await?;
    Ok(pool)
}

/// The wired application: the router to serve, and what background jobs need.
pub struct App {
    pub router: Router,
    pub items: Arc<ItemUseCase>,
    pub crafting: Arc<GemCraftUseCase>,
    /// Prices trade links from the tracker; `None` when `TRACKER_URL=off`.
    pub trade_links: Option<Arc<dyn LinkPrices>>,
    /// Reports views to the tracker; `None` without a token and secret.
    pub views: Option<Arc<ViewReporter>>,
    pub icons: Arc<EntryIconUseCase>,
    pub limits: Arc<AuthLimits>,
    pub sessions: SqliteStore,
    /// Send `true` when shutting down, to close live sockets.
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

/// Why [`build_app`] failed.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("PoE2 Scout client: {0}")]
    Pricing(#[from] PricingError),
    #[error("price tracker client: {0}")]
    Tracker(#[from] TrackerError),
    #[error("poe2db or RePoE client: {0}")]
    Poe2db(#[from] reqwest::Error),
}

struct Outbound {
    user_repo: Arc<SqliteUserRepository>,
    group_repo: Arc<SqliteGroupRepository>,
    audit_repo: Arc<SqliteAuditRepository>,
    item_repo: Arc<SqliteItemRepository>,
    league_repo: Arc<SqliteLeagueRepository>,
    queue_repo: Arc<SqliteQueueRepository>,
    pricing: Arc<Poe2ScoutClient>,
    links: Arc<LocalLinkCategories>,
}

impl Outbound {
    fn new(config: &AppConfig, pool: &SqlitePool) -> Result<Self, BuildError> {
        Ok(Self {
            user_repo: Arc::new(SqliteUserRepository::new(pool.clone())),
            group_repo: Arc::new(SqliteGroupRepository::new(pool.clone())),
            audit_repo: Arc::new(SqliteAuditRepository::new(pool.clone())),
            item_repo: Arc::new(SqliteItemRepository::new(pool.clone())),
            league_repo: Arc::new(SqliteLeagueRepository::new(pool.clone())),
            queue_repo: Arc::new(SqliteQueueRepository::new(pool.clone())),
            pricing: Arc::new(Poe2ScoutClient::new(&config.pricing.poe2scout_url)?),
            links: Arc::new(LocalLinkCategories::new()),
        })
    }
}

async fn session_layer(
    config: &AppConfig,
    store: &SqliteStore,
) -> Result<SessionManagerLayer<SqliteStore>, sqlx::Error> {
    store.migrate().await?;
    if !config.session.cookie_secure {
        tracing::warn!("COOKIE_SECURE=false: session cookies will be sent over plain HTTP");
    }
    Ok(SessionManagerLayer::new(store.clone())
        .with_expiry(Expiry::OnInactivity(Duration::days(7)))
        .with_same_site(tower_sessions::cookie::SameSite::Lax)
        .with_secure(config.session.cookie_secure))
}

/// Prices count as stale once a scheduled refresh has been missed.
fn stale_after(config: &AppConfig) -> poe_queue_domain::time::Duration {
    domain_duration(config.pricing.refresh_interval.saturating_mul(2))
}

fn domain_duration(d: std::time::Duration) -> poe_queue_domain::time::Duration {
    poe_queue_domain::time::Duration::try_from(d).unwrap_or(poe_queue_domain::time::Duration::MAX)
}

fn router(
    state: AppState,
    session_layer: SessionManagerLayer<SqliteStore>,
    cookie_secure: bool,
) -> Router {
    // Outermost, as the session layer can answer with an error itself.
    build_router(state)
        .layer(session_layer)
        .layer(axum::middleware::from_fn_with_state(
            cookie_secure,
            security_headers,
        ))
}

/// Before serving: know the leagues, and give groups and prices from before
/// leagues one.
async fn prepare_leagues(items: &ItemUseCase) {
    if let Err(e) = items.prepare_leagues().await {
        tracing::warn!(error = %e, "could not prepare leagues");
    }
}

/// What talks to the tracker (ADR 0018), made once and shared.
struct Tracking {
    /// `None` when `TRACKER_URL=off`.
    client: Option<Arc<dyn PriceTracker>>,
    searches: Arc<dyn TrackedSearchRepository>,
    /// `None`, with a note in the log, without a token and secret.
    views: Option<Arc<ViewReporter>>,
}

impl Tracking {
    fn new(config: &AppConfig, pool: &SqlitePool) -> Result<Self, BuildError> {
        let searches: Arc<dyn TrackedSearchRepository> =
            Arc::new(SqliteTrackedSearchRepository::new(pool.clone()));
        let Some(url) = &config.tracker.url else {
            return Ok(Self {
                client: None,
                searches,
                views: None,
            });
        };
        let client: Arc<dyn PriceTracker> =
            Arc::new(HttpPriceTracker::new(url, config.tracker.token.as_deref())?);
        let views = if let (Some(_), Some(secret)) =
            (&config.tracker.token, &config.tracker.client_key_secret)
        {
            Some(Arc::new(ViewReporter::new(
                client.clone(),
                searches.clone(),
                secret,
            )))
        } else {
            tracing::info!(
                "no TRACKER_TOKEN and TRACKER_CLIENT_KEY_SECRET: views are not reported to the tracker, so its prices go dormant when nobody opens a history"
            );
            None
        };
        Ok(Self {
            client: Some(client),
            searches,
            views,
        })
    }
}

/// Price history of link entries, read from the tracker (ADR 0018), and of
/// catalogue entries, read from `PoE2` Scout (ADR 0020).
fn price_history(out: &Outbound, tracking: &Tracking) -> Arc<PriceHistoryUseCase> {
    Arc::new(PriceHistoryUseCase::new(
        out.group_repo.clone(),
        out.queue_repo.clone(),
        out.item_repo.clone(),
        tracking.searches.clone(),
        tracking.client.clone(),
        tracking.views.clone(),
        CachedCatalogueHistory::new(out.pricing.clone()),
    ))
}

/// The prices the tracker gives; none with `TRACKER_URL=off`.
#[derive(Default)]
struct TrackedPrices {
    links: Option<Arc<dyn LinkPrices>>,
    gems: Option<Arc<TrackedGemPrices>>,
}

/// Trade link and gem prices, from the tracker only (ADR 0018). With
/// `TRACKER_URL=off` they stay unpriced.
async fn tracked(
    config: &AppConfig,
    pool: &SqlitePool,
    tracking: &Tracking,
    out: &Outbound,
    gem_kinds: &Arc<SqliteGemKindRepository>,
    events: &Arc<GroupBroadcaster>,
) -> Result<TrackedPrices, BuildError> {
    let Some(tracker) = &tracking.client else {
        tracing::warn!("TRACKER_URL is off: trade links and gems are not priced");
        return Ok(TrackedPrices::default());
    };
    let searches = &tracking.searches;
    let pacing = Pacing {
        register_limit: config.trade.refresh_limit,
        fresh_for: domain_duration(config.tracker.sync_interval) * 3,
        gate: RegistrationGate::new(),
    };
    let links = Arc::new(TrackedLinkPrices::new(
        tracker.clone(),
        searches.clone(),
        out.queue_repo.clone(),
        events.clone(),
        out.links.clone(),
        pacing.clone(),
    ));
    let repoe = match &config.pricing.repoe_url {
        Some(url) => Some(RepoeGemNames::new(url, Some(pool.clone())).await?),
        None => None,
    };
    // Starts the first load now, so no visitor's lookup has to.
    if let Some(repoe) = &repoe {
        drop(repoe.list());
    }
    let names: Arc<dyn GemSearches> = Arc::new(GemNames::new(repoe, &config.trade.url));
    let gems = Arc::new(TrackedGemPrices::new(
        tracker.clone(),
        searches.clone(),
        GemSources {
            names,
            spirit: Arc::new(
                Poe2dbSpiritGems::new(&config.pricing.poe2db_url, Some(pool.clone())).await?,
            ),
            kinds: gem_kinds.clone(),
        },
        out.queue_repo.clone(),
        events.clone(),
        pacing,
    ));
    Ok(TrackedPrices {
        links: Some(links),
        gems: Some(gems),
    })
}

/// Composition root: wire every port to its adapter and build the router.
///
/// # Errors
///
/// Returns [`BuildError`] when the session store can't be prepared or an
/// outbound HTTP client can't be built.
pub async fn build_app(config: &AppConfig, pool: SqlitePool) -> Result<App, BuildError> {
    let session_store = SqliteStore::new(pool.clone());
    let session_layer = session_layer(config, &session_store).await?;

    let out = Outbound::new(config, &pool)?;
    let tracking = Tracking::new(config, &pool)?;
    let price_history_use_case = price_history(&out, &tracking);
    let password_hasher = Arc::new(Argon2PasswordHasher::new());
    let events = Arc::new(GroupBroadcaster::new());
    let gem_kinds = Arc::new(SqliteGemKindRepository::new(pool.clone()));
    let TrackedPrices {
        links: trade_links,
        gems: tracked_gems,
    } = tracked(config, &pool, &tracking, &out, &gem_kinds, &events).await?;

    // Wire use cases
    let auth_use_case = Arc::new(AuthUseCase::new(out.user_repo.clone(), password_hasher));
    let league_use_case = Arc::new(LeagueUseCase::new(
        out.league_repo.clone(),
        config.pricing.league.clone(),
    ));
    let group_use_case = Arc::new(GroupUseCase::new(
        out.group_repo.clone(),
        out.user_repo.clone(),
        out.audit_repo.clone(),
        events.clone(),
        league_use_case.clone(),
    ));
    let stale_after = stale_after(config);
    let item_use_case = Arc::new(ItemUseCase::new(
        out.item_repo.clone(),
        out.league_repo,
        league_use_case.clone(),
        out.pricing,
        events.clone(),
        stale_after,
    ));
    let link_prices: Arc<dyn PriceTradeLinks> = match &trade_links {
        Some(links) => links.clone(),
        None => Arc::new(UnconfiguredLinks::new(out.links.clone())),
    };
    let icon_use_case = Arc::new(EntryIconUseCase::new(
        out.queue_repo.clone(),
        out.item_repo.clone(),
        link_prices.clone(),
        tracked_gems.clone(),
        events.clone(),
    ));
    let crafting_use_case = Arc::new(GemCraftUseCase::new(
        out.item_repo.clone(),
        gem_kinds,
        tracked_gems,
    ));
    let queue_use_case = QueueUseCase::new(
        out.group_repo,
        out.queue_repo,
        out.item_repo,
        out.user_repo,
        out.audit_repo,
        events.clone(),
        stale_after,
    )
    .with_gem_craft(crafting_use_case.clone())
    .with_icons(icon_use_case.clone());
    let queue_use_case = Arc::new(queue_use_case.with_trade_links(link_prices));

    prepare_leagues(&item_use_case).await;

    let limits = Arc::new(AuthLimits::new(config.limits.register_per_hour));

    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);

    // Build state
    let app_state = AppState {
        auth: auth_use_case,
        groups: group_use_case,
        items: item_use_case.clone(),
        crafting: crafting_use_case.clone(),
        trade_links: trade_links.clone(),
        leagues: league_use_case,
        queue: queue_use_case,
        price_history: price_history_use_case,
        views: tracking.views.clone(),
        events,
        limits: limits.clone(),
        shutdown: shutdown_rx,
        trusted_proxy_hops: config.server.trusted_proxy_hops,
        invite_base: config.server.public_url.clone().unwrap_or_default(),
    };

    Ok(App {
        router: router(app_state, session_layer, config.session.cookie_secure),
        items: item_use_case,
        crafting: crafting_use_case,
        trade_links,
        views: tracking.views,
        icons: icon_use_case,
        limits,
        sessions: session_store,
        shutdown,
    })
}

#[cfg(test)]
mod tests {
    use super::connect_database;

    #[tokio::test]
    async fn the_database_opens_from_a_path_with_url_characters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my data?x#1%20.db");
        let pool = connect_database(&path).await.unwrap();
        let (mode, keys): (String, i64) = sqlx::query_as(
            "SELECT (SELECT journal_mode FROM pragma_journal_mode), (SELECT foreign_keys FROM pragma_foreign_keys)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((mode.as_str(), keys), ("wal", 1));
        pool.close().await;
        assert!(path.exists(), "created at the path as given");
        connect_database(&path).await.unwrap().close().await;
    }
}
