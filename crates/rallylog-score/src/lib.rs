use rallylog_core::model::{Outcome, ServeCourt, Side};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServeObservation {
    pub server: Side,
    pub court: ServeCourt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GameScore {
    pub near: u8,
    pub far: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoredRally {
    pub outcome: Outcome,
    pub score_after: GameScore,
}

#[must_use]
pub fn score_game(_serves: &[ServeObservation]) -> Vec<ScoredRally> {
    todo!()
}
