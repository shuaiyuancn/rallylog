//! Who won which rally, and where points are won and lost.
//!
//! In four games of one player, they stood within about 35 cm of the centre
//! line and well forward to serve, and about a metre out to the side to
//! receive. [`rallylog_score::follow`] turns that into the score.

use maud::{Html as MaudHtml, html};
use rallylog_core::{Ending, GameId, Outcome, Side};
use rallylog_score::{GameScore, ScoredRally, Seen, Stance, follow, is_over};

use crate::movement::{self, Movement, Place};
use crate::summary::{LENGTH_GROUPS, Rally, group_label, percent};
use crate::ui::{Tone, banner};

/// The centre line, and how far from it a server and a receiver differ.
const CENTRE_M: f64 = 3.02;
const SERVER_REACH_M: f64 = 0.43;
const SERVER_ALONG_M: f64 = 2.7;
/// Above this share of rallies without a clear winner, the score is not shown
/// as a result.
const MOST_UNSURE: f64 = 0.25;
/// Fewer points than this in a row of a table say nothing.
const FEWEST_TO_NAME: usize = 5;
const PARTS: [&str; 3] = ["Back", "Middle", "Front"];

fn stance(place: Place) -> Stance {
    let chance = |x: f64, doubt: f64| (1.0 / (1.0 + (-x).exp())).clamp(doubt, 1.0 - doubt);
    let out = (place[0] - CENTRE_M).abs();
    Stance {
        serving: chance(
            9.0 * (SERVER_REACH_M - out) + 3.0 * (place[1] - SERVER_ALONG_M),
            0.03,
        ),
        right: chance(12.0 * (place[0] - CENTRE_M), 0.05),
    }
}

/// How a game stands after its last rally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    Won,
    Lost,
    /// The rallies stop before either side has won.
    Unfinished,
    /// Too few rallies have a clear winner to name a score.
    Unclear,
}

impl Standing {
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Won => "Won",
            Self::Lost => "Lost",
            Self::Unfinished => "Unfinished",
            Self::Unclear => "Unclear",
        }
    }
}

/// Points won and lost under some condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Tally {
    won: usize,
    lost: usize,
}

impl Tally {
    fn add(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Won => self.won += 1,
            Outcome::Lost => self.lost += 1,
            Outcome::Let | Outcome::Unknown => {}
        }
    }

    fn total(self) -> usize {
        self.won + self.lost
    }

    pub(crate) fn percent(self) -> Option<f64> {
        let count = |n: usize| u32::try_from(n).map_or(f64::MAX, f64::from);
        (self.total() > 0).then(|| 100.0 * count(self.won) / count(self.total()))
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Point {
    scored: ScoredRally,
    /// From the user, or else from the model.
    ending: Option<Ending>,
    guessed: bool,
    group: usize,
    /// The part of the half where the player was at the end.
    part: Option<(usize, bool)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Points {
    list: Vec<Point>,
}

impl Points {
    /// `None` without rallies, or with neither a track nor an answer from the
    /// user.
    pub(crate) fn new(
        rallies: &[Rally],
        track: Option<&movement::Track>,
        movement: Option<&Movement>,
    ) -> Option<Self> {
        if rallies.is_empty() || (track.is_none() && rallies.iter().all(|r| r.ending.is_none())) {
            return None;
        }
        let seen: Vec<Seen> = rallies
            .iter()
            .enumerate()
            .map(|(i, rally)| Seen {
                stance: track
                    .and_then(|track| movement::before(track, rally.start_s))
                    .map(stance),
                rest_s: i
                    .checked_sub(1)
                    .map_or(0.0, |before| rally.start_s - rallies[before].end_s),
                outcome: rally.ending.map(Ending::outcome),
            })
            .collect();
        let list = follow(&seen)
            .into_iter()
            .zip(rallies)
            .enumerate()
            .map(|(i, (scored, rally))| {
                // The serves know better than the model who won.
                let guess = rally.guess.filter(|g| {
                    scored.outcome == Outcome::Unknown || g.outcome() == scored.outcome
                });
                Point {
                    scored,
                    ending: rally.ending.or(guess),
                    guessed: rally.ending.is_none() && guess.is_some(),
                    group: LENGTH_GROUPS
                        .iter()
                        .filter(|&end| rally.length() >= *end)
                        .count(),
                    part: movement
                        .and_then(|m| m.runs[i])
                        .map(|run| movement::part(run.end)),
                }
            })
            .collect();
        Some(Self { list })
    }

    fn tally(&self, include: impl Fn(&Point) -> bool) -> Tally {
        let mut tally = Tally::default();
        for point in self.list.iter().filter(|p| include(p)) {
            tally.add(point.scored.outcome);
        }
        tally
    }

    pub(crate) fn all(&self) -> Tally {
        self.tally(|_| true)
    }

    pub(crate) fn sure_outcome(&self, i: usize) -> Option<Outcome> {
        let scored = &self.list.get(i)?.scored;
        (scored.sure && self.reliable()).then_some(scored.outcome)
    }

    pub(crate) fn scored(&self, i: usize) -> &ScoredRally {
        &self.list[i].scored
    }

    fn unsure(&self) -> usize {
        self.list.iter().filter(|p| !p.scored.sure).count()
    }

    fn reliable(&self) -> bool {
        let count = |n: usize| u32::try_from(n).map_or(f64::MAX, f64::from);
        count(self.unsure()) <= MOST_UNSURE * count(self.list.len())
    }

    fn end(&self) -> GameScore {
        self.list
            .last()
            .map_or_else(GameScore::default, |p| p.scored.score_after)
    }

    pub(crate) fn standing(&self) -> Standing {
        let end = self.end();
        match (self.reliable(), is_over(end), end.near > end.far) {
            (false, ..) => Standing::Unclear,
            (true, false, _) => Standing::Unfinished,
            (true, true, true) => Standing::Won,
            (true, true, false) => Standing::Lost,
        }
    }

    /// The points of both sides after the last rally, the player's first.
    /// `None` if they are unclear.
    pub(crate) fn final_points(&self) -> Option<String> {
        self.reliable().then(|| show(self.end()))
    }

    /// What the last score is, and the score.
    pub(crate) fn score(&self) -> (&'static str, String) {
        let label = match self.standing() {
            Standing::Won => "You won",
            Standing::Lost => "You lost",
            Standing::Unfinished => "Score so far",
            Standing::Unclear => "Score",
        };
        let score = self.final_points();
        (label, score.unwrap_or_else(|| "unclear".to_owned()))
    }

    /// The cells for one rally in the table of all rallies.
    pub(crate) fn cells(&self, i: usize) -> MaudHtml {
        let point = &self.list[i];
        let scored = &point.scored;
        html! {
            td { (match scored.server { Side::Near => "You", Side::Far => "Opponent" }) }
            td {
                (match scored.outcome {
                        Outcome::Won => "Won",
                        Outcome::Lost => "Lost",
                        Outcome::Let => "Replayed",
                        Outcome::Unknown => "?",
                    })
                @if let Some(ending) = point.ending {
                    @if ending != Ending::Let { ": " (name(ending)) @if point.guessed { " (Gemini)" } }
                }
                @if (point.ending.is_none() || point.guessed) && !scored.sure && scored.outcome != Outcome::Unknown { " (unsure)" }
            }
            td .n { (show(scored.score_after)) }
        }
    }
}

fn show(score: GameScore) -> String {
    format!("{}–{}", score.near, score.far)
}

fn name(ending: Ending) -> &'static str {
    match ending {
        Ending::Winner => "your winner",
        Ending::TheirMistake => "their mistake",
        Ending::TheirWinner => "their winner",
        Ending::Net => "you hit the net",
        Ending::Out => "you hit it out",
        Ending::Let => "replayed",
    }
}

/// One row for a condition, over one or several games.
struct Line {
    name: String,
    tally: Tally,
}

fn line(games: &[&Points], name: impl Into<String>, include: impl Fn(&Point) -> bool) -> Line {
    let mut sum = Tally::default();
    for tally in games.iter().map(|game| game.tally(&include)) {
        sum.won += tally.won;
        sum.lost += tally.lost;
    }
    Line {
        name: name.into(),
        tally: sum,
    }
}

fn by_serve(games: &[&Points]) -> Vec<Line> {
    vec![
        line(games, "You served", |p| p.scored.server == Side::Near),
        line(games, "Opponent served", |p| p.scored.server == Side::Far),
    ]
}

fn by_length(games: &[&Points]) -> Vec<Line> {
    (0..=LENGTH_GROUPS.len())
        .map(|i| line(games, group_label(i), move |p| p.group == i))
        .collect()
}

fn by_part(games: &[&Points]) -> Vec<Line> {
    PARTS
        .iter()
        .enumerate()
        .rev()
        .flat_map(|(row, part)| {
            [(false, "left"), (true, "right")].map(|(right, side)| {
                line(games, format!("{part} {side}"), move |p| {
                    p.part == Some((row, right))
                })
            })
        })
        .collect()
}

fn table(heading: &str, lines: &[Line]) -> MaudHtml {
    html! {
        table {
            thead { tr { th { (heading) } th .n { "Won" } th .n { "Lost" } th .n { "Won, share" } } }
            tbody {
                @for line in lines {
                    tr {
                        td { (line.name) }
                        td .n { (line.tally.won) }
                        td .n { (line.tally.lost) }
                        td .n { (line.tally.percent().map_or_else(|| "-".to_owned(), percent)) }
                    }
                }
            }
        }
    }
}

/// The line with the lowest share of points won, if it stands out.
fn weakest(games: &[&Points], lines: &[Line]) -> Option<String> {
    let overall = line(games, "", |_| true).tally.percent()?;
    let (share, line) = lines
        .iter()
        .filter(|l| l.tally.total() >= FEWEST_TO_NAME)
        .filter_map(|l| Some((l.tally.percent()?, l)))
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    (share <= overall - 15.0).then(|| {
        format!(
            "{}: you won {} of {} points, {} against {} overall.",
            line.name,
            line.tally.won,
            line.tally.total(),
            percent(share),
            percent(overall)
        )
    })
}

/// How often each ending was tagged, most frequent first.
fn endings(games: &[&Points]) -> Vec<(Ending, usize)> {
    let tagged = |ending: Ending| {
        games
            .iter()
            .flat_map(|game| &game.list)
            .filter(|p| p.ending == Some(ending))
            .count()
    };
    let mut counts: Vec<(Ending, usize)> = Ending::ALL
        .into_iter()
        .filter(|ending| *ending != Ending::Let)
        .map(|ending| (ending, tagged(ending)))
        .filter(|(_, n)| *n > 0)
        .collect();
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    counts
}

fn endings_table(games: &[&Points], url: Option<GameId>) -> MaudHtml {
    let counts = endings(games);
    if counts.is_empty() {
        return html! {
            p .note {
                "Tag how rallies ended to see how points are won and lost. "
                @if let Some(id) = url {
                    a href=(format!("/games/{}/review", id.0)) { "Open the review page" }
                    " and press T."
                } @else { "It takes one key per rally on a game's review page." }
            }
        };
    }
    let block = |outcome: Outcome, heading: &str| {
        let rows: Vec<&(Ending, usize)> = counts
            .iter()
            .filter(|(e, _)| e.outcome() == outcome)
            .collect();
        let total: usize = rows.iter().map(|(_, n)| n).sum();
        html! {
            table {
                thead { tr { th { (heading) } th .n { "Points" } } }
                tbody {
                    @for (ending, n) in rows { tr { td { (capital(name(*ending))) } td .n { (n) } } }
                    tr .total { td { "Tagged in all" } td .n { (total) } }
                }
            }
        }
    };
    let guessed = games
        .iter()
        .flat_map(|game| &game.list)
        .filter(|p| p.guessed)
        .count();
    html! {
        @if guessed > 0 {
            p .note { (guessed) " of these are Gemini's answers, which you have not checked." }
        }
        div .pair {
            div .sheet { (block(Outcome::Lost, "How you lost points")) }
            div .sheet { (block(Outcome::Won, "How you won points")) }
        }
    }
}

fn capital(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next();
    first
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(rest)
        .collect()
}

fn tables(games: &[&Points]) -> MaudHtml {
    let (serve, length, part) = (by_serve(games), by_length(games), by_part(games));
    let weak: Vec<String> = [&serve, &length, &part]
        .into_iter()
        .filter_map(|lines| weakest(games, lines))
        .collect();
    html! {
        @if !weak.is_empty() {
            h3 { "Where you did worst" }
            ul .findings { @for sentence in &weak { li { (sentence) } } }
        }
        div .pair {
            div .stack { div .sheet { (table("Serve", &serve)) } div .sheet { (table("Length of the rally", &length)) } }
            div .sheet { (table("Where you were at the end", &part)) }
        }
    }
}

pub(crate) fn render(points: &Points, id: GameId) -> MaudHtml {
    let unsure = points.unsure();
    let gaps = points.list.iter().filter(|p| p.scored.gap_after).count();
    let games = [points];
    html! {
        section {
            h2 { "Points won and lost" }
            @if points.reliable() {
                p .note {
                    "Whoever serves next won the rally. The server is worked out from where you stand, \
                 and the score rules check it."
                    @if unsure > 0 {
                        " " (unsure) @if unsure == 1 { " rally is" } @else { " rallies are" }
                        " marked unsure in the table below. Tagging how a rally ended settles it."
                    }
                    @if gaps > 0 {
                        " The score only adds up with " (gaps) " more "
                        @if gaps == 1 { "rally" } @else { "rallies" } ", so one may be missing."
                    }
                }
                (tables(&games))
            } @else {
                (banner(Tone::Warning, &html! {
                    "The serves do not add up to a score, so who won each rally is unclear. "
                    "Tagging how rallies ended settles it."
                }))
            }
            (endings_table(&games, Some(id)))
        }
    }
}

/// Over several sessions. Those with an unclear score are left out.
pub(crate) fn render_across(sessions: &[&Points]) -> MaudHtml {
    let games: Vec<&Points> = sessions.iter().copied().filter(|p| p.reliable()).collect();
    if games.is_empty() {
        return html! {};
    }
    html! {
        section {
            h2 { "Points won and lost" }
            (tables(&games))
            (endings_table(sessions, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_stand_by_the_centre_line() {
        // Typical places in the four games: serving, then receiving.
        for (place, serving, right) in [
            ([2.8, 3.2], true, false),
            ([3.2, 3.2], true, true),
            ([1.8, 2.3], false, false),
            ([3.8, 2.4], false, true),
        ] {
            let stance = stance(place);
            assert_eq!(stance.serving > 0.8, serving, "{place:?}");
            assert_eq!(stance.serving < 0.2, !serving, "{place:?}");
            assert_eq!(stance.right > 0.8, right, "{place:?}");
        }
    }

    /// Eight rallies of six seconds, eleven seconds apart. The player serves
    /// first and wins all but the third and the last.
    #[test]
    fn a_game_is_scored_from_places_and_answers() {
        let places = [
            [3.2, 3.2],
            [2.8, 3.2],
            [3.2, 3.2],
            [1.8, 2.3],
            [2.8, 3.2],
            [3.2, 3.2],
            [2.8, 3.2],
            [3.2, 3.2],
        ];
        let track: movement::Track = places.iter().flat_map(|p| [Some(*p); 110]).collect();
        let mut rallies: Vec<Rally> = (0_u8..8)
            .map(|i| Rally {
                start_s: f64::from(i) * 11.0 + 2.0,
                end_s: f64::from(i) * 11.0 + 8.0,
                suggested: false,
                ending: None,
                guess: None,
            })
            .collect();
        let points = |rallies: &[Rally]| {
            let movement = Movement::new(rallies, &track);
            Points::new(rallies, Some(&track), movement.as_ref()).expect("points")
        };

        let open = points(&rallies);
        assert_eq!(open.score(), ("Score so far", "6–1".to_owned()));
        assert_eq!(open.unsure(), 1, "nothing tells who won the last rally");
        rallies[7].ending = Some(Ending::Net);
        let told = points(&rallies);
        assert_eq!(told.score(), ("Score so far", "6–2".to_owned()));
        assert_eq!(told.standing(), Standing::Unfinished);
        assert_eq!(told.unsure(), 0);
        assert_eq!(endings(&[&told]), [(Ending::Net, 1)]);
        let games = [&told];
        assert_eq!(by_serve(&games)[0].tally, Tally { won: 5, lost: 2 });
        assert_eq!(by_serve(&games)[1].tally, Tally { won: 1, lost: 0 });
        assert_eq!(by_length(&games)[1].tally, Tally { won: 6, lost: 2 });
        let back_left = by_part(&games)
            .into_iter()
            .find(|l| l.name == "Middle left");
        assert_eq!(back_left.expect("a line").tally, Tally { won: 1, lost: 0 });

        // Without a track only the answers count.
        assert!(Points::new(&rallies[..7], None, None).is_none());
        let answers = Points::new(&rallies, None, None).expect("points");
        assert_eq!(answers.score().1, "unclear");
        assert_eq!(answers.standing(), Standing::Unclear);
        assert_eq!(answers.final_points(), None);
        assert!(Points::new(&[], Some(&track), None).is_none(), "not 0–0");
    }

    #[test]
    fn a_finished_game_is_won_or_lost() {
        let game = |last: Ending, other: Ending| {
            let rallies: Vec<Rally> = (0_u8..38)
                .map(|i| Rally {
                    start_s: f64::from(i) * 11.0,
                    end_s: f64::from(i) * 11.0 + 6.0,
                    suggested: false,
                    // Seventeen points for the loser, all before the 35th rally.
                    ending: Some(if i < 34 && i % 2 == 0 { other } else { last }),
                    guess: None,
                })
                .collect();
            Points::new(&rallies, None, None).expect("points")
        };
        let won = game(Ending::Winner, Ending::Net);
        assert_eq!(won.standing(), Standing::Won);
        assert_eq!(won.final_points().as_deref(), Some("21–17"));
        let lost = game(Ending::Net, Ending::Winner);
        assert_eq!(lost.standing(), Standing::Lost);
        assert_eq!(lost.final_points().as_deref(), Some("17–21"));
    }

    #[test]
    fn only_a_clear_weakness_is_named() {
        let line = |name: &str, won, lost| Line {
            name: name.to_owned(),
            tally: Tally { won, lost },
        };
        let point = |outcome| Point {
            scored: ScoredRally {
                server: Side::Near,
                court: rallylog_core::ServeCourt::Right,
                outcome,
                score_after: GameScore::default(),
                sure: true,
                gap_after: false,
            },
            ending: None,
            guessed: false,
            group: 0,
            part: None,
        };
        let game = Points {
            list: [[Outcome::Won; 5], [Outcome::Lost; 5]]
                .concat()
                .into_iter()
                .map(point)
                .collect(),
        };
        let lines = [line("A", 0, 3), line("B", 1, 5), line("C", 3, 4)];
        assert_eq!(
            weakest(&[&game], &lines).expect("B stands out"),
            "B: you won 1 of 6 points, 17% against 50% overall."
        );
        assert_eq!(weakest(&[&game], &lines[2..]), None);
    }
}
