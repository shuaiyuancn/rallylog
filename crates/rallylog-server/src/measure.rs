//! Counts how often points are lost in a certain way, and says whether that
//! has changed.

use rallylog_core::{Flank, Went};
use serde::{Deserialize, Serialize};

/// The two ends of a 90% interval lie this many standard errors out.
const Z: f64 = 1.645;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum When {
    Serving,
    Receiving,
}

/// Which lost points to count, and out of which points. What is left out does
/// not limit anything.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct Measure {
    /// Where the shuttle went. Limits only the lost points.
    pub went: Vec<Went>,
    /// On which side. Limits only the lost points.
    pub side: Option<Flank>,
    pub when: Option<When>,
    pub at_least_s: Option<f64>,
    pub shorter_than_s: Option<f64>,
}

/// A point that was won or lost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Played {
    pub when: When,
    pub length_s: f64,
    /// `None` if the player won it.
    pub lost: Option<(Went, Option<Flank>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Rate {
    pub count: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Verdict {
    Better,
    Worse,
    TooClose,
    NotEnough,
}

impl Verdict {
    pub(crate) const fn words(self) -> &'static str {
        match self {
            Self::Better => "Better",
            Self::Worse => "Worse",
            Self::TooClose => "Too close to call",
            Self::NotEnough => "Not enough points",
        }
    }
}

impl Measure {
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if self.went.contains(&Went::Unclear) {
            return Err("a measure cannot count the points nobody could read");
        }
        if self.side.is_some() && self.went.is_empty() {
            return Err("a measure with a side has to say where the shuttle went");
        }
        let ends = [self.at_least_s, self.shorter_than_s];
        if ends
            .iter()
            .flatten()
            .any(|end| !end.is_finite() || *end <= 0.0)
        {
            return Err("the rally lengths of a measure have to be above zero");
        }
        if let [Some(from), Some(to)] = ends
            && from >= to
        {
            return Err("the rally lengths of a measure leave nothing to count");
        }
        Ok(())
    }

    pub(crate) fn rate<'a>(&self, played: impl IntoIterator<Item = &'a Played>) -> Rate {
        let mut rate = Rate::default();
        for point in played {
            if self.when.is_some_and(|when| when != point.when)
                || self.at_least_s.is_some_and(|from| point.length_s < from)
                || self.shorter_than_s.is_some_and(|to| point.length_s >= to)
            {
                continue;
            }
            rate.total += 1;
            let counts = point.lost.is_some_and(|(went, side)| {
                (self.went.is_empty() || self.went.contains(&went))
                    && (self.side.is_none() || self.side == side)
            });
            rate.count += u32::from(counts);
        }
        rate
    }

    /// What is counted, such as "Points lost to a shuttle past you, out of all
    /// points on your own serve".
    pub(crate) fn words(&self) -> String {
        let ways: Vec<&str> = self
            .went
            .iter()
            .map(|went| match went {
                Went::Past => "a shuttle past you",
                Went::InFront => "a shuttle in front of you",
                Went::Net => "your shot into the net",
                Went::Out => "your shot out",
                Went::Centre => "a shuttle in the centre",
                Went::Unclear => "something unclear",
            })
            .collect();
        let ways = if ways.is_empty() {
            String::new()
        } else {
            format!(" to {}", ways.join(" or "))
        };
        let side = self
            .side
            .map_or_else(String::new, |side| format!(" on your {}", side.as_str()));
        let when = match self.when {
            Some(When::Serving) => " on your own serve",
            Some(When::Receiving) => " when receiving",
            None => "",
        };
        let length = match (self.at_least_s, self.shorter_than_s) {
            (Some(from), Some(to)) => format!(" in rallies of {from} to {to} s"),
            (Some(from), None) => format!(" in rallies of {from} s or more"),
            (None, Some(to)) => format!(" in rallies under {to} s"),
            (None, None) => String::new(),
        };
        format!("Points lost{ways}{side}, out of all points{when}{length}")
    }
}

impl Rate {
    fn share(self) -> f64 {
        f64::from(self.count) / f64::from(self.total)
    }

    pub(crate) fn words(self) -> String {
        if self.total == 0 {
            return "-".to_owned();
        }
        let percent = 100.0 * self.share();
        format!("{percent:.0}% ({} of {})", self.count, self.total)
    }

    /// Wilson's interval for the share.
    fn interval(self) -> (f64, f64) {
        let (n, p) = (f64::from(self.total), self.share());
        let middle = p + Z * Z / (2.0 * n);
        let reach = Z * (p * (1.0 - p) / n + Z * Z / (4.0 * n * n)).sqrt();
        let scale = 1.0 + Z * Z / n;
        ((middle - reach) / scale, (middle + reach) / scale)
    }
}

/// Whether fewer points are lost now, judged with Newcombe's interval for the
/// difference between two shares.
pub(crate) fn verdict(before: Rate, now: Rate) -> Verdict {
    if before.total == 0 || now.total == 0 {
        return Verdict::NotEnough;
    }
    let (p, q) = (before.share(), now.share());
    let ((p_low, p_high), (q_low, q_high)) = (before.interval(), now.interval());
    if q - p + (q_high - q).hypot(p - p_low) < 0.0 {
        Verdict::Better
    } else if q - p - (q - q_low).hypot(p_high - p) > 0.0 {
        Verdict::Worse
    } else {
        Verdict::TooClose
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(count: u32, total: u32) -> Rate {
        Rate { count, total }
    }

    #[test]
    fn only_a_clear_change_is_called() {
        assert_eq!(verdict(rate(30, 100), rate(10, 100)), Verdict::Better);
        assert_eq!(verdict(rate(10, 100), rate(30, 100)), Verdict::Worse);
        assert_eq!(verdict(rate(30, 100), rate(25, 100)), Verdict::TooClose);
        // The same shares as in the first line, but from few points.
        assert_eq!(verdict(rate(3, 10), rate(1, 10)), Verdict::TooClose);
        assert_eq!(verdict(rate(3, 10), rate(0, 0)), Verdict::NotEnough);
        assert_eq!(verdict(rate(0, 5), rate(0, 5)), Verdict::TooClose);
        assert_eq!(rate(0, 0).words(), "-");
    }

    #[test]
    fn the_interval_agrees_with_a_published_example() {
        // Newcombe (1998), example a: 56/70 and 48/80, 95% interval for the
        // difference 0.0524 to 0.3339. Here the limits are for 90%, which lie
        // inside those.
        let (a, b) = (rate(56, 70), rate(48, 80));
        let ((a_low, a_high), (b_low, b_high)) = (a.interval(), b.interval());
        let d = a.share() - b.share();
        let low = d - (a.share() - a_low).hypot(b_high - b.share());
        let high = d + (a_high - a.share()).hypot(b.share() - b_low);
        assert!(low > 0.0524 && low < 0.1, "{low}");
        assert!(high < 0.3339 && high > 0.28, "{high}");
    }

    #[test]
    fn a_measure_counts_what_it_says() {
        let point = |when, length_s, lost| Played {
            when,
            length_s,
            lost,
        };
        let played = [
            point(When::Serving, 4.0, Some((Went::Past, Some(Flank::Right)))),
            point(When::Serving, 8.0, Some((Went::Past, None))),
            point(When::Serving, 5.0, None),
            point(When::Receiving, 5.0, Some((Went::Net, None))),
        ];
        let past = Measure {
            went: vec![Went::Past],
            when: Some(When::Serving),
            ..Measure::default()
        };
        assert_eq!(past.rate(&played), rate(2, 3));
        assert_eq!(
            past.words(),
            "Points lost to a shuttle past you, out of all points on your own serve"
        );
        let short = Measure {
            shorter_than_s: Some(8.0),
            side: Some(Flank::Right),
            ..past.clone()
        };
        assert_eq!(short.rate(&played), rate(1, 2));
        assert_eq!(Measure::default().rate(&played), rate(3, 4));

        assert!(short.check().is_ok());
        let wrong = |measure: Measure| assert!(measure.check().is_err(), "{measure:?}");
        wrong(Measure {
            at_least_s: Some(9.0),
            ..short.clone()
        });
        wrong(Measure {
            went: Vec::new(),
            ..short.clone()
        });
        wrong(Measure {
            went: vec![Went::Unclear],
            ..Measure::default()
        });
        wrong(Measure {
            shorter_than_s: Some(f64::NAN),
            ..Measure::default()
        });
    }
}
