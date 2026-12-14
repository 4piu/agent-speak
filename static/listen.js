// The listening page's setup forms. The listening itself is player.js,
// the same script as in the app, so it carries on across pages.
"use strict";

// A setup code arrives in the URL fragment, which never reaches the server's
// logs. Fill it in, then drop it from the address bar.
(function takeCode() {
  const match = location.hash.match(/^#code=([0-9A-Za-z-]+)$/);
  const field = document.getElementById("code");
  // Arrived on the sign-in form: the code form is one step over.
  if (match && !field && !document.getElementById("listen") && document.getElementById("username")) {
    location.replace("/listen?with=code" + location.hash);
    return;
  }
  if (match && field) field.value = match[1];
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
})();
