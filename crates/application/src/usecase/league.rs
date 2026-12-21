use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::league::League;
use tracing::warn;

use crate::port::inbound::league::QueryLeagues;
use crate::port::outbound::league_repo::{KnownLeague, LeagueRepository};

pub struct LeagueUseCase {
    leagues: Arc<dyn LeagueRepository>,
    /// `POE_LEAGUE`: overrides the current softcore league as the default.
    configured: Option<League>,
}

impl LeagueUseCase {
    pub fn new(leagues: Arc<dyn LeagueRepository>, configured: Option<League>) -> Self {
        Self {
            leagues,
            configured,
        }
    }

    async fn known(&self) -> Vec<KnownLeague> {
        self.leagues.list().await.unwrap_or_else(|e| {
            warn!(error = %e, "could not read leagues; using the default only");
            vec![]
        })
    }
}

/// The running softcore league, else any running league.
fn current_softcore(known: &[KnownLeague]) -> Option<League> {
    let current = || known.iter().filter(|k| k.is_current);
    current()
        .find(|k| !k.league.is_hardcore())
        .or_else(|| current().next())
        .map(|k| k.league.clone())
}

#[async_trait]
impl QueryLeagues for LeagueUseCase {
    async fn default_league(&self) -> League {
        self.known_default().await.unwrap_or_else(League::standard)
    }

    async fn known_default(&self) -> Option<League> {
        if let Some(l) = &self.configured {
            return Some(l.clone());
        }
        current_softcore(&self.known().await)
    }

    async fn selectable(&self) -> Vec<League> {
        let known = self.known().await;
        let mut leagues: Vec<League> = known
            .into_iter()
            .filter(|k| k.is_current || k.league.is_permanent())
            .map(|k| k.league)
            .collect();
        // Running leagues first, softcore before hardcore.
        leagues.sort_by_key(|l| (l.is_permanent(), l.is_hardcore()));
        let default = self.default_league().await;
        if !leagues.contains(&default) {
            leagues.insert(0, default);
        }
        leagues
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::testing::MemLeagues;

    fn l(name: &str) -> League {
        League::new(name).unwrap()
    }

    fn known(names: &[(&str, bool)]) -> Arc<MemLeagues> {
        let list = names
            .iter()
            .map(|(n, current)| KnownLeague {
                league: l(n),
                is_current: *current,
            })
            .collect();
        Arc::new(MemLeagues {
            known: Mutex::new(list),
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn offers_running_leagues_then_permanent_ones() {
        let repo = known(&[
            ("Runes of Aldur", false),
            ("HC Conquerors", true),
            ("Conquerors", true),
            ("Standard", false),
            ("Hardcore", false),
        ]);
        let uc = LeagueUseCase::new(repo, None);
        assert_eq!(uc.default_league().await, l("Conquerors"));
        assert_eq!(
            uc.selectable().await,
            vec![
                l("Conquerors"),
                l("HC Conquerors"),
                l("Standard"),
                l("Hardcore")
            ]
        );
    }

    #[tokio::test]
    async fn configured_league_wins_and_is_always_offered() {
        let repo = known(&[("Conquerors", true), ("Standard", false)]);
        let uc = LeagueUseCase::new(repo, Some(l("Runes of Aldur")));
        assert_eq!(uc.default_league().await, l("Runes of Aldur"));
        assert_eq!(uc.selectable().await[0], l("Runes of Aldur"));
    }

    #[tokio::test]
    async fn without_data_falls_back_to_standard() {
        let uc = LeagueUseCase::new(known(&[]), None);
        assert_eq!(uc.known_default().await, None);
        assert_eq!(uc.default_league().await, League::standard());
        assert_eq!(uc.selectable().await, vec![League::standard()]);
    }
}
