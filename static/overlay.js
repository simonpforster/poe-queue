// Live updates for the stream overlay page (ADR 0021). The server pushes the
// whole overlay as HTML, which replaces the content of #overlay. The socket
// path is the page's own, so the token never appears in this file.
(function(){
  var root = document.getElementById("overlay");
  var url = (location.protocol === "https:" ? "wss://" : "ws://") + location.host + location.pathname.replace(/\/$/, "") + "/live";
  var socket = null, attempt = 0, retryTimer = null, opened = false;

  // Keep the icons already on screen: replacing everything would redraw
  // them, which can flash, when only a price changed.
  function show(html){
    var tpl = document.createElement("template");
    tpl.innerHTML = html;
    var next = tpl.content.querySelector("ol"), cur = root.querySelector("ol");
    if (!next || !cur || next.className !== cur.className) { root.innerHTML = html; return; }
    var have = Array.prototype.slice.call(cur.children), want = Array.prototype.slice.call(next.children);
    have.slice(want.length).forEach(function(li){ cur.removeChild(li); });
    want.forEach(function(li, i){
      var old = have[i];
      if (!old) cur.appendChild(li);
      else if (old.dataset.icon !== li.dataset.icon) cur.replaceChild(li, old);
      else {
        var badge = old.querySelector(".ov-price"), fresh = li.querySelector(".ov-price");
        if (!badge && fresh) old.appendChild(fresh);
        else if (badge && !fresh) old.removeChild(badge);
        else if (badge && badge.innerHTML !== fresh.innerHTML) badge.innerHTML = fresh.innerHTML;
      }
    });
  }

  function connect(){
    clearTimeout(retryTimer);
    if (socket) return;
    opened = false;
    socket = new WebSocket(url);
    socket.onopen = function(){ attempt = 0; opened = true; };
    socket.onmessage = function(e){ show(e.data); };
    socket.onclose = function(e){
      socket = null;
      // The link was replaced or turned off: show nothing, and don't retry.
      if (e.code === 4004) { root.textContent = ""; return; }
      // Exponential backoff with jitter: ~1s, 2s, 4s… capped at 30s. It keeps
      // trying for as long as the source is open, so a restart heals itself.
      var wasOpen = opened;
      var delay = Math.min(30000, 1000 * Math.pow(2, attempt++));
      retryTimer = setTimeout(function(){
        if (wasOpen) return connect();
        // A refused upgrade looks like any drop; the page itself says whether
        // the link was replaced while this source was offline.
        fetch(location.href, {cache: "no-store"}).then(function(r){
          if (r.status === 404) { root.textContent = ""; } else { connect(); }
        }, connect);
      }, delay / 2 + Math.random() * delay / 2);
    };
  }
  window.addEventListener("online", function(){ attempt = 0; connect(); });
  connect();
})();
