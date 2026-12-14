// Applies the saved theme before first paint (loaded in <head>, not deferred),
// then wires any theme switch on the page. Auto follows the system setting.
// Also the pages' words for scripts (say) and the language menu.

// The page's messages for scripts, in its language (from the server's
// message files: the `js-` ones). `{$name}` takes values[name].
window.say = function (key, values) {
  var messages = window.say.messages;
  if (!messages) {
    try {
      var element = document.getElementById("messages");
      messages = window.say.messages = element ? JSON.parse(element.textContent) : {};
    } catch (_) {
      messages = window.say.messages = {};
    }
  }
  var text = Object.prototype.hasOwnProperty.call(messages, key) ? messages[key] : key;
  return text.replace(/\{\$(\w+)\}/g, function (all, name) {
    return values && name in values ? String(values[name]) : all;
  });
};

// The page's language for dates and times, with the digits the server
// writes (0–9) also where the language's own default differs (Arabic).
window.say.locale = function () {
  var language = document.documentElement.lang;
  if (!language) return undefined;
  return /^ar\b/.test(language) ? language + "-u-nu-latn" : language;
};

// The language menu: saved in a cookie the server reads; empty follows the
// browser. The page loads again in the new language.
document.addEventListener("change", function (event) {
  var menu = event.target;
  if (!menu.matches || !menu.matches("[data-language]")) return;
  var chosen = menu.value && menu.value !== "auto" ? menu.value : "";
  var secure = location.protocol === "https:" ? "; Secure" : "";
  document.cookie = chosen
    ? "lang=" + encodeURIComponent(chosen) + "; Path=/; SameSite=Lax; Max-Age=31536000" + secure
    : "lang=; Path=/; SameSite=Lax; Max-Age=0" + secure;
  location.reload();
});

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

  function name(choice) { return window.say("theme-" + choice); }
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
      var label = window.say("theme-label", { name: name(choice) });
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
