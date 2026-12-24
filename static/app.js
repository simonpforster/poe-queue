// Glue loaded after fixi.js (see the loader in templates/base.html).
(function(){
  var urls = document.getElementById("loader").dataset;
  document.documentElement.classList.add("js"); // the loader runs this only once app.css (if the page has one) is in

  document.addEventListener("click", function(e){
    if (!e.target.closest(".theme-toggle")) return;
    var root = document.documentElement;
    var theme = root.getAttribute("data-theme") ||
      (matchMedia("(prefers-color-scheme:dark)").matches ? "dark" : "light");
    theme = theme === "dark" ? "light" : "dark";
    root.setAttribute("data-theme", theme);
    try { localStorage.setItem("theme", theme); } catch (_) { /* storage blocked: the choice lasts for this page */ }
  });

  // Price check: the gem panel prices in the league picked for the search.
  document.addEventListener("change", function(e){
    var g = document.getElementById("gem-league");
    if (g && e.target.id === "league") g.value = e.target.value;
  });

  document.addEventListener("fx:config", function(e){
    var cfg = e.detail.cfg;
    // A button with formaction posts to its own URL, as it does without JS.
    var submitter = cfg.trigger && cfg.trigger.submitter;
    if (submitter && submitter.hasAttribute("formaction")) {
      cfg.action = submitter.getAttribute("formaction");
    }
    // fixi sends FormData (multipart); the server's form handlers expect
    // application/x-www-form-urlencoded, as a plain HTML form would send.
    if (cfg.body instanceof FormData) {
      cfg.body = new URLSearchParams(cfg.body);
    }
    // fx-latest (search-as-you-type): cancel the request in flight instead of
    // dropping the new one, so the last keystroke always wins.
    if (e.target.hasAttribute("fx-latest")) {
      e.detail.requests.forEach(function(r){ r.abort(); });
      cfg.drop = 0;
      cfg.transition = null;
    }
    // Chrome aborts slow view transitions and fixi then skips fx:swapped; wait for the update instead.
    var start = cfg.transition;
    if (start) cfg.transition = function(update){
      var vt;
      var finished = new Promise(function(done, fail){
        vt = start(function(){
          var out;
          try { out = Promise.resolve(update()); } catch (err) { out = Promise.reject(err); }
          out.then(done, fail);
          return out;
        });
      });
      [vt.ready, vt.finished, vt.updateCallbackDone].forEach(function(p){ p.catch(function(){}); });
      return { finished: finished };
    };
  });

  // Errors that aren't HTML fragments (a lost session, a deleted group, a
  // server error) must not replace part of the page: log in again, or show the
  // message above the target and keep its content.
  document.addEventListener("fx:after", function(e){
    var cfg = e.detail.cfg, res = cfg.response;
    if (res.ok || /text\/html/.test(res.headers.get("content-type") || "")) return;
    e.preventDefault();
    if (res.status === 401) { location.href = "/login"; return; }
    var old = cfg.target.querySelector(":scope > .fx-error");
    if (old) old.remove();
    var p = document.createElement("p");
    p.className = "error fx-error";
    p.setAttribute("role", "alert");
    p.textContent = cfg.text || "Something went wrong. Please try again.";
    cfg.target.prepend(p);
  });

  // Drag-and-drop for [data-sortable] lists: reorder the queue, or move an
  // entry to another list (staged, queued, purchased). Dragula is only loaded
  // on pages that have one; the entry buttons work without it.
  // Allowed moves match the buttons; staging and purchased are unordered.
  var moves = {queued: ["queued", "staged", "purchased"], staged: ["queued"], purchased: ["staged"]};
  var root = document.documentElement;
  var drake = null, loading = false, styled = false, holdFired = false, holdTimer = null;

  // Touch: a swipe on an image scrolls the page, press-and-hold starts a drag.
  // Dragula would grab at once, so it doesn't see these touches; it gets mouse
  // events instead, from when the hold completes.
  var HOLD_MS = 400, HOLD_SLOP_PX = 8;
  function holdToDrag(handle){
    var timer = null, armed = null, x, y;
    function release(){
      clearTimeout(timer);
      timer = null;
      if (armed) {
        armed.classList.remove("drag-armed");
        // The click after the hold, if any, comes at once; a drag has none.
        holdTimer = setTimeout(function(){ holdFired = false; }, 600);
      }
      armed = null;
    }
    function mouse(type){
      handle.dispatchEvent(new MouseEvent(type, {bubbles: true, cancelable: true, buttons: 1, clientX: x, clientY: y}));
    }
    handle.addEventListener("touchstart", function(e){
      e.stopPropagation();
      if (armed) return;
      release();
      if (e.touches.length !== 1) return;
      x = e.touches[0].clientX;
      y = e.touches[0].clientY;
      timer = setTimeout(function(){
        timer = null;
        if (!handle.isConnected) return;
        holdFired = true;
        armed = handle.closest("[data-move-url]");
        armed.classList.add("drag-armed");
        mouse("mousedown");
      }, HOLD_MS);
    }, {passive: true});
    // Not passive, and added up front: this is what stops the page scrolling
    // under an armed drag.
    handle.addEventListener("touchmove", function(e){
      var t = e.targetTouches[0];
      if (armed) {
        e.preventDefault();
        e.stopPropagation();
        x = t.clientX;
        y = t.clientY;
        mouse("mousemove");
        return;
      }
      if (e.touches.length > 1 || Math.hypot(t.clientX - x, t.clientY - y) > HOLD_SLOP_PX) release();
    }, {passive: false});
    handle.addEventListener("touchend", release);
    // Dragula ignores touchcancel: put the entry back and let go of it.
    handle.addEventListener("touchcancel", function(){
      if (armed) {
        if (drake) drake.cancel(true);
        mouse("mouseup");
      }
      release();
    });
    handle.addEventListener("contextmenu", function(e){
      if (timer || armed || e.pointerType === "touch") e.preventDefault();
    });
  }

  function initSortable(){
    if (drake) { drake.destroy(); drake = null; }
    root.classList.remove("dragging");
    var lists = Array.prototype.slice.call(document.querySelectorAll("[data-sortable]"));
    if (!lists.length) return;
    if (!window.dragula) {
      if (loading) return;
      loading = true;
      var s = document.createElement("script");
      s.src = urls.dragula;
      s.onload = function(){ loading = false; initSortable(); };
      document.head.appendChild(s);
      return;
    }
    if (!styled) {
      var st = document.createElement("style");
      // While dragging, outline the lists and give empty ones room to drop into.
      st.textContent = ".gu-mirror{position:fixed!important;margin:0!important;z-index:9999!important;opacity:.8;list-style:none}.gu-hide{display:none!important}.gu-unselectable{user-select:none!important}.gu-transit{opacity:.2}.drag-armed{outline:2px solid var(--accent);border-radius:6px;background:var(--bg-card)}.drag-armed .drag-handle{transform:scale(1.2)}.gu-unselectable,.gu-unselectable *{cursor:grabbing!important}.gu-unselectable [data-sortable]{min-height:3rem;outline:1px dashed var(--fg-dim);outline-offset:2px}";
      document.head.appendChild(st);
      styled = true;
    }
    // Set here, not in the HTML: without JS there is nothing to drag.
    document.querySelectorAll(".drag-handle").forEach(function(h){
      if (h.dataset.hold) return; // still here from an earlier call
      h.dataset.hold = "1";
      // The hint is for a mouse; a phone shows one list, so there is nowhere to drag to.
      if (!matchMedia("(max-width:800px)").matches) h.title = "Drag to move";
      holdToDrag(h);
    });
    drake = window.dragula(lists, {
      // Tiles wrap into rows; dragula then places by the left or right half of the tile under the pointer.
      direction: "horizontal",
      moves: function(el, source, handle){ return !!(handle && handle.closest(".drag-handle")); },
      accepts: function(el, target, source){
        return (moves[source.dataset.list] || []).indexOf(target.dataset.list) >= 0;
      }
    });
    // Collapsed rails open while dragging, so there is somewhere to drop.
    drake.on("drag", function(){ root.classList.add("dragging"); });
    drake.on("dragend", function(){ root.classList.remove("dragging"); });
    drake.on("drop", function(el, target){
      // The list ends in an empty cell: a drop after it still means "last".
      var index = Math.min(Array.prototype.indexOf.call(target.children, el), target.querySelectorAll(":scope > li.entry").length - 1);
      var board = document.getElementById("board");
      fetch(el.dataset.moveUrl, {
        method: "POST",
        headers: {"FX-Request": "true", "Content-Type": "application/x-www-form-urlencoded"},
        body: "to=" + index + "&status=" + target.dataset.list
      })
        .then(function(r){
          if (r.status === 401) { location.href = "/login"; return; }
          if (!/text\/html/.test(r.headers.get("content-type") || "")) { location.reload(); return; }
          return r.text().then(function(html){
            // Keep <details> as the user left them (e.g. an open edit form).
            var kept = {};
            board.querySelectorAll("details[data-keep]").forEach(function(d){ kept[d.dataset.keep] = d.open; });
            board.innerHTML = html;
            board.querySelectorAll("details[data-keep]").forEach(function(d){
              if (d.dataset.keep in kept) d.open = kept[d.dataset.keep];
            });
            initSortable();
            syncBoard();
            reopenChart();
          });
        })
        .catch(function(){ location.reload(); });
    });
  }
  document.addEventListener("fx:swapped", initSortable);
  document.addEventListener("live:swapped", initSortable);
  initSortable();

  // Touch: a tap opens a tile's card as a bottom sheet; a tap elsewhere or
  // Escape closes it. A hold that armed a drag ends in a click, which isn't a tap.
  document.addEventListener("touchstart", function(){
    holdFired = false;
    clearTimeout(holdTimer);
  }, {capture: true, passive: true});
  function closeCards(except){
    document.querySelectorAll(".tile.open").forEach(function(t){ if (t !== except) t.classList.remove("open"); });
  }
  // Closed by the user while focus or the pointer stays on the tile: it stays
  // closed until both have left (see .dismissed in base.html).
  // The pointer's tile comes from mouseover events and not :hover, which touch emulation and
  // synthetic input leave stale: a dismissed card returns once neither pointer nor focus is on it.
  var pointerTile = null;
  function settleDismissed(){
    document.querySelectorAll(".tile.dismissed").forEach(function(t){
      if (t !== pointerTile && !t.contains(document.activeElement)) t.classList.remove("dismissed");
    });
  }
  document.addEventListener("mouseover", function(e){
    pointerTile = (e.target.closest && e.target.closest(".tile")) || null;
    settleDismissed();
  });
  ["focusin", "focusout"].forEach(function(type){
    document.addEventListener(type, function(){ setTimeout(settleDismissed, 0); });
  });
  // iOS Safari sends no click for a tap on a plain element, so closing by a tap elsewhere uses pointerdown.
  document.addEventListener("pointerdown", function(e){
    if (!e.target.closest(".tile")) closeCards();
  });
  // Opening uses click, which iOS sends for tiles because they get cursor:pointer
  // on touch screens; one path means a tap can't open and close in one go.
  document.addEventListener("click", function(e){
    if (holdFired) { holdFired = false; return; }
    var tile = e.target.closest(".tile");
    if (e.target.closest(".tip-close")) {
      closeCards();
      tile.classList.add("dismissed");
      // From the keyboard, keep their place; otherwise let go, so the card can return on the next hover.
      if (e.detail === 0) tile.focus({preventScroll: true});
      else if (document.activeElement && tile.contains(document.activeElement)) document.activeElement.blur();
      e.preventDefault();
      return;
    }
    if (!tile) { closeCards(); return; }
    if (e.target.closest(".tip")) return;
    closeCards(tile);
    if (!(e.pointerType === "touch" || matchMedia("(hover:none)").matches)) return;
    tile.classList.remove("dismissed");
    tile.classList.toggle("open");
  });
  // A list folded away takes its open sheet with it, so it doesn't pop back when unfolded.
  document.addEventListener("toggle", function(e){
    if (e.target.matches && e.target.matches("details") && !e.target.open) {
      e.target.querySelectorAll(".tile.open").forEach(function(t){ t.classList.remove("open"); });
    }
  }, true);
  document.addEventListener("keydown", function(e){
    if (e.key !== "Escape" || e.isComposing) return;
    var a = document.activeElement;
    if (a && a.matches("input,textarea,select")) return;
    var tile = (a && a.closest(".tile")) || document.querySelector(".tile:hover");
    closeCards();
    if (tile) tile.classList.add("dismissed");
  });

  // A card's price chart loads the first time its tile is opened (focus, tap,
  // or 150ms of hover, so sweeping across tiles fetches nothing), and again
  // when a board update replaces it while the card is still open. The
  // placeholder's link names the entry; a failed load is tried again.
  var chartTimer, hoverTile;
  function openChart(tile){
    var slot = tile && tile.querySelector(".pchart:not([data-loaded])");
    var link = slot && slot.querySelector("a");
    if (!link) return;
    slot.dataset.loaded = "1";
    fetch(link.href.replace(/\/history$/, "/chart"), {headers: {"FX-Request": "true"}})
      .then(function(r){ return r.ok ? r.text() : Promise.reject(r.status); })
      .then(function(html){ slot.innerHTML = html; })
      .catch(function(){ delete slot.dataset.loaded; });
  }
  document.addEventListener("mouseover", function(e){
    var tile = (e.target.closest && e.target.closest(".tile")) || null;
    if (tile === hoverTile) return;
    hoverTile = tile;
    clearTimeout(chartTimer);
    if (tile) chartTimer = setTimeout(function(){ openChart(tile); }, 150);
  });
  ["focusin", "click"].forEach(function(t){
    document.addEventListener(t, function(e){ openChart(e.target.closest && e.target.closest(".tile")); });
  });
  function reopenChart(){
    hoverTile = null;
    openChart(document.querySelector(".tile.open") || document.querySelector(".tile:focus-within") || document.querySelector(".tile:hover"));
  }
  document.addEventListener("live:swapped", reopenChart);
  document.addEventListener("fx:swapped", reopenChart);

  // Rails fold away on wide screens, tabs pick the list on phones. Both live on
  // <html>, so a live update that replaces the board keeps them; the loader
  // restores the rails before first paint.
  function syncBoard(){
    if (root.dataset.tab && !document.getElementById(root.dataset.tab)) delete root.dataset.tab;
    document.querySelectorAll(".rail-toggle").forEach(function(b){
      b.setAttribute("aria-expanded", root.dataset[b.dataset.rail] !== "closed");
    });
    document.querySelectorAll(".tab").forEach(function(b){
      b.setAttribute("aria-pressed", b.dataset.tab === (root.dataset.tab || "queue"));
    });
  }
  document.addEventListener("click", function(e){
    var t = e.target.closest && e.target.closest(".tab, .rail-toggle");
    if (!t) return;
    if (t.classList.contains("tab")) {
      root.dataset.tab = t.dataset.tab;
    } else {
      var name = t.dataset.rail;
      root.dataset[name] = root.dataset[name] === "closed" ? "open" : "closed";
      try {
        // Only the rail just toggled becomes a saved choice; the others keep their defaults.
        var saved = (localStorage.getItem("rails") || "").split(" ").filter(function(p){ return p && p.split("=")[0] !== name; });
        saved.push(name + "=" + root.dataset[name]);
        localStorage.setItem("rails", saved.join(" "));
      } catch (_) { /* storage blocked: the state lasts until reload */ }
    }
    syncBoard();
  });
  // Links like /groups/ID#purchased land on the list they name, whatever tab was showing.
  function tabFromHash(){
    var name = location.hash.slice(1);
    var section = document.getElementById(name);
    if (["queue", "staging", "purchased"].indexOf(name) >= 0 && section) {
      root.dataset.tab = name;
      syncBoard();
      if (matchMedia("(max-width:800px)").matches) section.scrollIntoView();
      return;
    }
    syncBoard();
  }
  window.addEventListener("hashchange", tabFromHash);
  document.addEventListener("fx:swapped", syncBoard);
  document.addEventListener("live:swapped", syncBoard);
  tabFromHash();

  // The group menu: a drawer for invite, members, activity, settings and leave.
  var menu = document.querySelector("a[data-menu]"), drawer = document.getElementById("group");
  if (menu && drawer) {
    menu.setAttribute("role", "button");
    menu.setAttribute("aria-expanded", "false");
    var head = drawer.querySelector(".row");
    var close = document.createElement("button");
    close.type = "button";
    close.className = "btn btn-secondary btn-sm push";
    close.textContent = "Close";
    head.appendChild(close);
    // On a phone the drawer fills the screen: treat it as a dialog, shut the page behind it away and stop it scrolling.
    var modal = function(open){
      var phone = open && matchMedia("(max-width:800px)").matches;
      if (open) drawer.setAttribute("role", "dialog"); else drawer.removeAttribute("role");
      if (phone) drawer.setAttribute("aria-modal", "true"); else drawer.removeAttribute("aria-modal");
      document.querySelectorAll("nav, main > *").forEach(function(el){ if (el !== drawer) el.inert = phone; });
      root.style.overflow = phone ? "hidden" : "";
    };
    // Crossing the phone width with the drawer open changes what it is.
    matchMedia("(max-width:800px)").addEventListener("change", function(){ modal(root.dataset.menu === "open"); });
    // refocus: back to the Group link, for the keyboard (Escape, Close); a click elsewhere keeps the focus it just moved.
    var setMenu = function(open, refocus){
      if (open) root.dataset.menu = "open"; else delete root.dataset.menu;
      menu.setAttribute("aria-expanded", open);
      modal(open);
      if (open) drawer.focus(); else if (refocus) menu.focus();
      if (!open && location.hash === "#group") history.replaceState(null, "", location.pathname + location.search);
    };
    menu.addEventListener("click", function(e){ e.preventDefault(); setMenu(root.dataset.menu !== "open", true); });
    menu.addEventListener("keydown", function(e){ if (e.key === " ") { e.preventDefault(); menu.click(); } });
    close.addEventListener("click", function(){ setMenu(false, true); });
    // A tap outside the drawer closes it; a link to #group opens it.
    document.addEventListener("click", function(e){
      if (root.dataset.menu === "open" && !e.target.closest("#group, a[data-menu]")) setMenu(false, false);
    });
    var fromHash = function(){ if (location.hash === "#group" && root.dataset.menu !== "open") setMenu(true); };
    window.addEventListener("hashchange", fromHash);
    fromHash();
    document.addEventListener("keydown", function(e){
      if (e.key !== "Escape" || root.dataset.menu !== "open") return;
      setMenu(false, true);
    });
  }
  // A custom item that was added clears its form and closes the dropdown.
  document.addEventListener("fx:swapped", function(e){
    var f = e.target.closest && e.target.closest("#add form");
    if (!f || !f.querySelector("#custom_name")) return;
    // A refused add keeps what was typed and closes the dropdown, so the error in the board shows.
    if (document.querySelector("#board .error")) { if (f.contains(document.activeElement)) document.activeElement.blur(); return; }
    f.reset();
    f.closest("details").open = false;
    if (f.contains(document.activeElement)) document.activeElement.blur();
  });
  // A press on a result's button would blur the search field in Safari and close the dropdown before the click lands.
  document.addEventListener("mousedown", function(e){
    if (e.target.closest(".dropdown") && !e.target.closest("input,textarea,select,summary,label,a")) e.preventDefault();
  });
  // The sticky bar sits under the sticky top bar, whatever its height.
  var topBar = document.querySelector("nav");
  function navHeight(){ root.style.setProperty("--nav-h", topBar.offsetHeight + "px"); }
  navHeight();
  if (window.ResizeObserver) new ResizeObserver(navHeight).observe(topBar); else window.addEventListener("resize", navHeight);
  // Escape closes the search dropdown but keeps focus in the field; typing or coming back opens it again.
  var searchBox = document.querySelector(".nav-search");
  if (searchBox) {
    searchBox.addEventListener("keydown", function(e){
      if (e.key !== "Escape") return;
      searchBox.classList.add("shut");
      // From a field in the dropdown, the dropdown is about to hide: keep focus in the search.
      var input = searchBox.querySelector("input[type=search]");
      if (document.activeElement !== input) input.focus();
    });
    ["input", "click"].forEach(function(t){ searchBox.addEventListener(t, function(){ searchBox.classList.remove("shut"); }); });
    searchBox.addEventListener("focusout", function(e){ if (!searchBox.contains(e.relatedTarget)) searchBox.classList.remove("shut"); });
  }

  // Open the card upward when it would run off the bottom of the window.
  function flip(e){
    var tile = e.target.closest && e.target.closest(".tile");
    if (!tile || innerWidth <= 800 || (e.relatedTarget && tile.contains(e.relatedTarget))) return;
    tile.classList.remove("up");
    requestAnimationFrame(function(){
      var card = tile.querySelector(".tip");
      if (!card) return;
      var tip = card.getBoundingClientRect();
      // The bars that stay in view cover the top of the window.
      var nav = document.querySelector("nav"), bar = document.querySelector(".board-bar");
      var top = nav && getComputedStyle(nav).position === "sticky" ? nav.getBoundingClientRect().bottom : 0;
      if (bar && bar.getBoundingClientRect().top <= top + 1) top = bar.getBoundingClientRect().bottom;
      if (tip.bottom > innerHeight && tile.getBoundingClientRect().top - top > tip.height) tile.classList.add("up");
    });
  }
  document.addEventListener("mouseover", flip);
  document.addEventListener("focusin", flip);

  // Edit forms load when opened, keeping them out of the first round trip.
  // Live updates restore open <details>, which fires toggle and reloads them.
  function loadEdit(d){
    if (!d.open || d.dataset.loaded) return;
    d.dataset.loaded = "1";
    fetch(d.dataset.edit, {headers: {"FX-Request": "true"}})
      .then(function(r){ return r.ok ? r.text() : Promise.reject(r.status); })
      .then(function(html){
        Array.prototype.forEach.call(d.querySelectorAll(":scope > :not(summary)"), function(c){ c.remove(); });
        d.insertAdjacentHTML("beforeend", html);
        var first = d.querySelector("input:not([type=hidden])");
        if (first) first.focus();
      })
      .catch(function(){ delete d.dataset.loaded; });
  }
  document.addEventListener("toggle", function(e){
    if (e.target.matches && e.target.matches("details[data-edit]")) loadEdit(e.target);
  }, true);
  // Invite link: show it in full (the server only knows the path) and offer a
  // copy button where the clipboard is available.
  function initInvite(){
    var input = document.querySelector("[data-invite-link]");
    if (!input) return;
    // Set the default too: live updates hold off while an input differs from
    // its default, treating it as the user's unsaved edit.
    if (input.defaultValue.charAt(0) === "/") input.defaultValue = location.origin + input.defaultValue;
    var btn = document.querySelector("[data-copy-invite]");
    if (btn && navigator.clipboard) btn.hidden = false;
  }
  document.addEventListener("click", function(e){
    var btn = e.target.closest("[data-copy-invite]");
    if (!btn) return;
    var input = document.querySelector("[data-invite-link]");
    navigator.clipboard.writeText(input.value).then(function(){
      btn.textContent = "Copied";
      setTimeout(function(){ btn.textContent = "Copy"; }, 2000);
    }, function(){ input.focus(); input.select(); });
  });
  document.addEventListener("focusin", function(e){
    if (e.target.matches("[data-invite-link]")) e.target.select();
  });
  // The overlay link is shown once, right after it is made.
  var overlayLink = document.querySelector("[data-overlay-link]");
  if (overlayLink) {
    if (overlayLink.defaultValue.charAt(0) === "/") overlayLink.value = location.origin + overlayLink.defaultValue;
    var overlayBtn = document.querySelector("[data-copy-overlay]");
    if (overlayBtn && navigator.clipboard) overlayBtn.hidden = false;
    overlayLink.select();
    document.addEventListener("click", function(e){
      var btn = e.target.closest("[data-copy-overlay]");
      if (!btn) return;
      navigator.clipboard.writeText(overlayLink.value).then(function(){
        btn.textContent = "Copied";
        setTimeout(function(){ btn.textContent = "Copy"; }, 2000);
      }, function(){ overlayLink.focus(); overlayLink.select(); });
    });
  }
  document.addEventListener("fx:swapped", initInvite);
  document.addEventListener("live:swapped", initInvite);
  initInvite();

  // Live updates over WebSocket, only on pages that ask for them.
  if (document.querySelector("[data-live]")) {
    var ws = document.createElement("script");
    ws.src = urls.ws;
    document.head.appendChild(ws);
  }

  // fixi initialises on DOMContentLoaded, which has already fired when it is
  // lazy-loaded after first paint: replay it so fixi processes the page.
  if (document.readyState !== "loading") document.dispatchEvent(new Event("DOMContentLoaded"));
})();
