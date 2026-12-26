//! Queue and staging handlers, and the group page that hosts them.
//!
//! Every action is a plain form POST. Requests from fixi (`FX-Request`
//! header) get the re-rendered board fragment back; others get a redirect, or
//! the full page with the error.

use super::is_fixi;
use askama::Template;
use axum::Form;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::{GroupServiceError, QueryGroups};
use poe_queue_application::port::inbound::item::{ItemView, MIN_QUERY_LEN, SearchItems};
use poe_queue_application::port::inbound::league::QueryLeagues;
use poe_queue_application::port::inbound::queue::{
    BoardView, EntryEdit, EntryView, ManageQueue, NewEntry, PurchasedShown, QueryQueue,
    QueueServiceError, ValueSource,
};
use poe_queue_application::port::inbound::trade_link::{TradeLinkPrice, TradeLinkProblem};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::{Destination, QueueItemId, QueueStatus};
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;

use super::crafting::gem::{GemCraftNote, spawn_lookup};
use super::error::{AppError, group_error_status};
use super::item_icons::icon_ref;
use super::items::{PriceTag, catalogue_icon_ref, exact_price, format_price};
use super::overlay;
use super::pages::{GroupPage, OverlayFragment, OverlayPanel, render_template};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

pub struct BoardRows {
    pub can_modify: bool,
    pub queued: Vec<EntryRow>,
    pub staged: Vec<EntryRow>,
    /// The most recent purchases only; the rest are on `purchased_url`.
    pub purchased: Vec<EntryRow>,
    pub purchased_count: usize,
    pub purchased_url: String,
    /// Priced total of the queue; `None` when nothing is priced.
    pub total: Option<PriceTag>,
    pub unpriced: usize,
    pub error: Option<String>,
}

/// Purchased entries shown on the group page; older ones have their own page,
/// keeping the page (and its first round trip) small as history grows.
pub const RECENT_PURCHASED: PurchasedShown = PurchasedShown::Latest(5);

pub struct EntryRow {
    /// Base URL for this entry's actions: `/groups/{g}/entries/{e}`.
    pub url: String,
    pub display_name: String,
    /// The catalogue name, shown when a custom name replaces it.
    pub item_name: Option<String>,
    pub base_type: Option<String>,
    pub icon_url: String,
    /// Shown without an image: see `item_icons::icon_ref`.
    pub fallback_icon: String,
    pub price: Option<PriceTag>,
    pub price_exact: Option<String>,
    pub stale: bool,
    /// The price is an expected craft cost, not a market price.
    pub estimated: bool,
    pub trade_link: Option<String>,
    /// Where the price history of the entry's trade search is, when its link
    /// is one.
    pub history_url: Option<String>,
    /// Why the trade link gives no price, e.g. "no instant buyout listings".
    pub trade_note: Option<String>,
    pub notes: Option<String>,
    /// Craft versus buy, for entries named like `Spark 21/20`.
    pub gem_craft: Option<GemCraftNote>,
    pub added_by: String,
    /// Current custom name, for the edit form.
    pub custom_name: String,
    /// Custom entries must keep a name.
    pub name_required: bool,
    pub up_to: Option<usize>,
    pub down_to: Option<usize>,
}

pub struct AddResultRow {
    pub poe_item_id: String,
    pub name: String,
    pub base_type: Option<String>,
    pub icon_url: String,
    /// Shown without an image: see `item_icons::icon_ref`.
    pub fallback_icon: String,
    pub price: Option<PriceTag>,
}

impl From<ItemView> for AddResultRow {
    fn from(v: ItemView) -> Self {
        Self {
            poe_item_id: v.id.as_uuid().to_string(),
            price: v.price_exalted.map(|ex| format_price(ex, v.price_divine)),
            fallback_icon: catalogue_icon_ref(&v),
            name: v.name,
            base_type: v.base_type,
            icon_url: v.icon_url,
        }
    }
}

impl BoardRows {
    #[must_use]
    pub fn from_view(view: BoardView, error: Option<String>) -> Self {
        let group_id = view.group_id.as_uuid().to_string();
        let rows = |entries: Vec<EntryView>| -> Vec<EntryRow> {
            let len = entries.len();
            entries
                .into_iter()
                .enumerate()
                .map(|(i, e)| entry_row(&group_id, e, i, len))
                .collect()
        };
        let priced = view.queued.len() - view.queued_unpriced;
        Self {
            total: (priced > 0)
                .then(|| format_price(view.queued_total_exalted, view.queued_total_divine)),
            unpriced: view.queued_unpriced,
            queued: rows(view.queued),
            staged: rows(view.staged),
            purchased_count: view.purchased_count,
            purchased_url: format!("/groups/{group_id}/purchased"),
            purchased: rows(view.purchased),
            can_modify: view.can_modify,
            error,
        }
    }
}

pub(crate) fn entry_row(group_id: &str, e: EntryView, index: usize, len: usize) -> EntryRow {
    let queued = e.position.is_some();
    // Craft-or-buy advice and pending-search notes are moot once bought.
    let open = e.status != QueueStatus::Purchased;
    let is_gem = e
        .custom_name
        .as_deref()
        .is_some_and(|name| GemTarget::from_entry_name(name).is_some());
    let item = e.item.as_ref();
    EntryRow {
        url: format!("/groups/{group_id}/entries/{}", e.id.as_uuid()),
        item_name: item
            .filter(|_| e.custom_name.is_some())
            .map(|i| i.name.clone())
            .or_else(|| {
                let unique = e.trade_price.as_ref()?.unique_name.as_ref()?;
                let typed = e.custom_name.as_deref().unwrap_or_default();
                (!unique.eq_ignore_ascii_case(typed.trim())).then(|| unique.clone())
            }),
        base_type: item.and_then(|i| i.base_type.clone()),
        fallback_icon: icon_ref(e.category),
        icon_url: e.icon_url,
        price: e.value.map(|v| format_price(v.exalted, v.divine)),
        price_exact: e.value.map(|v| match v.source {
            ValueSource::TradeLink => format!(
                "{}, the median of the 5 cheapest instant buyout listings{}",
                exact_price(v.exalted),
                e.trade_price.as_ref().map_or_default(listings_on_link)
            ),
            ValueSource::Catalogue => exact_price(v.exalted),
            ValueSource::Market => format!("{}, from trade listings", exact_price(v.exalted)),
            ValueSource::Craft => format!(
                "{}, the expected craft cost: nobody is selling one",
                exact_price(v.exalted)
            ),
        }),
        stale: e.value.is_some_and(|v| v.source == ValueSource::Catalogue)
            && item.is_some_and(|i| i.price_stale),
        estimated: e.value.is_some_and(|v| v.source == ValueSource::Craft),
        name_required: item.is_none(),
        custom_name: e.custom_name.unwrap_or_default(),
        display_name: e.display_name,
        // A trade search, a catalogue item or a 21/20 gem has a history (ADR 0020).
        history_url: (e.item.is_some()
            || is_gem
            || e.trade_link
                .as_deref()
                .is_some_and(|url| TradeSearchLink::parse(url).is_ok()))
        .then(|| format!("/groups/{group_id}/entries/{}/history", e.id.as_uuid())),
        trade_link: e.trade_link,
        trade_note: e.trade_price.as_ref().filter(|_| open).and_then(trade_note),
        notes: e.notes,
        gem_craft: e.gem_craft.filter(|_| open).map(GemCraftNote::from),
        added_by: e.added_by_name,
        up_to: (queued && index > 0).then(|| index - 1),
        down_to: (queued && index + 1 < len).then_some(index + 1),
    }
}

/// " of the N on the trade link", for the price's hover text.
fn listings_on_link(p: &TradeLinkPrice) -> String {
    let league = p.league.as_ref().map_or_default(|l| format!(" in {l}"));
    format!(" of the {} on the trade link{league}", p.listings)
}

/// Why a trade link gives no price, shown next to the link.
fn trade_note(p: &TradeLinkPrice) -> Option<String> {
    Some(match p.problem.as_ref()? {
        TradeLinkProblem::NotASearch => "not a trade site search, so not priced".to_string(),
        TradeLinkProblem::NotSearched => "price pending".to_string(),
        TradeLinkProblem::NoTracker => {
            "no price service set up: trade links are not priced".to_string()
        }
        TradeLinkProblem::Dormant => "price paused: nobody has looked at it lately".to_string(),
        TradeLinkProblem::Ended => "search ended on the tracker: no price".to_string(),
        TradeLinkProblem::NotTracked => {
            "not tracked: the price service refused this link".to_string()
        }
        TradeLinkProblem::TooOld => "price too old to show".to_string(),
        TradeLinkProblem::OtherCurrency => "priced in a currency the board can't show".to_string(),
        TradeLinkProblem::TrackerUnavailable => "tracker unavailable: no price".to_string(),
        TradeLinkProblem::Unrecognised => "tracker answer not understood: no price".to_string(),
        TradeLinkProblem::Expired => "search expired or unreadable: no price".to_string(),
        TradeLinkProblem::NoListings => "no instant buyout listings".to_string(),
        TradeLinkProblem::NoRates { league } => {
            format!("no {league} currency prices to convert listings: no price")
        }
    })
}

/// Price an entry's trade link in the background once it is added or
/// changed; a finished search updates open boards (`PricesRefreshed`).
fn spawn_link_lookup(state: &AppState, link: Option<&str>) {
    let Some(link) = link.map(str::trim).filter(|l| !l.is_empty()) else {
        return;
    };
    let (Some(links), link) = (state.trade_links.clone(), link.to_string()) else {
        return;
    };
    tokio::spawn(async move {
        if let Err(e) = links.refresh_one(&link).await {
            tracing::warn!(error = %e, "trade link lookup failed");
        }
    });
}

#[derive(Template)]
#[template(path = "partials/board.html")]
pub struct BoardFragment {
    pub board: BoardRows,
}

#[derive(Template)]
#[template(path = "partials/add_item_results.html")]
pub struct AddResultsFragment {
    pub id: String,
    pub add_query: String,
    pub add_results: Vec<AddResultRow>,
    pub min_query_len: usize,
}

// ---------------------------------------------------------------------------
// Group page
// ---------------------------------------------------------------------------

/// Errors shown on a re-rendered group page.
#[derive(Default)]
pub struct PageErrors {
    pub group: Option<String>,
    pub queue: Option<String>,
    /// The overlay link just made. It is shown once, in this response only.
    pub overlay_link: Option<String>,
    /// Show the overlay settings in the page instead of loading them later.
    pub overlay_open: bool,
}

async fn add_results(
    state: &AppState,
    league: &League,
    query: &str,
) -> Result<Vec<AddResultRow>, AppError> {
    Ok(state
        .items
        .search(league, query)
        .await?
        .into_iter()
        .map(AddResultRow::from)
        .collect())
}

/// A signed-in user's board load keeps the searches of its links and 21/20
/// gems alive on the tracker (ADR 0018), after the page is on its way. Live
/// pushes don't come through here.
fn report_board_load(state: &AppState, viewer: Option<&UserId>, board: &BoardView) {
    let (Some(views), Some(user)) = (&state.views, viewer) else {
        return;
    };
    let shown = || board.queued.iter().chain(&board.staged);
    let urls: Vec<String> = shown().filter_map(|e| e.trade_link.clone()).collect();
    let gems: Vec<GemTarget> = shown()
        .filter_map(|e| GemTarget::from_entry_name(e.custom_name.as_deref()?))
        .collect();
    if urls.is_empty() && gems.is_empty() {
        return;
    }
    let (views, user, league) = (views.clone(), user.clone(), board.league.clone());
    tokio::spawn(async move { views.board_loaded(&user, &league, &urls, &gems).await });
}

/// Render the full group page with the given status.
pub async fn render_group_page(
    state: &AppState,
    group_id: &GroupId,
    user: Option<AuthenticatedUser>,
    status: StatusCode,
    errors: PageErrors,
    add_query: String,
) -> Response {
    let viewer = user.as_ref().map(|u| u.user_id.clone());
    let view = match state.groups.view(group_id, viewer.as_ref()).await {
        Ok(v) => v,
        Err(e) => return AppError::from(e).into_response(),
    };
    let board = match state
        .queue
        .board(group_id, viewer.as_ref(), RECENT_PURCHASED)
        .await
    {
        Ok(b) => {
            report_board_load(state, viewer.as_ref(), &b);
            BoardRows::from_view(b, errors.queue)
        }
        Err(e) => return AppError::from(e).into_response(),
    };
    let results = if board.can_modify && !add_query.is_empty() {
        match add_results(state, &view.league, &add_query).await {
            Ok(r) => r,
            Err(e) => return e.into_response(),
        }
    } else {
        vec![]
    };
    let mut page = GroupPage::from_view(view, user, errors.group, board, add_query, results);
    page.invite_base = state.invite_base.clone();
    if let Some(panel) = &mut page.overlay {
        panel.link = errors
            .overlay_link
            .map(|token| format!("{}/overlay/{token}", state.invite_base));
        panel.open = errors.overlay_open || panel.link.is_some();
        if panel.open {
            let settings = panel.state.settings;
            panel.preview = overlay::preview(state, group_id, &page.league, settings).await;
        }
    }
    if page.is_owner {
        page.leagues = state.leagues.selectable().await;
    }
    let mut res = (status, render_template(&page)).into_response();
    if page.overlay.as_ref().is_some_and(|o| o.link.is_some()) {
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

/// `GET /groups/{id}/overlay`: the owner's overlay settings. With `FX-Request`
/// it returns only the card, which the group page loads after first paint.
pub async fn overlay_settings(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let (overlay, league) = match state.groups.view(&group_id, Some(&user.user_id)).await {
        Ok(view) => (view.overlay, view.league),
        Err(e) => return AppError::from(e).into_response(),
    };
    if overlay.is_none() {
        return AppError(StatusCode::FORBIDDEN, "insufficient permission".into()).into_response();
    }
    if !is_fixi(&headers) {
        let errors = PageErrors {
            overlay_open: true,
            ..PageErrors::default()
        };
        return render_group_page(
            &state,
            &group_id,
            Some(user),
            StatusCode::OK,
            errors,
            String::new(),
        )
        .await;
    }
    let mut panel = overlay.map(OverlayPanel::new);
    if let Some(panel) = &mut panel {
        let settings = panel.state.settings;
        panel.preview = overlay::preview(&state, &group_id, &league, settings).await;
    }
    render_template(&OverlayFragment {
        id: id.to_string(),
        overlay: panel,
    })
}

#[derive(serde::Deserialize, Default)]
pub struct GroupQuery {
    #[serde(default)]
    pub q: String,
}

/// `GET /groups/{id}`: the group page. With `FX-Request` it returns only the
/// add-item search results for `q`.
pub async fn view_group(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(params): Query<GroupQuery>,
) -> Response {
    let user = user.map(|Extension(u)| u);
    let group_id = GroupId::from_uuid(id);
    let query = params.q.trim().to_string();

    if is_fixi(&headers) {
        // Search results carry add buttons, so they're for members only.
        let viewer = user.as_ref().map(|u| u.user_id.clone());
        let access = match state.queue.access(&group_id, viewer.as_ref()).await {
            Ok(a) => a,
            Err(e) => return AppError::from(e).into_response(),
        };
        let results = if access.can_modify {
            match add_results(&state, &access.league, &query).await {
                Ok(r) => r,
                Err(e) => return e.into_response(),
            }
        } else {
            vec![]
        };
        return render_template(&AddResultsFragment {
            id: id.to_string(),
            add_query: query,
            add_results: results,
            min_query_len: MIN_QUERY_LEN,
        });
    }

    render_group_page(
        &state,
        &group_id,
        user,
        StatusCode::OK,
        PageErrors::default(),
        query,
    )
    .await
}

/// Re-render after a group-level action failed (used by group handlers).
pub async fn group_error_page(
    state: &AppState,
    group_id: &GroupId,
    user: AuthenticatedUser,
    err: GroupServiceError,
) -> Response {
    if matches!(
        err,
        GroupServiceError::NotFound | GroupServiceError::Internal(_)
    ) {
        return AppError::from(err).into_response();
    }
    let errors = PageErrors {
        group: Some(err.to_string()),
        ..PageErrors::default()
    };
    render_group_page(
        state,
        group_id,
        Some(user),
        group_error_status(&err),
        errors,
        String::new(),
    )
    .await
}

// ---------------------------------------------------------------------------
// Queue actions
// ---------------------------------------------------------------------------

fn queue_error_status(err: &QueueServiceError) -> StatusCode {
    match err {
        QueueServiceError::GroupNotFound => StatusCode::NOT_FOUND,
        QueueServiceError::NotAMember => StatusCode::FORBIDDEN,
        QueueServiceError::Queue(QueueError::EditPurchased) => StatusCode::CONFLICT,
        QueueServiceError::ItemNotFound | QueueServiceError::Queue(_) => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        QueueServiceError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl From<QueueServiceError> for AppError {
    fn from(err: QueueServiceError) -> Self {
        let status = queue_error_status(&err);
        if let QueueServiceError::Internal(msg) = &err {
            tracing::error!("queue service error: {msg}");
            return AppError(status, "internal error".to_string());
        }
        AppError(status, err.to_string())
    }
}

/// Respond to a queue action: board fragment for fixi, redirect or full page otherwise.
async fn respond(
    state: &AppState,
    headers: &HeaderMap,
    user: AuthenticatedUser,
    group_id: GroupId,
    anchor: &str,
    result: Result<(), QueueServiceError>,
) -> Response {
    let (status, error) = match result {
        Ok(()) => (StatusCode::OK, None),
        Err(e @ (QueueServiceError::GroupNotFound | QueueServiceError::Internal(_))) => {
            return AppError::from(e).into_response();
        }
        Err(e) => (queue_error_status(&e), Some(e.to_string())),
    };

    if !is_fixi(headers) {
        if error.is_none() {
            return Redirect::to(&format!("/groups/{}#{anchor}", group_id.as_uuid()))
                .into_response();
        }
        let errors = PageErrors {
            queue: error,
            ..PageErrors::default()
        };
        return render_group_page(state, &group_id, Some(user), status, errors, String::new())
            .await;
    }

    match state
        .queue
        .board(&group_id, Some(&user.user_id), RECENT_PURCHASED)
        .await
    {
        Ok(board) => (
            status,
            render_template(&BoardFragment {
                board: BoardRows::from_view(board, error),
            }),
        )
            .into_response(),
        Err(e) => AppError::from(e).into_response(),
    }
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

#[derive(serde::Deserialize)]
pub struct AddEntryForm {
    pub poe_item_id: Option<String>,
    pub custom_name: Option<String>,
    pub trade_link: Option<String>,
    pub notes: Option<String>,
    #[serde(default)]
    pub destination: String,
}

pub async fn add_entry(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(form): Form<AddEntryForm>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let poe_item_id = match non_empty(form.poe_item_id).map(|s| Uuid::parse_str(s.trim())) {
        None => None,
        Some(Ok(uuid)) => Some(PoeItemId::from_uuid(uuid)),
        Some(Err(_)) => {
            return respond(
                &state,
                &headers,
                user,
                group_id,
                "queue",
                Err(QueueServiceError::ItemNotFound),
            )
            .await;
        }
    };
    let destination = match form.destination.as_str() {
        "staging" => Destination::Staging,
        _ => Destination::Queue,
    };
    let anchor = match destination {
        Destination::Staging => "staging",
        Destination::Queue => "queue",
    };
    let custom_name = non_empty(form.custom_name);
    let lookup_name = custom_name.clone();
    let trade_link = non_empty(form.trade_link);
    let lookup_link = trade_link.clone();
    let entry = NewEntry {
        poe_item_id,
        custom_name,
        trade_link,
        notes: non_empty(form.notes),
        destination,
    };
    let result = state
        .queue
        .add(&user.user_id, &group_id, entry)
        .await
        .map(|_| ());
    if result.is_ok() {
        spawn_lookup(&state, &user.user_id, &group_id, lookup_name.as_deref());
        spawn_link_lookup(&state, lookup_link.as_deref());
    }
    respond(&state, &headers, user, group_id, anchor, result).await
}

/// `POST /groups/{id}/entries/{entry}/{action}` for promote, demote, purchase and remove.
pub async fn entry_action(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path((id, entry, action)): Path<(Uuid, Uuid, String)>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let entry = QueueItemId::from_uuid(entry);
    let queue = &state.queue;
    let (result, anchor) = match action.as_str() {
        "promote" => (
            queue.promote(&user.user_id, &group_id, &entry).await,
            "queue",
        ),
        "demote" => (
            queue.demote(&user.user_id, &group_id, &entry).await,
            "staging",
        ),
        "purchase" => (
            queue.mark_purchased(&user.user_id, &group_id, &entry).await,
            "purchased",
        ),
        "remove" => (
            queue.remove(&user.user_id, &group_id, &entry).await,
            "queue",
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    respond(&state, &headers, user, group_id, anchor, result).await
}

#[derive(serde::Deserialize)]
pub struct MoveForm {
    /// 0-based index in the queue; the end when missing.
    pub to: Option<usize>,
    /// Target list: `queued` (the default, as up/down buttons send no
    /// status), `staged` or `purchased`.
    pub status: Option<String>,
}

/// `POST /groups/{id}/entries/{entry}/move`: reorder within the queue, or
/// move to another list (drag-and-drop).
pub async fn move_entry(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path((id, entry)): Path<(Uuid, Uuid)>,
    Form(form): Form<MoveForm>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let target = match form.status.as_deref().unwrap_or("queued").parse() {
        Ok(t) => t,
        Err(e) => return AppError(StatusCode::UNPROCESSABLE_ENTITY, e).into_response(),
    };
    let anchor = match target {
        QueueStatus::Queued => "queue",
        QueueStatus::Staged => "staging",
        QueueStatus::Purchased => "purchased",
    };
    let result = state
        .queue
        .move_entry(
            &user.user_id,
            &group_id,
            &QueueItemId::from_uuid(entry),
            target,
            form.to.unwrap_or(usize::MAX),
        )
        .await;
    respond(&state, &headers, user, group_id, anchor, result).await
}

#[derive(serde::Deserialize)]
pub struct EditForm {
    pub custom_name: Option<String>,
    pub trade_link: Option<String>,
    pub notes: Option<String>,
}

pub async fn edit_entry(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path((id, entry)): Path<(Uuid, Uuid)>,
    Form(form): Form<EditForm>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let lookup_name = form.custom_name.clone();
    let lookup_link = form.trade_link.clone();
    let edit = EntryEdit {
        custom_name: form.custom_name,
        trade_link: form.trade_link,
        notes: form.notes,
    };
    let result = state
        .queue
        .edit(
            &user.user_id,
            &group_id,
            &QueueItemId::from_uuid(entry),
            edit,
        )
        .await;
    if result.is_ok() {
        spawn_lookup(&state, &user.user_id, &group_id, lookup_name.as_deref());
        spawn_link_lookup(&state, lookup_link.as_deref());
    }
    respond(&state, &headers, user, group_id, "queue", result).await
}
