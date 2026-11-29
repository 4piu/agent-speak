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

  function apply(choice) {
    if (choice === "auto") delete root.dataset.theme;
    else root.dataset.theme = choice;
  }

  apply(saved());

  document.addEventListener("DOMContentLoaded", function () {
    var buttons = document.querySelectorAll("[data-theme-choice]");
    function mark(choice) {
      buttons.forEach(function (button) {
        button.setAttribute("aria-pressed", String(button.dataset.themeChoice === choice));
      });
    }
    buttons.forEach(function (button) {
      button.addEventListener("click", function () {
        var choice = button.dataset.themeChoice;
        try {
          if (choice === "auto") localStorage.removeItem(KEY);
          else localStorage.setItem(KEY, choice);
        } catch (_) {}
        apply(choice);
        mark(choice);
      });
    });
    mark(saved());
  });
})();
