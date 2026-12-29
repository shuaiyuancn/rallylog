"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const video = $("video");
  const url = `${$("review").dataset.game}/rallies`;

  const SPEEDS = [0.25, 0.5, 1, 2, 4, 8, 16];
  const FRAME = 1 / 30;
  const MIN_LENGTH = 0.1;
  const NEAR_WINDOW = 60;
  const RETRY_MS = 3000;

  // The marks: `rallies` is sorted and never overlaps, `open` is a start
  // that has no end yet.
  let rallies = [];
  let open = null;
  let selected = null;
  const undo = [];

  let stored = null; // What the server has. Null until loaded.
  let saving = false;
  let conflict = false;
  let stopAt = null; // Where a replay ends.

  const round = (t) => Math.round(t * 1000) / 1000;
  const now = () => round(video.currentTime);
  const same = (a, b) =>
    a.length === b.length &&
    a.every((r, i) => r.start_s === b[i].start_s && r.end_s === b[i].end_s);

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
    selected = result ? next.indexOf(result) : null;
    say("");
    drawMarks();
    save();
  }

  function needSelection(change) {
    if (selected === null) return say("Select a rally in the list first");
    edit((list) => change(list, list[selected]));
  }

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
      const rally = { start_s: open, end_s: now() };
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
        const second = { start_s: t, end_s: rally.end_s };
        rally.end_s = t;
        list.push(second);
        return second;
      });
    },
    "set-start"() {
      const t = now();
      needSelection((_, rally) => {
        rally.start_s = t;
        return rally;
      });
    },
    "set-end"() {
      const t = now();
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
        list.splice(selected + 1, 1);
        return rally;
      });
    },
    remove() {
      needSelection((list) => {
        list.splice(selected, 1);
        return null;
      });
    },
    undo() {
      if (conflict || !undo.length) return;
      ({ rallies, open } = undo.pop());
      selected = null;
      say("");
      drawMarks();
      save();
    },
    replay() {
      if (selected === null) return say("Select a rally in the list first");
      video.currentTime = rallies[selected].start_s;
      setSpeed(1);
      stopAt = rallies[selected].end_s;
      video.play();
    },
  };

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
    if (!conflict) showSaved("Saved");
  }

  async function load() {
    try {
      const response = await fetch(url);
      if (!response.ok) throw new Error(response.statusText);
      stored = await response.json();
      rallies = stored;
      showSaved("Saved");
      drawMarks();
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

  function drawStrip(strip, start, length) {
    const t = video.currentTime;
    const blocks = rallies.map((r, i) =>
      block(i === selected ? "rally selected" : "rally", r.start_s, r.end_s, start, length),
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
    video.currentTime = rallies[i].start_s;
    stopAt = null;
    drawMarks();
  }

  function drawMarks() {
    $("count").textContent = rallies.length;
    $("list").replaceChildren(
      ...rallies.map((r, i) => {
        const item = document.createElement("li");
        const button = document.createElement("button");
        button.type = "button";
        const cells = [
          i + 1,
          `${format(r.start_s)} – ${format(r.end_s)}`,
          `${(r.end_s - r.start_s).toFixed(1)}s`,
        ];
        for (const text of cells) {
          const span = document.createElement("span");
          span.textContent = text;
          button.append(span);
        }
        button.classList.toggle("selected", i === selected);
        button.addEventListener("click", () => select(i));
        item.append(button);
        return item;
      }),
    );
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
    if (event.altKey || event.metaKey) return;
    // A button reached with Tab keeps its usual keys.
    if (event.target.closest("button, a") && (key === " " || key === "enter")) return;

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
    if (event.target.closest("button")) event.preventDefault();
  });

  video.addEventListener("play", tick);
  for (const name of ["pause", "seeked", "loadedmetadata"]) {
    video.addEventListener(name, drawPosition);
  }
  video.addEventListener("click", actions.play);
  video.addEventListener("error", () => say("The video could not be played"));
  addEventListener("beforeunload", (event) => {
    if (open !== null || (stored && !conflict && !same(stored, rallies))) {
      event.preventDefault();
    }
  });

  load();
})();
