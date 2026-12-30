"""Trains src/model.json and reports how well it does on a game it has not seen.

Usage: python3 train.py DIRECTORY

rallies.json holds rallies the user marked by hand, and teaches the model where
rallies are. answers.json holds suggestions the user has checked, and whether
they accepted them without a change. It teaches the model its probabilities.

DIRECTORY holds one GAME.csv for each game in both files, written by
`cargo run --release --example features -- VIDEO CORNERS > GAME.csv`.
Needs numpy and scikit-learn.
"""

import json
import sys
from pathlib import Path

import numpy as np
from sklearn.ensemble import HistGradientBoostingClassifier
from sklearn.linear_model import LogisticRegression
from sklearn.model_selection import StratifiedKFold, cross_val_predict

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


def answered(model, directory):
    """The evidence for every suggestion the user has checked, and the answer."""
    evidence, accepted = [], []
    for name, answers in json.loads((HERE / "answers.json").read_text()).items():
        found = suggest(model, np.loadtxt(directory / f"{name}.csv", delimiter=","))
        matched = 0
        for start, end, yes in answers:
            for suggestion in found:
                # An answer says nothing about a suggestion with other times.
                if exact(suggestion, [(start, end)]):
                    evidence.append(suggestion[2])
                    accepted.append(yes)
                    matched += 1
        print(f"{name}: {matched} of {len(answers)} answers still fit a suggestion")
    return np.array(evidence), np.array(accepted)


def main():
    directory = Path(sys.argv[1])
    games = load(directory)

    # Suggestions for each game from a model that only saw the other games.
    for name, (rows, _, rallies) in games.items():
        found = suggest(fit([game for other, game in games.items() if other != name]), rows)
        overlap = [[min(b, d) - max(a, c) > 0.3 * (b - a) for c, d, _ in found] for a, b in rallies]
        overlap = np.array(overlap)
        print(
            f"{name}: {len(rallies)} rallies, {len(found)} suggestions, "
            f"{overlap.any(1).sum()} rallies found, "
            f"{sum(exact(suggestion, rallies) for suggestion in found)} suggestions exact, "
            f"{(~overlap.any(0)).sum()} suggestions with no rally"
        )

    final = fit([*games.values()])
    evidence, accepted = answered(final, directory)
    regression = LogisticRegression(C=0.3)
    # The chance for each answer from a fit that did not see it.
    folds = StratifiedKFold(8, shuffle=True, random_state=0)
    chance = cross_val_predict(regression, evidence, accepted, cv=folds, method="predict_proba")[:, 1]
    print(f"{accepted.mean():.0%} of {len(accepted)} accepted")
    for limit in (0.7, 0.8, 0.9):
        part = chance >= limit
        print(f"  said {limit:.0%} or more: {accepted[part].mean():.0%} accepted ({part.sum()})")
    regression.fit(evidence, accepted)

    model = {target: export(classifier) for target, classifier in final.items()}
    model["accept"] = {
        "base": float(regression.intercept_[0]),
        "weights": regression.coef_[0].tolist(),
    }
    (HERE.parent / "src/model.json").write_text(json.dumps(model, separators=(",", ":")) + "\n")


main()
