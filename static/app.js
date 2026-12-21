// Glue loaded after fixi.js (see the loader in templates/base.html).
(function(){
  // Elements marked fx-latest (e.g. search-as-you-type) cancel the request in
  // flight instead of dropping the new one, so the last keystroke always wins.
  document.addEventListener("fx:config", function(e){
    if (!e.target.hasAttribute("fx-latest")) return;
    e.detail.requests.forEach(function(r){ r.abort(); });
    e.detail.cfg.drop = 0;
    e.detail.cfg.transition = null;
  });
  // fixi initialises on DOMContentLoaded, which has already fired when it is
  // lazy-loaded after first paint: replay it so fixi processes the page.
  if (document.readyState !== "loading") document.dispatchEvent(new Event("DOMContentLoaded"));
})();
