//! Prints what the model sees in a video, as CSV for `training/train.py`.
//!
//! Usage: `features VIDEO CORNERS`, where `CORNERS` is the court as JSON.

use std::error::Error;
use std::io::Write;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(video), Some(court)) = (args.next(), args.next()) else {
        return Err("usage: features VIDEO CORNERS".into());
    };
    let rows = rallylog_detect::features(video.as_ref(), &serde_json::from_str(&court)?)?;
    let mut out = std::io::stdout().lock();
    for row in rows {
        writeln!(out, "{}", row.map(|value| value.to_string()).join(","))?;
    }
    Ok(())
}
