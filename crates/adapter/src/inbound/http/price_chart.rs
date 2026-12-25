//! Price history charts of an entry: its trade search's (ADR 0018, from the tracker's history; ADR 0016 is superseded), else its catalogue
//! item's (ADR 0020, from `PoE2` Scout's), else a 21/20 gem's buy price (the tracker's): inline SVG drawn on the server, loaded when a card opens.

use std::fmt::Write as _;

use askama::Template;
use axum::extract::{Extension, Path, State};
use axum::response::Response;
use uuid::Uuid;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::QueryGroups;
use poe_queue_application::port::inbound::price_history::{
    EntryHistory, HistoryNote, HistoryRange, HistorySource, ViewPriceHistory,
};
use poe_queue_application::port::inbound::queue::QueueServiceError;
use poe_queue_application::port::outbound::tracker::{HistoryPoint, PriceUnit, TrackedOutcome};
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::value::MOST_SHOWN_EXALTED;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::time::{Timestamp, now, to_display_string, to_unix_seconds};

use super::error::AppError;
use super::pages::render_template;
use crate::state::AppState;

/// Priced points drawn at most, per chart: thinned by time bucket.
const MAX_POINTS: usize = 100;
const DAY: i64 = 86_400;

#[derive(Clone, Copy)]
enum Size {
    Card,
    Detail,
}

impl Size {
    fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Card => (240, 64),
            Self::Detail => (640, 200),
        }
    }

    /// The shortest stretch a drawn point may stand for, in seconds: the
    /// detail view keeps a point a day at least.
    fn shortest_bucket(self) -> i64 {
        match self {
            Self::Card => 1,
            Self::Detail => DAY,
        }
    }
}

pub struct Change {
    pub text: String,
}

/// A chart ready to draw. Coordinates are in the SVG's own units.
pub struct ChartView {
    /// The entry has a trade search, a catalogue item or a 21/20 gem to chart.
    pub chartable: bool,
    source: HistorySource,
    unit: PriceUnit,
    pub has_history: bool,
    pub has_points: bool,
    /// Why there is nothing to draw, when the price service is the reason.
    pub note: Option<&'static str>,
    pub width: u32,
    pub height: u32,
    /// Runs of priced points, as path data.
    pub lines: Vec<String>,
    /// A priced point with no neighbour, as `(x, y)`.
    pub dots: Vec<(f64, f64)>,
    /// Stretches with nothing listed, as `(x, width)`.
    pub bands: Vec<(f64, f64)>,
    /// Where the search stopped existing.
    pub ends: Vec<f64>,
    pub caption: String,
    pub change_24h: Option<Change>,
    pub change_7d: Option<Change>,
}

/// Percentages past this are shown as "over" it, so a garbage price can't
/// print a number hundreds of digits long.
const MOST_PERCENT: f64 = 1e6;

fn change(c: Option<f64>) -> Option<Change> {
    let c = c.filter(|c| c.is_finite())?;
    let pct = (c * 100.0).round();
    let over = |p: f64| {
        if p > MOST_PERCENT {
            format!(">{MOST_PERCENT}")
        } else {
            p.to_string()
        }
    };
    let text = if pct > 0.0 {
        format!("\u{25b2} {}%", over(pct))
    } else if pct < 0.0 {
        format!("\u{25bc} {}%", over(-pct))
    } else {
        "unchanged".to_string()
    };
    Some(Change { text })
}

const fn unit_label(unit: PriceUnit) -> &'static str {
    match unit {
        PriceUnit::Base => "ex",
        PriceUnit::Divine => "div",
    }
}

fn note_text(note: HistoryNote) -> &'static str {
    match note {
        HistoryNote::NoTracker => "No price service is set up, so there is no price history.",
        HistoryNote::NotTracked => {
            "The price service isn't tracking this search yet, so there is no price history."
        }
        HistoryNote::UnknownSearch => "The price service doesn't know this search.",
        HistoryNote::Unavailable => "The price service didn't answer: no price history for now.",
        HistoryNote::NoCatalogueId => "No price history for this item yet.",
        HistoryNote::CatalogueUnavailable => {
            "The price source didn't answer: no price history for now."
        }
    }
}

/// A short amount: whole numbers from 100, one decimal from 10, else two.
fn amount(v: f64) -> String {
    if !v.is_finite() || v < 0.0 {
        return "n/a".to_string();
    }
    if v > MOST_SHOWN_EXALTED {
        return format!(">{MOST_SHOWN_EXALTED}");
    }
    let text = if v >= 100.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    };
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        values[n / 2 - 1] + (values[n / 2] - values[n / 2 - 1]) / 2.0
    }
}

/// Seconds as a float. Spans past 68 years stop growing, which no chart
/// of a league's history reaches.
fn as_f64(seconds: i64) -> f64 {
    f64::from(i32::try_from(seconds).unwrap_or(i32::MAX))
}

/// A priced point on the chart: when (Unix seconds), how much, and which
/// unbroken run.
#[derive(Clone)]
struct Dot {
    t: i64,
    v: f64,
    run: usize,
}

/// Thin to at most `MAX_POINTS` by taking the median of each time bucket,
/// never joining two runs. A bucket is at least `shortest` seconds long.
fn thin(dots: Vec<Dot>, start: i64, end: i64, shortest: i64) -> Vec<Dot> {
    if dots.len() <= MAX_POINTS {
        return dots;
    }
    let buckets = i64::try_from(MAX_POINTS).unwrap_or(i64::MAX);
    let width = ((end - start) / buckets).max(shortest).max(1);
    let key = |d: &Dot| {
        let bucket = usize::try_from((d.t - start) / width).unwrap_or(0);
        (d.run, bucket.min(MAX_POINTS - 1))
    };
    let mut out: Vec<Dot> = Vec::new();
    for group in dots.chunk_by(|a, b| key(a) == key(b)) {
        let count = i64::try_from(group.len()).unwrap_or(1);
        let mut values: Vec<f64> = group.iter().map(|d| d.v).collect();
        out.push(Dot {
            t: group.iter().map(|d| d.t).sum::<i64>() / count,
            v: median(&mut values),
            run: group[0].run,
        });
    }
    out
}

/// Priced points as `Dot`s, a new run after every point that isn't priced.
fn priced_dots(points: &[HistoryPoint]) -> Vec<Dot> {
    let mut dots = Vec::new();
    let (mut run, mut broken) = (0, false);
    for p in points {
        // A price that isn't a number can't be drawn: it breaks the run, as an unpriced point does.
        let value = match (p.outcome, p.median) {
            (TrackedOutcome::Priced, Some(m)) => Some(m),
            _ => None,
        };
        let Some(v) = value.filter(|v| (0.0..=MOST_SHOWN_EXALTED).contains(v)) else {
            broken = true;
            continue;
        };
        if broken {
            run += 1;
            broken = false;
        }
        dots.push(Dot {
            t: to_unix_seconds(p.at),
            v,
            run,
        });
    }
    dots
}

/// One decimal is all the picture shows; it keeps the markup short.
fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Where the picture puts time (across `width`) and price (down `height`).
struct Scale {
    start: i64,
    span: i64,
    width: f64,
    height: f64,
    low: f64,
    high: f64,
}

impl Scale {
    fn x(&self, t: i64) -> f64 {
        round1((as_f64(t - self.start) / as_f64(self.span) * self.width).clamp(0.0, self.width))
    }

    fn y(&self, v: f64) -> f64 {
        let pad = 4.0;
        let range = self.high - self.low;
        if range > 0.0 && range.is_finite() {
            let ratio = ((v - self.low) / range).clamp(0.0, 1.0);
            round1(pad + (1.0 - ratio) * (self.height - 2.0 * pad))
        } else {
            self.height / 2.0
        }
    }
}

impl ChartView {
    fn build(history: &EntryHistory, size: Size, at: Timestamp) -> Self {
        let (width, height) = size.dimensions();
        let mut view = Self {
            chartable: history.chartable,
            source: history.source,
            unit: history.unit,
            has_history: history.has_history,
            has_points: !history.points.is_empty(),
            note: history.note.map(note_text),
            width,
            height,
            lines: Vec::new(),
            dots: Vec::new(),
            bands: Vec::new(),
            ends: Vec::new(),
            caption: String::new(),
            change_24h: change(history.change_24h),
            change_7d: change(history.change_7d),
        };
        let points = &history.points;
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return view;
        };
        let start = to_unix_seconds(first.at);
        let end = to_unix_seconds(last.at.max(at)).max(start + 1);

        let latest = points
            .iter()
            .rev()
            .find_map(|p| p.median.filter(|m| (0.0..=MOST_SHOWN_EXALTED).contains(m)));
        let unit = unit_label(history.unit);

        // The caption and the scale come from every priced point; only the
        // line is thinned.
        let all = priced_dots(points);
        let low = all.iter().map(|d| d.v).fold(f64::INFINITY, f64::min);
        let high = all.iter().map(|d| d.v).fold(f64::NEG_INFINITY, f64::max);
        let newest = all.last().map(|d| d.v);
        let scale = Scale {
            start,
            span: end - start,
            width: f64::from(width),
            height: f64::from(height),
            low,
            high,
        };
        view.draw_runs(&thin(all, start, end, size.shortest_bucket()), &scale);
        view.mark_stretches(points, &scale);

        view.caption = match (latest, newest) {
            (None, _) => "No price yet".to_string(),
            (Some(_), None) => "No price in this period".to_string(),
            (Some(_), Some(newest)) => {
                let range = format!("{} to {} {unit}", amount(low), amount(high));
                match last.outcome {
                    TrackedOutcome::Priced => format!("{range}, now {}", amount(newest)),
                    TrackedOutcome::NoListings => format!("{range}, none listed now"),
                    TrackedOutcome::Expired => format!("{range}, search expired"),
                    TrackedOutcome::NoRates => format!("{range}, no rates to price it now"),
                    TrackedOutcome::Unknown => format!("{range}, no price now"),
                }
            }
        };
        view
    }

    fn draw_runs(&mut self, dots: &[Dot], scale: &Scale) {
        for run in dots.chunk_by(|a, b| a.run == b.run) {
            if let [only] = run {
                self.dots.push((scale.x(only.t), scale.y(only.v)));
                continue;
            }
            let path = run
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let cmd = if i == 0 { "M" } else { "L" };
                    format!("{cmd}{} {}", scale.x(d.t), scale.y(d.v))
                })
                .collect::<Vec<_>>()
                .join(" ");
            self.lines.push(path);
        }
    }

    /// Nothing listed runs from its point to the next point that says
    /// otherwise; an expired search is a bar.
    fn mark_stretches(&mut self, points: &[HistoryPoint], scale: &Scale) {
        let mut empty_from: Option<i64> = None;
        for p in points {
            let when = to_unix_seconds(p.at);
            let empty = p.outcome == TrackedOutcome::NoListings;
            match (empty, empty_from) {
                (true, None) => empty_from = Some(when),
                (false, Some(from)) => {
                    self.bands
                        .push((scale.x(from), round1(scale.x(when) - scale.x(from))));
                    empty_from = None;
                }
                _ => {}
            }
            if p.outcome == TrackedOutcome::Expired {
                self.ends.push(scale.x(when));
            }
        }
        if let Some(from) = empty_from {
            self.bands
                .push((scale.x(from), round1(scale.width - scale.x(from))));
        }
    }

    /// Drawn from the catalogue, not the tracker: no listings to count.
    #[must_use]
    pub fn catalogue(&self) -> bool {
        self.source == HistorySource::Catalogue
    }

    /// The prices are in divine, all at the league's rate of now.
    #[must_use]
    pub fn at_todays_rate(&self) -> bool {
        self.catalogue() && self.unit == PriceUnit::Divine
    }

    /// What a screen reader gets in place of the picture.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut text = format!("Price history: {}", self.caption);
        if self.at_todays_rate() {
            text.push_str(", in divine at today's rate for every point");
        }
        for (label, c) in [("24h", &self.change_24h), ("7d", &self.change_7d)] {
            if let Some(c) = c {
                let _ = write!(text, ", {label} {}", c.text);
            }
        }
        text
    }
}

#[derive(Template)]
#[template(path = "partials/price_chart.html")]
pub struct ChartFragment {
    pub c: ChartView,
    pub url: Option<String>,
}

pub struct PointRow {
    pub when: String,
    pub outcome: &'static str,
    pub median: String,
    pub total: u32,
}

#[derive(Template)]
#[template(path = "pages/price_history.html")]
pub struct PriceHistoryPage {
    pub user: Option<AuthenticatedUser>,
    pub id: String,
    pub name: String,
    pub entry_name: String,
    pub c: ChartView,
    /// What the table's prices are in.
    pub unit: &'static str,
    pub rows: Vec<PointRow>,
}

fn not_found(e: QueueServiceError) -> AppError {
    match e {
        QueueServiceError::Queue(QueueError::NotFound) => {
            AppError(axum::http::StatusCode::NOT_FOUND, "entry not found".into())
        }
        e => e.into(),
    }
}

/// `GET /groups/{id}/entries/{entry}/chart`: the card's chart, for fixi.
/// Routed by entry, and open to whoever may see the group, so a search
/// can't be probed from another group.
///
/// # Errors
///
/// Returns an [`AppError`] when the viewer can't see the group or the entry
/// isn't in it.
pub async fn entry_chart(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Path((id, entry)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let viewer = user.map(|Extension(u)| u.user_id);
    let history = state
        .price_history
        .entry_history(
            viewer.as_ref(),
            &GroupId::from_uuid(id),
            &QueueItemId::from_uuid(entry),
            HistoryRange::Week,
        )
        .await
        .map_err(not_found)?;
    Ok(render_template(&ChartFragment {
        c: ChartView::build(&history, Size::Card, now()),
        url: Some(format!("/groups/{id}/entries/{entry}/history")),
    }))
}

/// `GET /groups/{id}/entries/{entry}/history`: the whole history on a page.
///
/// # Errors
///
/// Returns an [`AppError`] when the viewer can't see the group or the entry
/// isn't in it.
pub async fn entry_history_page(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Path((id, entry)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let user = user.map(|Extension(u)| u);
    let viewer = user.as_ref().map(|u| &u.user_id);
    let group_id = GroupId::from_uuid(id);
    let history = state
        .price_history
        .entry_history(
            viewer,
            &group_id,
            &QueueItemId::from_uuid(entry),
            HistoryRange::All,
        )
        .await
        .map_err(not_found)?;
    let view = state.groups.view(&group_id, viewer).await?;
    let rows = history
        .points
        .iter()
        .rev()
        .take(50)
        .map(|p| PointRow {
            when: to_display_string(p.at),
            outcome: match p.outcome {
                TrackedOutcome::Priced => "priced",
                TrackedOutcome::NoListings => "none listed",
                TrackedOutcome::Expired => "search expired",
                TrackedOutcome::NoRates => "no currency rates",
                TrackedOutcome::Unknown => "unknown",
            },
            median: p.median.map_or_default(amount),
            total: p.total,
        })
        .collect();
    Ok(render_template(&PriceHistoryPage {
        user,
        id: id.to_string(),
        name: view.name,
        entry_name: history.entry_name.clone(),
        c: ChartView::build(&history, Size::Detail, now()),
        unit: unit_label(history.unit),
        rows,
    }))
}

#[cfg(test)]
mod fuzz_tests;
