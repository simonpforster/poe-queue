// Live updates for pages with [data-live="<socket path>"] (ADR 0008).
// The server pushes HTML; each top-level element replaces the content of the
// element with the same id. Loaded by app.js only on pages that need it.
(function(){
  var host = document.querySelector("[data-live]");
  if (!host || window.__live) return;
  window.__live = true;

  var url = (location.protocol === "https:" ? "wss://" : "ws://") + location.host + host.dataset.live;
  var status = document.getElementById("live-status");
  var socket = null, attempt = 0, retryTimer = null, offlineTimer = null;
  var pending = null, flushTimer = null;
  // fixi requests between sending and swapping in their response. A response
  // is rendered before any push that follows it but can land after it, and
  // would swap the older board over the newer one.
  var inflight = new Set();
  var HOLD_MS = 10000, moved = 0, touched = 0;
  document.addEventListener("mousemove", function(){ moved = Date.now(); }, {passive: true});
  document.addEventListener("touchstart", function(){ touched = Date.now(); }, {passive: true});

  function connect(){
    clearTimeout(retryTimer);
    if (socket) return;
    socket = new WebSocket(url);
    socket.onopen = function(){
      attempt = 0;
      clearTimeout(offlineTimer);
      if (status) status.hidden = true;
    };
    socket.onmessage = function(e){ pending = e.data; flush(); };
    socket.onclose = function(e){
      socket = null;
      // The server says the page itself is out of date (access or layout changed).
      if (e.code === 4001) { location.reload(); return; }
      // Only show "offline" if reconnecting takes a moment.
      clearTimeout(offlineTimer);
      offlineTimer = setTimeout(function(){ if (status && !socket) status.hidden = false; }, 2000);
      // Exponential backoff with jitter: ~1s, 2s, 4s… capped at 30s.
      var delay = Math.min(30000, 1000 * Math.pow(2, attempt++));
      retryTimer = setTimeout(connect, delay / 2 + Math.random() * delay / 2);
    };
  }

  // Swapping now would lose what the user is doing: typing, an unsaved edit,
  // or a drag in progress. Wait and apply the latest update afterwards.
  function busy(targets){
    if (inflight.size) return true;
    if (document.querySelector(".gu-mirror,.drag-armed")) return true;
    // The card the user is looking at must not change. A parked mouse or a
    // forgotten tap would freeze the board, so only recent input counts, and
    // touch screens leave :hover on the last tile tapped.
    var now = Date.now(), shown = document.querySelector(".tile.open");
    if (now - moved < HOLD_MS && matchMedia("(hover:hover)").matches && document.querySelector(".tile:hover")) return true;
    if (now - touched < HOLD_MS && shown && shown.offsetParent) return true;
    var active = document.activeElement;
    return targets.some(function(t){
      // A push would drop keyboard focus to the body and close its card.
      if (active && t.contains(active) && active.closest(".tile") && active.matches(":focus-visible")) return true;
      if (active && t.contains(active) && active.matches("input,textarea,select")) return true;
      return Array.prototype.some.call(t.querySelectorAll("input:not([type=hidden]),textarea"), function(i){
        return i.value !== i.defaultValue;
      });
    });
  }

  function flush(){
    clearTimeout(flushTimer);
    if (pending === null) return;
    var tpl = document.createElement("template");
    tpl.innerHTML = pending;
    var swaps = [];
    Array.prototype.forEach.call(tpl.content.children, function(el){
      var target = el.id && document.getElementById(el.id);
      if (target) swaps.push([target, el]);
    });
    var targets = swaps.map(function(s){ return s[0]; });
    if (busy(targets)) { flushTimer = setTimeout(flush, 1000); return; }
    pending = null;

    // Keep <details> open or closed as the user left them.
    var shownName = document.querySelector(".tile.open .entry-name");
    var shownId = shownName && shownName.id;
    var kept = {};
    targets.forEach(function(t){
      t.querySelectorAll("details[data-keep]").forEach(function(d){ kept[d.dataset.keep] = d.open; });
    });
    // Replace contents, not the element: fixi requests in flight still hold
    // a reference to their target (e.g. #board) and swap into it.
    swaps.forEach(function(s){ s[0].innerHTML = s[1].innerHTML; });
    targets.forEach(function(t){
      t.querySelectorAll("details[data-keep]").forEach(function(d){
        if (d.dataset.keep in kept) d.open = kept[d.dataset.keep];
      });
    });
    // A sheet the user left open stays open on the same entry.
    var back = shownId && document.getElementById(shownId);
    var tile = back && back.closest(".tile"), fold = tile && tile.closest("details");
    if (tile && (!fold || fold.open)) tile.classList.add("open");
    document.dispatchEvent(new Event("live:swapped"));
  }

  function settled(cfg){
    if (inflight.delete(cfg)) flush();
  }
  document.addEventListener("fx:before", function(e){ inflight.add(e.detail.cfg); });
  document.addEventListener("fx:swapped", function(e){ settled(e.detail.cfg); });
  // No swap follows a failed or cancelled request; a swap that does follow
  // is a microtask away, or a view transition.
  document.addEventListener("fx:finally", function(e){
    var cfg = e.detail.cfg;
    setTimeout(function(){ settled(cfg); }, 2000);
  });
  document.addEventListener("focusout", function(){ setTimeout(flush, 0); });
  document.addEventListener("mouseout", function(){ setTimeout(flush, 0); });
  // Reconnect at once when the network or a page from the back/forward cache returns.
  window.addEventListener("online", function(){ attempt = 0; connect(); });
  window.addEventListener("pageshow", function(e){ if (e.persisted) { attempt = 0; connect(); } });
  connect();
})();
