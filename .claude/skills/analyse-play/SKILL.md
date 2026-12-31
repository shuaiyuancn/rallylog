---
name: analyse-play
description: Write a report on how the player plays from the games in rallylog, and follow up on what earlier reports said to work on. Use after new games are in rallylog, or when asked how the player plays or whether they are improving.
---

# Analyse the player's play

rallylog knows scores, serves, rally lengths and where the player stood. It does not know where the shuttle went. You watch the lost points, tell rallylog, and write the report. rallylog does the counting.

Work on a machine that reaches rallylog. `$RALLYLOG` below is its address. Do not change marks, suggestions or videos, and do not press the Gemini button: it costs money and sends clips out of the home network.

## 1. Get the material

`GET $RALLYLOG/reports/material` returns the games that no report covers yet. Name games to choose others: `?game=9&game=10`. Everything is from the near player's view.

- `score` is null when the game has no court marked or its serves do not add up. Such a game counts for nothing. Tell the user, because marking the court corners fixes the first case.
- `suggested` rallies were never checked, and `sure: false` outcomes are guesses.
- `path` is where the player stood every half second, in metres from the left sideline and from the baseline.
- `follow_ups` are the open focus points of earlier reports.

Read the earlier reports at `$RALLYLOG/reports` too.

## 2. Watch every lost point

`lost_without_detail` lists the ends of the points to look at. Get the video from `$RALLYLOG/games/<id>/video` and look at about the last six seconds of each rally and the second after. The shuttle is small and fast, so use enough frames to follow it, such as ten a second, or the bright moving spots of several frames laid over each other. A rally often ends in the marks a second or two after the last hit. By then the player may be walking to pick up the shuttle, so never read a weakness from where they stand at the end.

Sort each point into one of these:

| `went` | Meaning |
| --- | --- |
| `past` | Past the player, to the middle or the back |
| `in_front` | Down in front of the player |
| `net` | The player hit the net |
| `out` | The player hit it out |
| `centre` | Down near the player in the centre |
| `unclear` | You looked and cannot tell |

Use `unclear` honestly. Judge the points before looking at how the focus points are doing, so that the answer does not steer you.

Send all of a game's lost points in one go, because this replaces what was there. `side` is optional:

`PUT $RALLYLOG/games/<id>/losses` with `[{"end_s": 123.4, "went": "past", "side": "right"}]`

Then get the material again. `lost_without_detail` has to be empty, and `follow_ups` now has the right numbers and verdicts.

## 3. Compare

Take the verdicts as they are. "Too close to call" is not a small improvement. Say so when few points stand behind a number.

Two things look like a change and are not:

- **Another opponent.** Look at the video to see who plays, and say it if the opponent differs from the earlier games.
- **The pick of the worst.** A focus point was chosen because its number stood out, so the next number tends to be milder by chance alone.

If a focus point is better in two reports in a row, suggest that the user closes it. Leave closing to them.

## 4. Look for something new

Do not stop at the open focus points. Compare serving with receiving, short rallies with long ones, the first half of a game with the second, left with right, and what came before the losing shot. For anything that stands out, compare with the points that were won before you call it a weakness. Keep it only if it shows up in more than one game or in enough points to matter.

Add at most three new focus points. Do not add one that an open focus point already covers.

## 5. Store the report

`POST $RALLYLOG/reports`

```json
{
  "title": "Three games on 4 January",
  "summary": "Two or three plain sentences: how it went, what got better, what to do next.",
  "games": [11, 12, 13],
  "findings": [
    { "text": "...", "basis": "watched", "clips": [{ "game": 11, "start_s": 61.0, "end_s": 67.0 }] }
  ],
  "focus": [
    {
      "title": "Get back to base after you serve",
      "advice": "What happens, and how to practise it.",
      "measure": { "went": ["past"], "when": "serving" },
      "clips": []
    }
  ]
}
```

- `basis` is `measured` (rallylog's numbers), `watched` (what you saw) or `coaching` (general advice).
- A `measure` counts lost points out of all points. All its parts are optional: `went` (a list), `side` (`left` or `right`), `when` (`serving` or `receiving`), `at_least_s` and `shorter_than_s` (rally length). rallylog works out the starting number.
- Follow-ups are added by rallylog. Do not send them.

A refused report says why. `DELETE $RALLYLOG/reports/<id>` removes a report that you got wrong, with its focus points. Only do that to one you have just made.

## 6. Tell the user

Link the report. Say first what got better or worse, then the one or two things to do next, then what is new. Keep apart what the numbers show, what you saw and what is general coaching.
