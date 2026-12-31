use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GameId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct JobId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RallyId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PlayerId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CandidateId(pub i64);

/// Court side relative to the fixed camera behind the tracked player's baseline.
/// `Near` is the tracked player's half.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Near,
    Far,
}

impl Side {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Near => "near",
            Self::Far => "far",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "near" => Some(Self::Near),
            "far" => Some(Self::Far),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServeCourt {
    Right,
    Left,
}

impl ServeCourt {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "right" => Some(Self::Right),
            "left" => Some(Self::Left),
            _ => None,
        }
    }
}

/// Rally outcome from the `Near` player's perspective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Outcome {
    Won,
    Lost,
    Let,
    Unknown,
}

impl Outcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Won => "won",
            Self::Lost => "lost",
            Self::Let => "let",
            Self::Unknown => "unknown",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "won" => Some(Self::Won),
            "lost" => Some(Self::Lost),
            "let" => Some(Self::Let),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// How a rally ended, from the `Near` player's perspective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Winner,
    TheirMistake,
    TheirWinner,
    Net,
    Out,
    Let,
}

impl Ending {
    pub const ALL: [Self; 6] = [
        Self::Winner,
        Self::TheirMistake,
        Self::TheirWinner,
        Self::Net,
        Self::Out,
        Self::Let,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Winner => "winner",
            Self::TheirMistake => "their_mistake",
            Self::TheirWinner => "their_winner",
            Self::Net => "net",
            Self::Out => "out",
            Self::Let => "let",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|ending| ending.as_str() == s)
    }

    #[must_use]
    pub const fn outcome(self) -> Outcome {
        match self {
            Self::Winner | Self::TheirMistake => Outcome::Won,
            Self::TheirWinner | Self::Net | Self::Out => Outcome::Lost,
            Self::Let => Outcome::Let,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub id: GameId,
    pub title: String,
    pub original_path: String,
    pub proxy_path: Option<String>,
    pub duration_s: Option<f64>,
    pub created_at: String,
    /// Search for rallies without being asked, once the court is known.
    pub find_rallies: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobKind {
    Ingest,
    Detect,
    Export,
    Label,
}

impl JobKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ingest => "ingest",
            Self::Detect => "detect",
            Self::Export => "export",
            Self::Label => "label",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ingest" => Some(Self::Ingest),
            "detect" => Some(Self::Detect),
            "export" => Some(Self::Export),
            "label" => Some(Self::Label),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
}

impl JobStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub game_id: GameId,
    pub kind: JobKind,
    pub status: JobStatus,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rally {
    pub id: RallyId,
    pub game_id: GameId,
    pub index: u32,
    pub start_s: f64,
    pub end_s: f64,
    pub server: Option<Side>,
    pub serve_court: Option<ServeCourt>,
    pub outcome: Option<Outcome>,
    pub ending: Option<Ending>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewRally {
    pub index: u32,
    pub start_s: f64,
    pub end_s: f64,
    pub server: Option<Side>,
    pub serve_court: Option<ServeCourt>,
    pub outcome: Option<Outcome>,
    pub ending: Option<Ending>,
}

/// Where the shuttle went when the `Near` player lost a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Went {
    /// Past the player, to the middle or the back of the court.
    Past,
    /// Down in front of the player.
    InFront,
    /// The player hit the net.
    Net,
    /// The player hit it out.
    Out,
    /// Down by the middle of the court, near the player.
    Centre,
    /// Somebody looked and could not tell.
    Unclear,
}

impl Went {
    pub const ALL: [Self; 6] = [
        Self::Past,
        Self::InFront,
        Self::Net,
        Self::Out,
        Self::Centre,
        Self::Unclear,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Past => "past",
            Self::InFront => "in_front",
            Self::Net => "net",
            Self::Out => "out",
            Self::Centre => "centre",
            Self::Unclear => "unclear",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|went| went.as_str() == s)
    }
}

/// A side of the court as the `Near` player sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flank {
    Left,
    Right,
}

impl Flank {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Left, Self::Right]
            .into_iter()
            .find(|side| side.as_str() == s)
    }
}

/// How the point of the rally ending at `end_s` was lost.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loss {
    pub end_s: f64,
    pub went: Went,
    pub side: Option<Flank>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReportId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FocusId(pub i64);

/// A report on how the player plays. The server knows what `content` holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub id: ReportId,
    pub title: String,
    pub content: String,
    pub created_at: String,
    pub games: Vec<GameId>,
}

/// Something a report says to work on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusPoint {
    pub id: FocusId,
    pub report_id: ReportId,
    pub title: String,
    pub content: String,
    pub closed_at: Option<String>,
}

/// How a hosted model thinks that the rally ending at `end_s` ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndingGuess {
    pub end_s: f64,
    pub ending: Ending,
    /// The model's own estimate, from 0 to 1.
    pub confidence: f64,
    pub reason: String,
}

/// A suggested rally. The user confirms it by storing a [`Rally`] that covers it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RallyCandidate {
    pub id: CandidateId,
    pub start_s: f64,
    pub end_s: f64,
    /// Chance that the user accepts this as one rally without changing it.
    pub probability: f64,
    pub rejected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NewRallyCandidate {
    pub start_s: f64,
    pub end_s: f64,
    pub probability: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    pub id: PlayerId,
    pub game_id: GameId,
    pub side: Side,
    pub label: String,
}
