"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const video = $("video");
  const game = $("review").dataset.game;
  const url = `${game}/rallies`;

  const SPEEDS = [0.25, 0.5, 1, 2, 4, 8, 16];
  const FRAME = 1 / 30;
  const MIN_LENGTH = 0.1;
  const NEAR_WINDOW = 60;
  const RETRY_MS = 3000;
  const SEARCH_POLL_MS = 2000;
  const SHOWN_ENDING = 4; // Seconds of a rally to play when asking how it ended.
  const ENDINGS = {
    winner: "won: my winner",
    their_mistake: "won: their mistake",
    their_winner: "lost: their winner",
    net: "lost: net",
    out: "lost: out",
    let: "replayed",
  };
  const AROUND = 1; // Seconds shown before and after a suggestion.

  // The marks: `rallies` is sorted and never overlaps, `open` is a start
  // that has no end yet.
  let rallies = [];
  let open = null;
  let selected = null;
  const undo = [];

  // Suggested rallies. One counts as confirmed once a rally covers it, so only
  // rejections are stored with it.
  let suggestions = [];
  let picked = null; // The suggestion being checked, instead of `selected`.
  let answersToSend = 0;
  let court = null;
  let guesses = []; // What a hosted model says about how rallies ended.

  let stored = null; // What the server has. Null until loaded.
  let saving = false;
  let conflict = false;
  let stopAt = null; // Where a replay ends.

  const round = (t) => Math.round(t * 1000) / 1000;
  const now = () => round(video.currentTime);
  const same = (a, b) =>
    a.length === b.length &&
    a.every((r, i) => ["start_s", "end_s", "ending"].every((key) => r[key] === b[i][key]));

  function format(t) {
    const tenths = Math.round(t * 10);
    const h = Math.floor(tenths / 36000);
    const m = Math.floor(tenths / 600) % 60;
    const s = (Math.floor(tenths / 10) % 60).toString().padStart(2, "0");
    const rest = `${s}.${tenths % 10}`;
    return h ? `${h}:${m.toString().padStart(2, "0")}:${rest}` : `${m}:${rest}`;
  }

  function say(text) {
    $("message").textContent = text;
  }

  // ---- Changing the marks

  // Applies a change if the result is valid. `change` gets a copy of the
  // rallies and returns the rally to select, or a string saying what is wrong.
  function edit(change, nextOpen = open) {
    if (stored === null || conflict) return;
    const next = rallies.map((r) => ({ ...r }));
    const result = change(next);
    if (typeof result === "string") return say(result);
    next.sort((a, b) => a.start_s - b.start_s);
    if (next.some((r) => r.end_s - r.start_s < MIN_LENGTH)) {
      return say("The end has to come after the start");
    }
    if (next.some((r, i) => i > 0 && r.start_s < next[i - 1].end_s)) {
      return say("That would overlap another rally");
    }
    undo.push({ rallies, open });
    rallies = next;
    open = nextOpen;
    picked = null;
    selected = result ? next.indexOf(result) : null;
    say("");
    drawMarks();
    save();
  }

  function needSelection(change) {
    if (selected === null) return say("Select a rally in the list first");
    edit((list) => change(list, list[selected]));
  }

  // ---- Suggestions

  const overlap = (a, b) => Math.min(a.end_s, b.end_s) - Math.max(a.start_s, b.start_s);
  const covers = (rally, s) =>
    overlap(rally, s) > Math.min(rally.end_s - rally.start_s, s.end_s - s.start_s) / 2;
  const unanswered = () =>
    suggestions.filter((s) => !s.rejected && !rallies.some((r) => covers(r, s)));

  // A rally at a suggestion, with the given times if any. It gives way to the
  // rallies around it, which the user has set.
  function rallyAt({ start_s, end_s }, list, times = {}) {
    const rally = { start_s, end_s, ending: null, ...times };
    const middle = (start_s + end_s) / 2;
    for (const other of list) {
      if (overlap(other, rally) <= 0) continue;
      if (other.end_s < middle) rally.start_s = other.end_s;
      else if (other.start_s > middle) rally.end_s = other.start_s;
    }
    return rally;
  }

  function confirmPicked(times) {
    const suggestion = picked;
    edit((list) => {
      const rally = rallyAt(suggestion, list, times);
      list.push(rally);
      return rally;
    });
  }

  const percent = (s) => Math.round(s.probability * 100);
  const likely = () => left.filter((s) => percent(s) >= Number($("at-least").value));

  function drawConfirmAll() {
    const count = likely().length;
    $("confirm-all").textContent = `Confirm all ${count}`;
    $("confirm-all").disabled = !count;
  }

  $("at-least").addEventListener("change", () => {
    drawConfirmAll();
    $("at-least").blur(); // Back to the keys of the page.
  });

  // ---- How rallies ended

  function askAfter(time) {
    const open = rallies.filter((r) => !r.ending);
    if (!open.length) return say("Every rally has an answer");
    const next = open.find((r) => r.start_s > time) ?? open[0];
    select(rallies.indexOf(next));
    video.currentTime = Math.max(next.end_s - SHOWN_ENDING, next.start_s);
    setSpeed(1);
    stopAt = Math.min(next.end_s + AROUND, video.duration || Infinity);
    video.play();
  }

  function answer(ending) {
    if (picked) {
      const { start_s } = picked;
      confirmPicked({ ending });
      if (!picked && unanswered().length) pickAfter(start_s);
      return;
    }
    if (selected === null) return say("Select a rally in the list first");
    const { start_s } = rallies[selected];
    needSelection((_, rally) => {
      rally.ending = ending;
      return rally;
    });
    if (ending) askAfter(start_s);
  }

  const SAME_END = 1; // Seconds between a rally's end and the guess about it.
  function guessFor(rally) {
    if (!rally || rally.ending) return null;
    const off = (guess) => Math.abs(guess.end_s - rally.end_s);
    const near = guesses.filter((g) => off(g) <= SAME_END).sort((a, b) => off(a) - off(b));
    return near[0] ?? null;
  }
  const describe = (guess) =>
    `Gemini: ${ENDINGS[guess.ending]}, ${Math.round(guess.confidence * 100)}%`;

  async function loadGuesses() {
    try {
      const response = await fetch(`${game}/labels`);
      if (response.ok) guesses = await response.json();
    } catch {
      // They only help, so the page works without them.
    }
    if (guesses.length) drawMarks();
  }

  function pick(suggestion) {
    picked = suggestion;
    selected = null;
    say("");
    drawMarks();
    playPicked();
  }

  function playPicked() {
    video.currentTime = Math.max(picked.start_s - AROUND, 0);
    stopAt = Math.min(picked.end_s + AROUND, video.duration || Infinity);
    video.play();
  }

  function pickAfter(time) {
    const left = unanswered();
    if (!left.length) return say("No suggestions left to check");
    pick(left.find((s) => s.start_s > time) ?? left[0]);
  }

  async function sendRejected(suggestion) {
    answersToSend += 1;
    for (;;) {
      let status = 0;
      try {
        const response = await fetch(`${game}/suggestions/${suggestion.id}`, {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ rejected: suggestion.rejected }),
        });
        status = response.status;
      } catch {
        // No connection: tried again below.
      }
      // 404: a new search has replaced this suggestion.
      if (status === 204 || status === 404) break;
      showSaved("Not saved. Trying again", true);
      await new Promise((resolve) => setTimeout(resolve, RETRY_MS));
    }
    answersToSend -= 1;
    if (!answersToSend && !saving && !conflict) showSaved("Saved");
  }

  function setRejected(suggestion, rejected) {
    suggestion.rejected = rejected;
    // One request at a time, so that the last answer is the one that stays.
    suggestion.sent = (suggestion.sent ?? Promise.resolve()).then(() => sendRejected(suggestion));
  }

  async function loadSuggestions() {
    let found;
    try {
      const response = await fetch(`${game}/suggestions`);
      if (!response.ok) throw new Error(response.statusText);
      found = await response.json();
    } catch {
      $("searching").textContent = "Could not load the suggestions. Trying again";
      setTimeout(loadSuggestions, RETRY_MS);
      return;
    }
    court = found.court ?? found.last_court;
    $("mark-court").disabled = false;
    $("mark-court").textContent = !found.court
      ? "Mark the court corners"
      : found.search ? "Suggest again" : "Suggest rallies";
    const searching = found.search === "queued" || found.search === "running";
    if (searching) {
      $("searching").textContent = "Looking for rallies. You can go on marking.";
      setTimeout(loadSuggestions, SEARCH_POLL_MS);
      return;
    }
    $("searching").textContent = found.search === "failed"
      ? `No suggestions: ${found.error}`
      : found.court ? "" : "Not marked yet. Needed to find rallies and measure your movement.";
    if (!found.court && location.hash === "#corners") {
      // Only once: the page asks for suggestions again later.
      history.replaceState(null, "", location.pathname);
      if (video.videoWidth) actions["mark-court"]();
      else video.addEventListener("loadedmetadata", actions["mark-court"], { once: true });
    }
    suggestions = found.candidates;
    picked = null;
    drawMarks();
  }

  // ---- Marking the court

  const CORNERS = ["near_left", "near_right", "net_right", "net_left"];
  let corners = null; // While the user is dragging them.

  function drawCourt() {
    $("marking").hidden = $("court").hidden = corners === null;
    if (corners === null) return;
    // The picture keeps its shape, so it may not fill the video element.
    const scale = Math.min(
      video.clientWidth / video.videoWidth,
      video.clientHeight / video.videoHeight,
    );
    const [width, height] = [video.videoWidth * scale, video.videoHeight * scale];
    Object.assign($("court").style, {
      left: `${(video.clientWidth - width) / 2}px`,
      top: `${(video.clientHeight - height) / 2}px`,
      width: `${width}px`,
      height: `${height}px`,
    });
    for (const dot of $("court").querySelectorAll("button")) {
      const [x, y] = corners[dot.dataset.corner];
      dot.style.left = `${x * 100}%`;
      dot.style.top = `${y * 100}%`;
    }
    const points = CORNERS.map((name) => corners[name].join(",")).join(" ");
    $("court").querySelector("polygon").setAttribute("points", points);
  }

  for (const dot of $("court").querySelectorAll("button")) {
    dot.addEventListener("pointerdown", (event) => dot.setPointerCapture(event.pointerId));
    dot.addEventListener("pointermove", (event) => {
      if (!dot.hasPointerCapture(event.pointerId)) return;
      const box = $("court").getBoundingClientRect();
      const share = (value) => Math.min(Math.max(value, 0), 1);
      corners[dot.dataset.corner] = [
        share((event.clientX - box.left) / box.width),
        share((event.clientY - box.top) / box.height),
      ];
      drawCourt();
    });
  }
  addEventListener("resize", drawCourt);

  const actions = {
    play() {
      stopAt = null;
      if (video.paused) video.play();
      else video.pause();
    },
    start() {
      const t = now();
      if (rallies.some((r) => t >= r.start_s && t < r.end_s)) {
        return say("There is already a rally here");
      }
      edit(() => null, t);
    },
    end() {
      if (open === null) return say("Press S where the rally starts first");
      const rally = { start_s: open, end_s: now(), ending: null };
      edit((list) => {
        list.push(rally);
        return rally;
      }, null);
    },
    split() {
      const t = now();
      edit((list) => {
        const rally = list.find((r) => t > r.start_s && t < r.end_s);
        if (!rally) return "There is no rally here to split";
        const second = { start_s: t, end_s: rally.end_s, ending: rally.ending };
        rally.end_s = t;
        rally.ending = null;
        list.push(second);
        return second;
      });
    },
    "set-start"() {
      const t = now();
      if (picked) return confirmPicked({ start_s: t });
      needSelection((_, rally) => {
        rally.start_s = t;
        return rally;
      });
    },
    "set-end"() {
      const t = now();
      if (picked) return confirmPicked({ end_s: t });
      needSelection((_, rally) => {
        rally.end_s = t;
        return rally;
      });
    },
    merge() {
      needSelection((list, rally) => {
        const next = list[selected + 1];
        if (!next) return "There is no rally after this one";
        rally.end_s = next.end_s;
        rally.ending = next.ending;
        list.splice(selected + 1, 1);
        return rally;
      });
    },
    remove() {
      if (picked) return actions.reject();
      needSelection((list) => {
        list.splice(selected, 1);
        return null;
      });
    },
    undo() {
      if (conflict || !undo.length) return;
      const last = undo.pop();
      if (last.rejected) {
        setRejected(last.rejected, false);
        return pick(last.rejected);
      }
      ({ rallies, open } = last);
      selected = picked = null;
      say("");
      drawMarks();
      save();
    },
    confirm() {
      if (!picked) return say("Pick a suggestion first");
      const { start_s } = picked;
      confirmPicked();
      // Still picked if the marks around it left no room.
      if (!picked && unanswered().length) pickAfter(start_s);
    },
    "confirm-all"() {
      const all = likely();
      if (!all.length) return;
      edit((list) => {
        list.push(...all.map((s) => rallyAt(s, list)));
        return null;
      });
    },
    reject() {
      if (!picked) return say("Pick a suggestion first");
      const suggestion = picked;
      undo.push({ rejected: suggestion });
      setRejected(suggestion, true);
      picked = null;
      drawMarks();
      if (unanswered().length) pickAfter(suggestion.start_s);
    },
    next() {
      pickAfter(picked?.start_s ?? now());
    },
    "mark-court"() {
      if (!video.videoWidth) return say("Wait until the video has loaded");
      video.pause();
      corners = {
        near_left: [0.1, 0.95],
        near_right: [0.9, 0.95],
        net_right: [0.65, 0.7],
        net_left: [0.35, 0.7],
        ...court,
      };
      drawCourt();
    },
    "cancel-court"() {
      corners = null;
      drawCourt();
    },
    async "save-court"() {
      let status = 0;
      try {
        const response = await fetch(`${game}/court`, {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(corners),
        });
        status = response.status;
      } catch {
        // No connection: reported below.
      }
      if (status === 400) return say("The dots do not outline the near half of a court");
      if (status !== 202) return say("Could not start the search. Try again");
      say("");
      actions["cancel-court"]();
      loadSuggestions();
    },
    replay() {
      if (picked) return playPicked();
      if (selected === null) return say("Select a rally in the list first");
      video.currentTime = rallies[selected].start_s;
      setSpeed(1);
      stopAt = rallies[selected].end_s;
      video.play();
    },
  };

  for (const ending of Object.keys(ENDINGS)) actions[`end-${ending}`] = () => answer(ending);
  actions["accept-guess"] = () => {
    const guess = guessFor(rallies[selected]);
    if (!guess) return say("There is no answer from Gemini here");
    answer(guess.ending);
  };
  actions["end-none"] = () => answer(null);

  // ---- Saving

  function showSaved(text, bad = false) {
    $("saved").textContent = text;
    $("saved").classList.toggle("bad", bad);
  }

  async function save() {
    if (saving || conflict) return;
    saving = true;
    while (!same(stored, rallies)) {
      const after = rallies;
      let status = 0;
      try {
        const response = await fetch(url, {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ before: stored, after }),
        });
        status = response.status;
      } catch {
        // No connection: handled as a failure below.
      }
      if (status === 204) {
        stored = after;
      } else if (status === 409) {
        conflict = true;
        showSaved("Changed in another tab. Reload this page to go on.", true);
        break;
      } else {
        showSaved("Not saved. Trying again", true);
        await new Promise((resolve) => setTimeout(resolve, RETRY_MS));
      }
    }
    saving = false;
    if (!conflict && !answersToSend) showSaved("Saved");
  }

  async function load() {
    try {
      const response = await fetch(url);
      if (!response.ok) throw new Error(response.statusText);
      stored = await response.json();
      rallies = stored;
      showSaved("Saved");
      drawMarks();
      loadSuggestions();
      loadGuesses();
    } catch {
      showSaved("Could not load the marks. Reload the page.", true);
    }
  }

  // ---- Drawing

  function block(kind, from, to, start, length) {
    const div = document.createElement("div");
    div.className = kind;
    div.style.left = `${((from - start) / length) * 100}%`;
    if (to !== null) div.style.width = `${((to - from) / length) * 100}%`;
    return div;
  }

  let left = []; // The unanswered suggestions, as last drawn.

  function drawStrip(strip, start, length) {
    const t = video.currentTime;
    const blocks = left.map((s) =>
      block(s === picked ? "suggestion selected" : "suggestion", s.start_s, s.end_s, start, length),
    );
    blocks.push(
      ...rallies.map((r, i) =>
        block(i === selected ? "rally selected" : "rally", r.start_s, r.end_s, start, length),
      ),
    );
    if (open !== null) {
      blocks.push(block("open", Math.min(open, t), Math.max(open, t), start, length));
    }
    blocks.push(block("playhead", t, null, start, length));
    strip.replaceChildren(...blocks);
  }

  const nearStart = () => video.currentTime - NEAR_WINDOW / 2;

  function drawPosition() {
    $("time").textContent = format(video.currentTime);
    if (!video.duration) return;
    drawStrip($("whole"), 0, video.duration);
    drawStrip($("near"), nearStart(), NEAR_WINDOW);
  }

  function select(i) {
    selected = i;
    picked = null;
    video.currentTime = rallies[i].start_s;
    stopAt = null;
    drawMarks();
  }

  function row(cells, className, isSelected, onClick) {
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    for (const text of cells) {
      const span = document.createElement("span");
      span.textContent = text;
      button.append(span);
    }
    button.classList.toggle("selected", isSelected);
    button.addEventListener("click", onClick);
    item.append(button);
    return item;
  }

  const times = (r) => `${format(r.start_s)} – ${format(r.end_s)}`;

  function drawMarks() {
    left = unanswered();
    $("count").textContent = rallies.length;
    $("answering").hidden = !left.length;
    const guess = guessFor(rallies[selected]);
    $("guessing").hidden = !guess;
    if (guess) $("guess").textContent = `${describe(guess)}. ${guess.reason}`;
    drawConfirmAll();
    // The main button is the one that comes next.
    for (const [action, isNext] of [["start", open === null], ["end", open !== null]]) {
      document.querySelector(`[data-action="${action}"]`).classList.toggle("primary", isNext);
    }
    $("left").textContent = left.length
      ? `${left.length} suggested, not checked yet. The percentage is the chance that you will accept it as it is, judged by your answers so far.`
      : "";
    const rows = rallies.map((r, i) => [
      r.start_s,
      row([i + 1, times(r), `${(r.end_s - r.start_s).toFixed(1)}s`, ENDINGS[r.ending] ?? (guessFor(r) ? describe(guessFor(r)) : "")], "", i === selected, () =>
        select(i),
      ),
    ]);
    for (const s of left) {
      rows.push([s.start_s, row(["?", times(s), `${percent(s)}%`], "suggestion", s === picked, () => pick(s))]);
    }
    rows.sort((a, b) => a[0] - b[0]);
    $("list").replaceChildren(...rows.map(([, item]) => item));
    $("list").querySelector(".selected")?.scrollIntoView({ block: "nearest" });
    drawPosition();
  }

  // ---- Moving around

  function move(seconds) {
    stopAt = null;
    const end = video.duration || 0;
    video.currentTime = Math.min(Math.max(video.currentTime + seconds, 0), end);
  }

  function setSpeed(speed) {
    video.playbackRate = speed;
    $("speed").textContent = `${speed}×`;
  }

  function changeSpeed(step) {
    const i = SPEEDS.indexOf(video.playbackRate) + step;
    if (i >= 0 && i < SPEEDS.length) setSpeed(SPEEDS[i]);
  }

  function tick() {
    if (stopAt !== null && video.currentTime >= stopAt) {
      video.pause();
      video.currentTime = stopAt;
      stopAt = null;
    }
    drawPosition();
    if (!video.paused) requestAnimationFrame(tick);
  }

  function seekOn(strip, start, length) {
    const seek = (event) => {
      if (!video.duration) return;
      const box = strip.getBoundingClientRect();
      const t = strip.from + ((event.clientX - box.left) / box.width) * length();
      stopAt = null;
      video.currentTime = Math.min(Math.max(t, 0), video.duration);
    };
    strip.addEventListener("pointerdown", (event) => {
      // Fixed for the drag, because the close-up moves with the position.
      strip.from = start();
      strip.setPointerCapture(event.pointerId);
      seek(event);
    });
    strip.addEventListener("pointermove", (event) => {
      if (strip.hasPointerCapture(event.pointerId)) seek(event);
    });
  }

  seekOn($("whole"), () => 0, () => video.duration);
  seekOn($("near"), nearStart, () => NEAR_WINDOW);

  const keys = {
    " ": actions.play,
    s: actions.start,
    e: actions.end,
    x: actions.split,
    m: actions.merge,
    "[": actions["set-start"],
    "]": actions["set-end"],
    delete: actions.remove,
    y: actions.confirm,
    n: actions.reject,
    j: actions.next,
    g: actions["accept-guess"],
    t: () => askAfter(selected === null ? now() : rallies[selected].start_s),
    0: actions["end-none"],
    1: actions["end-winner"],
    2: actions["end-their_mistake"],
    3: actions["end-their_winner"],
    4: actions["end-net"],
    5: actions["end-out"],
    6: actions["end-let"],
    enter: actions.replay,
    arrowup: () => changeSpeed(1),
    arrowdown: () => changeSpeed(-1),
    ",": () => {
      video.pause();
      move(-FRAME);
    },
    ".": () => {
      video.pause();
      move(FRAME);
    },
  };

  document.addEventListener("keydown", (event) => {
    const key = event.key.toLowerCase();
    if (event.altKey || event.metaKey || event.target.closest("select")) return;
    // A button reached with Tab keeps its usual keys.
    if (event.target.closest("button, a, summary") && (key === " " || key === "enter")) return;

    let action;
    if (key === "arrowleft" || key === "arrowright") {
      const size = event.ctrlKey ? 60 : event.shiftKey ? 1 : 5;
      action = () => move(key === "arrowleft" ? -size : size);
    } else if (event.ctrlKey) {
      action = key === "z" ? actions.undo : undefined;
    } else {
      action = keys[key];
    }
    if (!action) return;
    event.preventDefault();
    action();
  });

  for (const button of document.querySelectorAll("[data-action]")) {
    button.addEventListener("click", actions[button.dataset.action]);
  }
  // Keep the keyboard on the video after a mouse click on a button.
  $("review").addEventListener("mousedown", (event) => {
    if (event.target.closest("button, summary")) event.preventDefault();
  });

  video.addEventListener("play", tick);
  for (const name of ["pause", "seeked", "loadedmetadata"]) {
    video.addEventListener(name, drawPosition);
  }
  video.addEventListener("click", actions.play);
  video.addEventListener("error", () => say("The video could not be played"));
  addEventListener("beforeunload", (event) => {
    if (open !== null || answersToSend || (stored && !conflict && !same(stored, rallies))) {
      event.preventDefault();
    }
  });

  load();
})();
