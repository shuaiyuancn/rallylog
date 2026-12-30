//! Prints the suggested rallies in a video, as JSON.
//!
//! Usage: `detect VIDEO CORNERS`, where `CORNERS` is the court as JSON.

use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(video), Some(court)) = (args.next(), args.next()) else {
        return Err("usage: detect VIDEO CORNERS".into());
    };
    let found = rallylog_detect::detect(video.as_ref(), &serde_json::from_str(&court)?)?;
    println!("{}", serde_json::to_string_pretty(&found.suggestions)?);
    Ok(())
}
