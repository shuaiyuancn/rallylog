"use strict";
(() => {
  // Shows what a bar or a part of the court stands for, by mouse or keyboard.
  const tip = document.createElement("div");
  tip.id = "tip";
  tip.hidden = true;
  tip.setAttribute("aria-hidden", "true"); // The marks carry the same text.
  document.body.append(tip);

  function show(event) {
    const mark = event.target.closest("[data-tip]");
    tip.hidden = !mark;
    if (!mark) return;
    tip.textContent = mark.dataset.tip;
    const box = (mark.querySelector(".bar") ?? mark).getBoundingClientRect();
    const left = box.left + box.width / 2 - tip.offsetWidth / 2;
    const above = box.top - tip.offsetHeight - 6;
    tip.style.left = `${Math.max(8, Math.min(left, innerWidth - tip.offsetWidth - 8))}px`;
    tip.style.top = `${above < 8 ? box.bottom + 6 : above}px`;
  }
  addEventListener("pointerover", show);
  addEventListener("focusin", show);
  addEventListener("scroll", () => (tip.hidden = true), true);
  addEventListener("keydown", (event) => {
    if (event.key === "Escape") tip.hidden = true;
  });
})();
