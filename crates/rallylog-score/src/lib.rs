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
    pub court_consistent: bool,
}

const TARGET_SCORE: u8 = 21;
const SCORE_CAP: u8 = 30;
const MIN_WIN_MARGIN: u8 = 2;

const fn expected_court(server_score: u8) -> ServeCourt {
    if server_score.is_multiple_of(2) {
        ServeCourt::Right
    } else {
        ServeCourt::Left
    }
}

const fn is_winning_score(winner: u8, loser: u8) -> bool {
    winner >= SCORE_CAP
        || (winner >= TARGET_SCORE && winner.saturating_sub(loser) >= MIN_WIN_MARGIN)
}

const fn infer_last_rally(score: GameScore) -> Outcome {
    let near_would_win = is_winning_score(score.near.saturating_add(1), score.far);
    let far_would_win = is_winning_score(score.far.saturating_add(1), score.near);

    match (near_would_win, far_would_win) {
        (true, false) => Outcome::Won,
        (false, true) => Outcome::Lost,
        (true, true) | (false, false) => Outcome::Unknown,
    }
}

/// Score a single badminton game from the sequence of serves that start each rally.
#[must_use]
pub fn score_game(serves: &[ServeObservation]) -> Vec<ScoredRally> {
    if serves.is_empty() {
        return Vec::new();
    }

    let mut score = GameScore::default();
    let mut results = Vec::with_capacity(serves.len());

    for (i, current) in serves.iter().enumerate() {
        let server_score = match current.server {
            Side::Near => score.near,
            Side::Far => score.far,
        };
        let court_consistent = current.court == expected_court(server_score);

        let outcome = match serves.get(i + 1) {
            Some(next) if next.server == current.server && next.court == current.court => {
                Outcome::Let
            }
            Some(next) => match next.server {
                Side::Near => Outcome::Won,
                Side::Far => Outcome::Lost,
            },
            None => infer_last_rally(score),
        };

        match outcome {
            Outcome::Won => score.near = score.near.saturating_add(1),
            Outcome::Lost => score.far = score.far.saturating_add(1),
            Outcome::Let | Outcome::Unknown => {}
        }

        results.push(ScoredRally {
            outcome,
            score_after: score,
            court_consistent,
        });
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a consistent sequence of serve observations from `initial_server` and the
    /// winner of each rally before the final rally. Returns `prior_winners.len() + 1` serves.
    fn serves_from_prior_winners(
        initial_server: Side,
        prior_winners: &[Side],
    ) -> Vec<ServeObservation> {
        let mut score = GameScore::default();
        let mut serves = Vec::with_capacity(prior_winners.len() + 1);
        serves.push(ServeObservation {
            server: initial_server,
            court: ServeCourt::Right,
        });

        for &winner in prior_winners {
            let server_score = match winner {
                Side::Near => {
                    score.near += 1;
                    score.near
                }
                Side::Far => {
                    score.far += 1;
                    score.far
                }
            };
            serves.push(ServeObservation {
                server: winner,
                court: expected_court(server_score),
            });
        }

        serves
    }

    #[test]
    fn empty_input_returns_empty_vec() {
        assert_eq!(score_game(&[]), Vec::new());
    }

    #[test]
    fn full_21_15_game() {
        let mut prior_winners = Vec::new();
        // Alternate points up to 15-15, then Near takes 5 in a row to reach 20-15.
        for _ in 0..15 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }
        prior_winners.extend([Side::Near; 5]);

        let serves = serves_from_prior_winners(Side::Near, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 36);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored[0],
            ScoredRally {
                outcome: Outcome::Won,
                score_after: GameScore { near: 1, far: 0 },
                court_consistent: true,
            }
        );
        assert_eq!(
            scored[1],
            ScoredRally {
                outcome: Outcome::Lost,
                score_after: GameScore { near: 1, far: 1 },
                court_consistent: true,
            }
        );
        assert_eq!(
            scored[34],
            ScoredRally {
                outcome: Outcome::Won,
                score_after: GameScore { near: 20, far: 15 },
                court_consistent: true,
            }
        );
        assert_eq!(
            scored[35],
            ScoredRally {
                outcome: Outcome::Won,
                score_after: GameScore { near: 21, far: 15 },
                court_consistent: true,
            }
        );
    }

    #[test]
    fn let_keeps_score_unchanged() {
        let serves = [
            // 0-0: Near serves Right, repeated -> Let
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Right,
            },
            // 0-0: Near serves Right, wins -> 1-0
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Right,
            },
            // 1-0: Near serves Left, repeated -> Let
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Left,
            },
            // 1-0: Near serves Left, loses -> 1-1
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Left,
            },
            // 1-1: Far serves Left, last rally (neither at game point) -> Unknown
            ServeObservation {
                server: Side::Far,
                court: ServeCourt::Left,
            },
        ];

        let scored = score_game(&serves);
        assert_eq!(
            scored,
            vec![
                ScoredRally {
                    outcome: Outcome::Let,
                    score_after: GameScore { near: 0, far: 0 },
                    court_consistent: true,
                },
                ScoredRally {
                    outcome: Outcome::Won,
                    score_after: GameScore { near: 1, far: 0 },
                    court_consistent: true,
                },
                ScoredRally {
                    outcome: Outcome::Let,
                    score_after: GameScore { near: 1, far: 0 },
                    court_consistent: true,
                },
                ScoredRally {
                    outcome: Outcome::Lost,
                    score_after: GameScore { near: 1, far: 1 },
                    court_consistent: true,
                },
                ScoredRally {
                    outcome: Outcome::Unknown,
                    score_after: GameScore { near: 1, far: 1 },
                    court_consistent: true,
                },
            ]
        );
    }

    #[test]
    fn last_rally_at_20_18_infers_near_win() {
        let mut prior_winners = Vec::new();
        for _ in 0..18 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }
        prior_winners.extend([Side::Near; 2]);

        let serves = serves_from_prior_winners(Side::Far, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 39);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored.last().copied(),
            Some(ScoredRally {
                outcome: Outcome::Won,
                score_after: GameScore { near: 21, far: 18 },
                court_consistent: true,
            })
        );
    }

    #[test]
    fn last_rally_at_18_20_infers_far_win() {
        let mut prior_winners = Vec::new();
        for _ in 0..18 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }
        prior_winners.extend([Side::Far; 2]);

        let serves = serves_from_prior_winners(Side::Near, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 39);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored.last().copied(),
            Some(ScoredRally {
                outcome: Outcome::Lost,
                score_after: GameScore { near: 18, far: 21 },
                court_consistent: true,
            })
        );
    }

    #[test]
    fn deuce_22_20_finish() {
        let mut prior_winners = Vec::new();
        for _ in 0..20 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }
        // 20-20 -> 21-20; last rally is at 21-20 so Near wins 22-20.
        prior_winners.push(Side::Near);

        let serves = serves_from_prior_winners(Side::Near, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 42);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored.last().copied(),
            Some(ScoredRally {
                outcome: Outcome::Won,
                score_after: GameScore { near: 22, far: 20 },
                court_consistent: true,
            })
        );
    }

    #[test]
    fn twenty_nine_all_gives_unknown() {
        let mut prior_winners = Vec::new();
        for _ in 0..29 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }

        let serves = serves_from_prior_winners(Side::Near, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 59);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored.last().copied(),
            Some(ScoredRally {
                outcome: Outcome::Unknown,
                score_after: GameScore { near: 29, far: 29 },
                court_consistent: true,
            })
        );
    }

    #[test]
    fn cap_at_30_from_29_28_infers_win() {
        let mut prior_winners = Vec::new();
        for _ in 0..28 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }
        prior_winners.push(Side::Near);

        let serves = serves_from_prior_winners(Side::Near, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 58);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored.last().copied(),
            Some(ScoredRally {
                outcome: Outcome::Won,
                score_after: GameScore { near: 30, far: 28 },
                court_consistent: true,
            })
        );
    }

    #[test]
    fn recording_cut_off_at_10_8_gives_unknown() {
        let mut prior_winners = Vec::new();
        for _ in 0..8 {
            prior_winners.push(Side::Near);
            prior_winners.push(Side::Far);
        }
        prior_winners.extend([Side::Near; 2]);

        let serves = serves_from_prior_winners(Side::Near, &prior_winners);
        let scored = score_game(&serves);

        assert_eq!(scored.len(), 19);
        assert!(scored.iter().all(|r| r.court_consistent));
        assert_eq!(
            scored.last().copied(),
            Some(ScoredRally {
                outcome: Outcome::Unknown,
                score_after: GameScore { near: 10, far: 8 },
                court_consistent: true,
            })
        );
    }

    #[test]
    fn court_inconsistency_is_reported_without_changing_outcome() {
        let serves = [
            // 0-0: Near should serve Right, but Left is observed -> inconsistent.
            // Next serve is Near from Right (different court), so Near still wins -> 1-0.
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Left,
            },
            // 1-0: Near should serve Left, but Right is observed -> inconsistent.
            // Next serve is Far, so Far wins -> 1-1.
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Right,
            },
            // 1-1: Far serves Left -> consistent. Next serve is Near, so Near wins -> 2-1.
            ServeObservation {
                server: Side::Far,
                court: ServeCourt::Left,
            },
            // 2-1: Near serves Right -> consistent. Last rally -> Unknown.
            ServeObservation {
                server: Side::Near,
                court: ServeCourt::Right,
            },
        ];

        let scored = score_game(&serves);
        assert_eq!(
            scored,
            vec![
                ScoredRally {
                    outcome: Outcome::Won,
                    score_after: GameScore { near: 1, far: 0 },
                    court_consistent: false,
                },
                ScoredRally {
                    outcome: Outcome::Lost,
                    score_after: GameScore { near: 1, far: 1 },
                    court_consistent: false,
                },
                ScoredRally {
                    outcome: Outcome::Won,
                    score_after: GameScore { near: 2, far: 1 },
                    court_consistent: true,
                },
                ScoredRally {
                    outcome: Outcome::Unknown,
                    score_after: GameScore { near: 2, far: 1 },
                    court_consistent: true,
                },
            ]
        );
    }
}
