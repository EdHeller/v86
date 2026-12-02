// vm-select.js: which virtual machine the site runs, V86 (the default) or unkernel, and the switch between them.
// Every page loads it first in <head>, saying which engine and which kind of page it is:
//   index.html          <script src="/js/vm-select.js" data-engine="v86" data-page="book"></script>
//   unkernel.html       data-engine="unkernel" data-page="book"
//   vm.html             data-engine="v86" data-page="vm"      (the machine alone, no book)
//   vm-unkernel.html    data-engine="unkernel" data-page="vm"
// A page of the engine that isn't chosen goes on to the chosen engine's page at once.
//
// From the book (it is an <iframe> of the page), a link that switches:
//   <a href="/?vm=v86" target="_top" onclick="try { if (typeof parent.switchVM === 'function') return parent.switchVM('v86'); } catch (e) {}">Use V86</a>
// The href is the fallback where the function isn't there (the book opened on its own): ?vm=v86 or ?vm=unkernel
// choose the engine too.
//
//   switchVM("v86") / switchVM("unkernel")   switch (asks first if a machine is loaded: switching restarts it)
//   switchVM("v86", "gui") / ("v86", "nogui") v86 and its GUI or no-GUI mode (as the ?slow= links do)
//   switchVM()                               the other engine
//   currentVM                                "unkernel" or "v86"
// The choice is kept in the cookie "vm", like the GUI choice in "slow". Switching reloads onto the other engine's
// page (which also gives the old machine's memory back), with the book on the same page and the panel open.
(function()
{
    "use strict";
    const ENGINES = ["unkernel", "v86"];
    const NAMES = { unkernel: "unkernel", v86: "V86" };
    const DEFAULT = "v86";
    const PAGES = { v86: { book: "/", vm: "/vm.html" }, unkernel: { book: "/unkernel.html", vm: "/vm-unkernel.html" } };
    const script = document.currentScript;
    const engine = script && ENGINES.includes(script.dataset.engine) ? script.dataset.engine : DEFAULT;
    const kind = script && script.dataset.page === "vm" ? "vm" : "book";

    function getCookie(name)
    {
        const m = document.cookie.match("(?:^|; )" + name + "=([^;]*)");
        return m ? decodeURIComponent(m[1]) : null;
    }
    function setCookie(name, value, days = 365)
    {
        document.cookie = name + "=" + encodeURIComponent(value) + "; max-age=" + days * 86400 + "; path=/; SameSite=Lax";
    }
    const chosenEngine = () => ENGINES.includes(getCookie("vm")) ? getCookie("vm") : DEFAULT;

    // ?vm= and ?slow= (v86's GUI or no-GUI mode) set their cookies
    const url = new URL(location.href);
    const vmParam = url.searchParams.get("vm");
    if(ENGINES.includes(vmParam)) setCookie("vm", vmParam);
    const slowParam = url.searchParams.get("slow");
    if(slowParam === "true" || slowParam === "false") setCookie("slow", slowParam);

    // This page belongs to the other engine: go on to the chosen one's, with the rest of the URL (book page, panel)
    const chosen = chosenEngine();
    if(chosen !== engine)
    {
        const target = new URL(PAGES[chosen][kind], location.origin);
        url.searchParams.delete("vm");
        target.search = url.search;
        target.hash = url.hash;
        window.vmRedirecting = true;
        location.replace(target.href);
        return;
    }

    // ?book=/book/chapter_1_2.html: the book page to show (switchVM keeps the reader's place); ?show=1 opens the panel
    const bookParam = url.searchParams.get("book");
    const showPanel = url.searchParams.get("show") === "1";
    let changed = false;
    for(const p of ["vm", "slow", "book", "show"])
    {
        if(url.searchParams.has(p)) { url.searchParams.delete(p); changed = true; }
    }
    if(changed) history.replaceState(null, "", url);

    document.addEventListener("DOMContentLoaded", function()
    {
        const frame = document.getElementById("book");
        if(frame && bookParam)
        {
            // only pages of this site's book
            const u = new URL(bookParam, location.origin);
            if(u.origin === location.origin && u.pathname.startsWith("/book/") && !u.pathname.includes(".."))
            {
                frame.src = u.pathname + u.hash;
            }
        }
        if(showPanel && kind === "book") showVM();
    });

    function panelShown()
    {
        const panel = document.getElementById("VM_container");
        return !!panel && panel.style.display !== "none" && getComputedStyle(panel).display !== "none";
    }
    function showVM()
    {
        if(!panelShown() && typeof window.toggleShow === "function") window.toggleShow();
    }

    window.currentVM = engine;
    window.switchVM = function(to, mode)
    {
        if(!to) to = engine === "v86" ? "unkernel" : "v86";
        if(!ENGINES.includes(to)) throw new Error('switchVM: "unkernel" or "v86", not ' + JSON.stringify(to));
        const slow = mode === "gui" ? "true" : mode === "nogui" ? "false" : null;
        const modeChange = to === "v86" && slow !== null && (getCookie("slow") === "true" ? "true" : "false") !== slow;
        if(to === engine && !modeChange)
        {
            showVM();               // already this one: just show it
            return false;
        }
        const loaded = typeof window.vmIsLoaded === "function" && window.vmIsLoaded();
        const what = NAMES[to] + (slow === null ? "" : slow === "true" ? " (GUI mode)" : " (no-GUI mode)");
        if(loaded && !window.confirm("Switch to " + what + "? The virtual machine starts again: " +
            "anything in it that you haven't saved is lost."))
        {
            return false;
        }
        setCookie("vm", to);
        if(slow !== null) setCookie("slow", slow);
        const target = new URL(PAGES[to][kind], location.origin);
        try
        {
            const frame = document.getElementById("book");
            const l = frame && frame.contentWindow.location;
            if(l && l.pathname.startsWith("/book/")) target.searchParams.set("book", l.pathname + l.hash);
        }
        catch(e) {}
        if(kind === "book") target.searchParams.set("show", "1");
        // replace: Back doesn't lead to the page of the engine left behind (it would only send you on again)
        location.replace(target.href);
        return false;
    };
})();
