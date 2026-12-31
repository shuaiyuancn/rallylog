//! Follows the score of a singles game from where the near player stands when
//! each rally starts.
//!
//! Whoever wins a rally serves the next one, from the right court if their own
//! score is even and from the left if it is odd, and the receiver stands
//! diagonally opposite. One look at one player therefore says who serves and
//! whether the server's score is even. No single look is certain, so the whole
//! game is explained at once: [`follow`] finds the course of the game that fits
//! all the looks best, allowing at a price for replayed points, for a rally
//! that was not marked, and for players who lose track of the court.

use rallylog_core::{Outcome, ServeCourt, Side};

const TARGET_SCORE: u8 = 21;
const SCORE_CAP: u8 = 30;
const MIN_WIN_MARGIN: u8 = 2;

// What the unusual costs, in the same unit as the looks: minus the logarithm of
// a probability. Set on four games.
const REPLAYED: f64 = 5.0;
const NOT_MARKED: f64 = 4.0;
const WRONG_COURT: f64 = 5.0;
const UNFINISHED: f64 = 3.0;
const PLAYED_ON: f64 = 8.0;
/// A rally can only be missing in a pause of at least this many seconds.
const ROOM_FOR_RALLY_S: f64 = 10.0;

/// Where the near player stands when a rally starts, as chances.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stance {
    /// That they are about to serve.
    pub serving: f64,
    /// That they are in their right service court.
    pub right: f64,
}

/// What is known about one rally.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen {
    pub stance: Option<Stance>,
    /// Seconds since the rally before it ended.
    pub rest_s: f64,
    /// How it ended, if the user said so.
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameScore {
    pub near: u8,
    pub far: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoredRally {
    pub server: Side,
    /// Where the score says the serve comes from.
    pub court: ServeCourt,
    pub outcome: Outcome,
    pub score_after: GameScore,
    /// The next serve, the user or the end of the game confirms the outcome.
    pub sure: bool,
    /// A rally seems to be missing after this one. The score counts it.
    pub gap_after: bool,
}

#[must_use]
pub const fn is_over(score: GameScore) -> bool {
    let (high, low) = if score.near > score.far {
        (score.near, score.far)
    } else {
        (score.far, score.near)
    };
    high >= SCORE_CAP || (high >= TARGET_SCORE && high - low >= MIN_WIN_MARGIN)
}

/// The game when a rally starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct State {
    score: GameScore,
    server: Side,
    /// The near or the far player uses the wrong courts from now on.
    near_astray: bool,
    far_astray: bool,
}

const SIDE: usize = SCORE_CAP as usize + 1;
const STATES: usize = SIDE * SIDE * 8;

impl State {
    fn index(self) -> usize {
        let flags = usize::from(self.server == Side::Near) * 4
            + usize::from(self.near_astray) * 2
            + usize::from(self.far_astray);
        (usize::from(self.score.near) * SIDE + usize::from(self.score.far)) * 8 + flags
    }

    fn at(index: usize) -> Self {
        let count = |n: usize| u8::try_from(n).expect("scores are small");
        Self {
            score: GameScore {
                near: count(index / 8 / SIDE),
                far: count(index / 8 % SIDE),
            },
            server: if index & 4 == 0 {
                Side::Far
            } else {
                Side::Near
            },
            near_astray: index & 2 != 0,
            far_astray: index & 1 != 0,
        }
    }

    /// The state after `winner` wins a rally, unless a score passes the cap.
    fn won_by(self, winner: Side) -> Option<Self> {
        let GameScore { mut near, mut far } = self.score;
        match winner {
            Side::Near => near += 1,
            Side::Far => far += 1,
        }
        (near.max(far) <= SCORE_CAP).then_some(Self {
            score: GameScore { near, far },
            server: winner,
            ..self
        })
    }

    fn court(self) -> ServeCourt {
        let points = match self.server {
            Side::Near => self.score.near,
            Side::Far => self.score.far,
        };
        if points.is_multiple_of(2) {
            ServeCourt::Right
        } else {
            ServeCourt::Left
        }
    }

    /// How badly the look at the player fits.
    fn cost(self, stance: Option<Stance>) -> f64 {
        let Some(stance) = stance else { return 0.0 };
        let astray = match self.server {
            Side::Near => self.near_astray,
            Side::Far => self.far_astray,
        };
        let right = (self.court() == ServeCourt::Right) != astray;
        let of = |yes: bool, chance: f64| -(if yes { chance } else { 1.0 - chance }).max(1e-3).ln();
        of(self.server == Side::Near, stance.serving) + of(right, stance.right)
    }
}

/// How one rally led to the next.
#[derive(Debug, Clone, Copy)]
struct Step {
    from: usize,
    outcome: Outcome,
    gap: bool,
}

const WINNERS: [(Side, Outcome); 2] = [(Side::Near, Outcome::Won), (Side::Far, Outcome::Lost)];

/// Scores one game. The first rally starts at 0-0.
#[must_use]
pub fn follow(rallies: &[Seen]) -> Vec<ScoredRally> {
    let Some(first) = rallies.first() else {
        return Vec::new();
    };
    let mut costs = vec![f64::INFINITY; STATES];
    for server in [Side::Near, Side::Far] {
        let start = State {
            score: GameScore::default(),
            server,
            near_astray: false,
            far_astray: false,
        };
        costs[start.index()] = start.cost(first.stance);
    }
    let mut steps: Vec<Vec<Option<Step>>> = Vec::with_capacity(rallies.len());
    for pair in rallies.windows(2) {
        let (next_costs, next_steps) = advance(&costs, &pair[0], &pair[1]);
        costs = next_costs;
        steps.push(next_steps);
    }

    let last = rallies[rallies.len() - 1];
    let Some((mut at, mut outcome)) = finish(&costs, last.outcome) else {
        return Vec::new();
    };
    let mut gap = false;
    let mut path = Vec::with_capacity(rallies.len());
    for step in steps.iter().rev() {
        path.push((State::at(at), outcome, gap));
        let step = step[at].expect("every state reached has a step to it");
        (at, outcome, gap) = (step.from, step.outcome, step.gap);
    }
    path.push((State::at(at), outcome, gap));
    path.reverse();
    describe(rallies, &path)
}

/// The cheapest way to each state at the start of `next`.
fn advance(costs: &[f64], rally: &Seen, next: &Seen) -> (Vec<f64>, Vec<Option<Step>>) {
    let mut out = vec![f64::INFINITY; STATES];
    let mut steps = vec![None; STATES];
    // Each state is reached in many ways, but looks the same every time.
    let looks: Vec<f64> = (0..STATES)
        .map(|to| State::at(to).cost(next.stance))
        .collect();
    for (from, &before) in costs.iter().enumerate() {
        if before.is_infinite() {
            continue;
        }
        let state = State::at(from);
        let before = before + if is_over(state.score) { PLAYED_ON } else { 0.0 };
        let mut reach = |to: State, cost: f64, outcome: Outcome, gap: bool| {
            for (near, far, extra) in [
                (false, false, 0.0),
                (true, false, WRONG_COURT),
                (false, true, WRONG_COURT),
            ] {
                let to = State {
                    near_astray: to.near_astray != near,
                    far_astray: to.far_astray != far,
                    ..to
                };
                let to = to.index();
                let total = before + cost + extra + looks[to];
                if total < out[to] {
                    out[to] = total;
                    steps[to] = Some(Step { from, outcome, gap });
                }
            }
        };
        if allows(rally.outcome, Outcome::Let) {
            let cost = if rally.outcome == Some(Outcome::Let) {
                0.0
            } else {
                REPLAYED
            };
            reach(state, cost, Outcome::Let, false);
        }
        for (winner, outcome) in WINNERS {
            let Some(after) = state.won_by(winner) else {
                continue;
            };
            if !allows(rally.outcome, outcome) {
                continue;
            }
            reach(after, 0.0, outcome, false);
            if next.rest_s >= ROOM_FOR_RALLY_S && !is_over(after.score) {
                for later in WINNERS
                    .iter()
                    .filter_map(|(winner, _)| after.won_by(*winner))
                {
                    reach(later, NOT_MARKED, outcome, true);
                }
            }
        }
    }
    (out, steps)
}

fn allows(known: Option<Outcome>, outcome: Outcome) -> bool {
    matches!(known, None | Some(Outcome::Unknown)) || known == Some(outcome)
}

/// The state in which the last rally starts, and how it ends.
fn finish(costs: &[f64], known: Option<Outcome>) -> Option<(usize, Outcome)> {
    let mut best: Option<(f64, usize, Outcome)> = None;
    for (at, &cost) in costs.iter().enumerate() {
        if cost.is_infinite() {
            continue;
        }
        let state = State::at(at);
        let cost = cost + if is_over(state.score) { PLAYED_ON } else { 0.0 };
        let ends = WINNERS.iter().filter_map(|&(winner, outcome)| {
            let over = is_over(state.won_by(winner)?.score);
            // Without a next serve, only the end of the game or the user can
            // tell who won.
            (over || known == Some(outcome))
                .then_some((outcome, if over { 0.0 } else { UNFINISHED }))
        });
        let open = [(known.unwrap_or(Outcome::Unknown), UNFINISHED)];
        for (outcome, extra) in ends.chain(open) {
            if (allows(known, outcome) || known == Some(outcome))
                && best.is_none_or(|(least, ..)| cost + extra < least)
            {
                best = Some((cost + extra, at, outcome));
            }
        }
    }
    best.map(|(_, at, outcome)| (at, outcome))
}

fn describe(rallies: &[Seen], path: &[(State, Outcome, bool)]) -> Vec<ScoredRally> {
    path.iter()
        .enumerate()
        .map(|(i, &(state, outcome, gap_after))| {
            let score_after = match outcome {
                Outcome::Won => state.won_by(Side::Near),
                Outcome::Lost => state.won_by(Side::Far),
                Outcome::Let | Outcome::Unknown => Some(state),
            }
            .map_or(state.score, |after| after.score);
            let next_serve_agrees = path.get(i + 1).is_some_and(|(next, ..)| {
                rallies[i + 1]
                    .stance
                    .is_some_and(|s| (s.serving > 0.5) == (next.server == Side::Near))
            });
            let known = !matches!(rallies[i].outcome, None | Some(Outcome::Unknown));
            ScoredRally {
                server: state.server,
                court: state.court(),
                outcome,
                score_after,
                sure: known
                    || (matches!(outcome, Outcome::Won | Outcome::Lost)
                        && !gap_after
                        && (next_serve_agrees || i + 1 == path.len())),
                gap_after,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REST_S: f64 = 8.0;

    /// The stances of a game in which these players win the rallies.
    fn game(first: Side, winners: &str) -> Vec<Seen> {
        let mut state = State {
            score: GameScore::default(),
            server: first,
            near_astray: false,
            far_astray: false,
        };
        winners
            .chars()
            .map(|winner| {
                let chance = |yes| if yes { 0.95 } else { 0.05 };
                let seen = Seen {
                    stance: Some(Stance {
                        serving: chance(state.server == Side::Near),
                        right: chance(state.court() == ServeCourt::Right),
                    }),
                    rest_s: REST_S,
                    outcome: None,
                };
                state = match winner {
                    'n' => state.won_by(Side::Near).expect("a score"),
                    'f' => state.won_by(Side::Far).expect("a score"),
                    _ => state,
                };
                seen
            })
            .collect()
    }

    fn won(rallies: &[Seen]) -> String {
        follow(rallies)
            .iter()
            .map(|r| match r.outcome {
                Outcome::Won => 'n',
                Outcome::Lost => 'f',
                Outcome::Let => '=',
                Outcome::Unknown => '?',
            })
            .collect()
    }

    fn end(rallies: &[Seen]) -> (u8, u8) {
        let last = follow(rallies).last().expect("a rally").score_after;
        (last.near, last.far)
    }

    /// 21-17 to the near player.
    fn full() -> String {
        format!("{}nnnn", "nnfnfffnnf".repeat(3) + "nfnf")
    }

    #[test]
    fn follows_a_whole_game() {
        assert_eq!(follow(&[]), []);
        let winners = full();
        let rallies = game(Side::Far, &winners);
        assert_eq!(won(&rallies), winners);
        assert_eq!(end(&rallies), (21, 17));
        let scored = follow(&rallies);
        assert!(scored.iter().all(|r| r.sure && !r.gap_after));
        assert_eq!(scored[0].server, Side::Far);
        assert_eq!(scored[0].court, ServeCourt::Right);
        assert_eq!(scored[1].server, Side::Near);
        assert_eq!(scored[1].court, ServeCourt::Left);
    }

    #[test]
    fn a_misleading_or_missing_look_does_not_break_the_score() {
        let winners = full();
        let mut rallies = game(Side::Near, &winners);
        rallies[10].stance = None;
        rallies[20].stance = Some(Stance {
            serving: 0.3,
            right: 0.4,
        });
        assert_eq!(won(&rallies), winners);
    }

    #[test]
    fn a_missing_rally_is_noticed() {
        let mut rallies = game(Side::Near, &full());
        rallies.remove(12);
        rallies[12].rest_s = 25.0;
        assert_eq!(end(&rallies), (21, 17));
        let gaps: Vec<bool> = follow(&rallies).iter().map(|r| r.gap_after).collect();
        assert_eq!(gaps.iter().filter(|gap| **gap).count(), 1);
    }

    #[test]
    fn players_may_lose_track_of_the_court() {
        let winners = full();
        let mut rallies = game(Side::Near, &winners);
        let servers: Vec<Side> = follow(&rallies).iter().map(|r| r.server).collect();
        for (rally, server) in rallies.iter_mut().zip(servers).skip(15) {
            if server == Side::Near
                && let Some(stance) = &mut rally.stance
            {
                stance.right = 1.0 - stance.right;
            }
        }
        assert_eq!(won(&rallies), winners);
        assert_eq!(end(&rallies), (21, 17));
    }

    #[test]
    fn a_let_scores_nothing() {
        let winners = format!("nf=n{}", "nf".repeat(3));
        let rallies = game(Side::Near, &winners);
        let result = won(&rallies);
        assert_eq!(result[..9], winners[..9]);
    }

    #[test]
    fn the_last_rally_needs_the_end_of_the_game_or_the_user() {
        let mut rallies = game(Side::Near, "nfnnf");
        assert_eq!(won(&rallies), "nfnn?");
        assert_eq!(end(&rallies), (3, 1));
        rallies[4].outcome = Some(Outcome::Lost);
        assert_eq!(won(&rallies), "nfnnf");
        assert_eq!(end(&rallies), (3, 2));
    }

    #[test]
    fn what_the_user_says_counts() {
        let mut rallies = game(Side::Near, "nfnnfnfn");
        rallies[2].outcome = Some(Outcome::Lost);
        let scored = follow(&rallies);
        assert_eq!(scored[2].outcome, Outcome::Lost);
        assert!(scored[2].sure);
    }

    #[test]
    fn games_end_two_ahead_or_at_thirty() {
        let over = |near, far| is_over(GameScore { near, far });
        assert!(over(21, 19) && over(20, 22) && over(30, 29));
        assert!(!over(21, 20) && !over(20, 19) && !over(29, 28));
    }
}
