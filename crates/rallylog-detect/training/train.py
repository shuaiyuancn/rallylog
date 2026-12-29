"""Trains src/model.json and reports how well it does on a game it has not seen.

Usage: python3 train.py DIRECTORY

DIRECTORY holds one GAME.csv for each game in rallies.json, written by
`cargo run --release --example features -- VIDEO CORNERS > GAME.csv`.
Needs numpy and scikit-learn.
"""

import json
import sys
from pathlib import Path

import numpy as np
from sklearn.ensemble import HistGradientBoostingClassifier
from sklearn.linear_model import LogisticRegression

HERE = Path(__file__).parent
TARGETS = ("play", "start", "end")
# These have to match src/segment.rs.
SHORTEST, LONGEST, EAGERNESS = 9, 900, 3.5


def load(directory):
    games = {}
    for name, rallies in json.loads((HERE / "rallies.json").read_text()).items():
        rows = np.loadtxt(directory / f"{name}.csv", delimiter=",")
        time = np.arange(len(rows)) / 10
        truth = {target: np.zeros(len(rows), bool) for target in TARGETS}
        for start, end in rallies:
            truth["play"] |= (time >= start) & (time <= end)
            truth["start"] |= abs(time - start) <= 0.4
            truth["end"] |= abs(time - end) <= 0.5
        games[name] = (rows, truth, rallies)
    return games


def fit(games):
    rows = np.concatenate([game[0] for game in games])
    return {
        target: HistGradientBoostingClassifier(
            max_depth=3, max_iter=80, learning_rate=0.08, l2_regularization=5, random_state=0
        ).fit(rows, np.concatenate([game[1][target] for game in games]))
        for target in TARGETS
    }


def odds(chance):
    chance = np.clip(chance, 1e-3, 1 - 1e-3)
    return np.log(chance / (1 - chance))


def suggest(model, rows):
    """The same search as src/segment.rs, with the evidence for each stretch."""
    play, start, end = (model[target].predict_proba(rows)[:, 1] for target in TARGETS)
    total = np.cumsum(np.r_[0, odds(play) * 0.1])
    start, end = (np.log(np.maximum(edge, 5e-3)) for edge in (start, end))
    best, source = np.zeros(len(rows) + 1), [None] * (len(rows) + 1)
    for last in range(1, len(rows) + 1):
        best[last] = best[last - 1]
        first = np.arange(max(0, last - LONGEST), max(0, last + 1 - SHORTEST))
        if len(first):
            score = best[first] + total[last] - total[first] + start[first] + end[last - 1] + EAGERNESS
            if score.max() > best[last]:
                best[last], source[last] = score.max(), first[score.argmax()]
    found, last = [], len(rows)
    while last:
        if source[last] is None:
            last -= 1
            continue
        first = source[last]
        length = (last - first) / 10
        evidence = [odds(play[first:last]).mean(), start[first], end[last - 1], np.log(length)]
        found.append((first / 10, (last - 1) / 10, evidence))
        last = first
    return found[::-1]


def exact(suggestion, rallies):
    return any(abs(suggestion[0] - a) <= 1 and abs(suggestion[1] - b) <= 1 for a, b in rallies)


def export(classifier):
    trees = []
    for (tree,) in classifier._predictors:
        trees.append(
            [
                [0, 0, 0, 0, round(float(node["value"]), 5)]
                if node["is_leaf"]
                else [
                    int(node["feature_idx"]),
                    float(node["num_threshold"]),
                    int(node["left"]),
                    int(node["right"]),
                    0,
                ]
                for node in tree.nodes
            ]
        )
    return {"base": float(classifier._baseline_prediction[0, 0]), "trees": trees}


def main():
    games = load(Path(sys.argv[1]))

    # Suggestions for each game from a model that only saw the other games.
    evidence, right, group = [], [], []
    for name, (rows, _, rallies) in games.items():
        found = suggest(fit([game for other, game in games.items() if other != name]), rows)
        overlap = [[min(b, d) - max(a, c) > 0.3 * (b - a) for c, d, _ in found] for a, b in rallies]
        overlap = np.array(overlap)
        good = [exact(suggestion, rallies) for suggestion in found]
        print(
            f"{name}: {len(rallies)} rallies, {len(found)} suggestions, "
            f"{overlap.any(1).sum()} rallies found, {sum(good)} suggestions exact, "
            f"{(~overlap.any(0)).sum()} suggestions with no rally"
        )
        evidence += [suggestion[2] for suggestion in found]
        right += good
        group += [name] * len(found)
    evidence, right, group = np.array(evidence), np.array(right), np.array(group)

    regression = lambda: LogisticRegression(C=0.3)
    chance = np.zeros(len(right))
    for name in games:
        chance[group == name] = (
            regression().fit(evidence[group != name], right[group != name])
            .predict_proba(evidence[group == name])[:, 1]
        )
    print(f"Brier score {np.mean((chance - right) ** 2):.3f}, "
          f"always saying the average {right.mean():.2f} scores {right.var():.3f}")
    for low, high in ((0, 0.4), (0.4, 0.6), (0.6, 0.8), (0.8, 1)):
        part = (chance >= low) & (chance < high)
        if part.any():
            print(f"  said {chance[part].mean():.0%}: {right[part].mean():.0%} exact ({part.sum()})")

    final = regression().fit(evidence, right)
    model = {target: export(classifier) for target, classifier in fit([*games.values()]).items()}
    model["exact"] = {"base": float(final.intercept_[0]), "weights": final.coef_[0].tolist()}
    (HERE.parent / "src/model.json").write_text(json.dumps(model, separators=(",", ":")) + "\n")


main()
