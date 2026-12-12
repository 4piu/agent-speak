// Applies the saved theme before first paint (loaded in <head>, not deferred),
// then wires any theme switch on the page. Auto follows the system setting.
(function () {
  "use strict";
  var KEY = "agent-speak-theme";
  var root = document.documentElement;

  function saved() {
    try {
      var value = localStorage.getItem(KEY);
      return value === "light" || value === "dark" ? value : "auto";
    } catch (_) {
      return "auto";
    }
  }

  var system = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;

  function apply(choice) {
    if (choice === "auto") delete root.dataset.theme;
    else root.dataset.theme = choice;
    // Web Awesome's components follow the class.
    var dark = choice === "dark" || (choice === "auto" && !!system && system.matches);
    root.classList.toggle("wa-dark", dark);
  }

  if (system && system.addEventListener) {
    system.addEventListener("change", function () {
      apply(saved());
    });
  }

  apply(saved());

  var NAMES = { auto: "Auto", light: "Light", dark: "Dark" };
  var NEXT = { auto: "light", light: "dark", dark: "auto" };

  function choose(choice) {
    try {
      if (choice === "auto") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, choice);
    } catch (_) {}
    apply(choice);
    mark(choice);
  }

  // Every theme control on the page shows the choice: the header's cycle
  // button and any Auto / Light / Dark set.
  function mark(choice) {
    document.querySelectorAll("[data-theme-choice]").forEach(function (button) {
      button.setAttribute("aria-pressed", String(button.dataset.themeChoice === choice));
    });
    document.querySelectorAll("[data-theme-cycle]").forEach(function (button) {
      var label = "Theme: " + NAMES[choice];
      button.dataset.current = choice;
      button.setAttribute("aria-label", label);
      button.title = label;
    });
  }

  // Delegated, so controls in pages swapped in later work too.
  document.addEventListener("click", function (event) {
    var cycle = event.target.closest && event.target.closest("[data-theme-cycle]");
    if (cycle) return choose(NEXT[saved()]);
    var button = event.target.closest && event.target.closest("[data-theme-choice]");
    if (button) choose(button.dataset.themeChoice);
  });
  document.addEventListener("DOMContentLoaded", function () { mark(saved()); });
  document.addEventListener("htmx:afterSettle", function () { mark(saved()); });
})();
