# rallylog

A self-hosted Rust service that turns a fixed-camera recording of one half of a badminton court into a rally log, statistics and a report showing where the tracked player loses points.

It is at the planning stage and has no code yet. The design and milestones are in [docs/PLAN.md](docs/PLAN.md).

## How it looks

The pages follow the Astryx Neutral design system, in light and dark. Its tokens are in the first block of `crates/rallylog-server/assets/app.css`. Colours are written only there (and in `icon.svg`, which the browser loads on its own); everything else uses the tokens. Shared parts, such as the bar at the top and the messages, are in `src/ui.rs`. The font, Figtree, is served by rallylog itself.
