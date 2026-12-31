"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const POLL_MS = 3000;
  // A small copy is at most 4 Mbps, so this is over half an hour of play.
  const LARGE = 1e9;
  const VIDEO = /\.(mp4|mov|m4v|mkv|avi|mts|m2ts|webm)$/i;

  const queue = [];
  let sending = false;

  const stem = (name) => name.replace(/\.[^.]+$/, "").trim();
  const size = (bytes) =>
    bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.max(1, Math.round(bytes / 1e6))} MB`;

  function element(tag, className, text = "") {
    const e = document.createElement(tag);
    e.className = className;
    e.textContent = text;
    return e;
  }

  // Titles already on the server or waiting to be sent.
  const taken = new Set();
  const known = () => [...document.querySelectorAll("#games [data-title]")].map((e) => e.dataset.title);

  function add(files) {
    const sorted = [...files].sort((a, b) =>
      a.name.localeCompare(b.name, undefined, { numeric: true }),
    );
    for (const file of sorted) {
      const row = element("li", "");
      const item = { file, find: $("find").checked, row, state: element("span", "state") };
      row.append(element("span", "name", `${file.name} (${size(file.size)})`), item.state);
      $("uploads").append(row);

      const title = stem(file.name);
      if (!file.type.startsWith("video/") && !VIDEO.test(file.name)) {
        show(item, "Not a video, skipped", true);
      } else if (taken.has(title) || known().includes(title)) {
        hold(item, "There is already a session with this name.", "Upload anyway");
      } else if (file.size > LARGE) {
        hold(item, "This looks like a full-size original. The small copy is in “for rallylog”.", "Upload anyway");
      } else {
        send(item);
      }
      taken.add(title);
    }
  }

  function show(item, text, bad = false) {
    item.state.replaceChildren(text);
    item.state.classList.toggle("bad", bad);
  }

  function hold(item, why, label) {
    show(item, `${why} `, true);
    const button = element("button", "", label);
    button.type = "button";
    button.addEventListener("click", () => send(item));
    item.state.append(button);
  }

  function send(item) {
    show(item, "Waiting");
    queue.push(item);
    next();
  }

  // One at a time, so a slow connection finishes some sessions early.
  function next() {
    if (sending || !queue.length) return;
    sending = true;
    const item = queue.shift();
    const bar = element("progress", "");
    bar.max = 1;
    bar.value = 0;
    bar.setAttribute("aria-label", `Uploading ${item.file.name}`);
    show(item, "Uploading ");
    item.state.append(bar);

    const request = new XMLHttpRequest();
    request.upload.addEventListener("progress", (event) => {
      if (event.lengthComputable) bar.value = event.loaded / event.total;
    });
    request.addEventListener("loadend", () => {
      if (request.status === 200) {
        const link = element("a", "", "Uploaded");
        link.href = request.responseURL;
        show(item, "");
        item.state.append(link);
      } else {
        hold(item, "The upload failed.", "Try again");
      }
      sending = false;
      refresh();
      next();
    });
    const form = new FormData();
    if (item.find) form.append("find_rallies", "1");
    form.append("video", item.file);
    request.open("POST", "/games");
    request.send(form);
  }

  // ---- Keeping the list of sessions current

  let timer = null;
  async function refresh() {
    clearTimeout(timer);
    try {
      const response = await fetch("/");
      if (response.ok) {
        const page = new DOMParser().parseFromString(await response.text(), "text/html");
        $("games").replaceWith(page.getElementById("games"));
        localTimes();
      }
    } catch {
      // The server is away for a moment. Try again below.
    }
    poll();
  }
  function poll() {
    clearTimeout(timer);
    if ("busy" in $("games").dataset) timer = setTimeout(refresh, POLL_MS);
  }

  $("files").addEventListener("change", (event) => {
    add(event.target.files);
    event.target.value = "";
  });
  // Anywhere on the page, because a missed drop would open the video instead.
  addEventListener("dragover", (event) => {
    event.preventDefault();
    $("drop").classList.add("over");
  });
  addEventListener("dragleave", (event) => {
    if (!event.relatedTarget) $("drop").classList.remove("over");
  });
  addEventListener("drop", (event) => {
    event.preventDefault();
    $("drop").classList.remove("over");
    add(event.dataTransfer.files);
  });
  addEventListener("beforeunload", (event) => {
    if (sending || queue.length) event.preventDefault();
  });
  poll();
})();
