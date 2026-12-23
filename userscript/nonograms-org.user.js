// ==UserScript==
// @name         Number Loom for nonograms.org
// @namespace    https://github.com/paulstansifer/number-loom
// @version      0.1.0
// @description  A replacement solver interface for nonograms.org.
// @homepageURL  https://github.com/paulstansifer/number-loom
// @downloadURL  https://paulstansifer.github.io/number-loom/nonograms-org.user.js
// @updateURL    https://paulstansifer.github.io/number-loom/nonograms-org.user.js
// @match        *://*.nonograms.org/nonograms/i/*
// @match        *://*.nonograms.org/nonograms2/i/*
// @match        *://*.nonograms.ru/nonograms/i/*
// @match        *://*.nonograms.ru/nonograms2/i/*
// @run-at       document-end
// @noframes
// @grant        none
// ==/UserScript==

// How this works (see also `src/gui/embed.rs` in the Number Loom repository):
//
// The site's own solver is a script that has already drawn its grid into the page by the time
// this runs. It's left alone, but hidden, so it can be brought back: its timer only starts when
// it's clicked on, and it asks for nothing from the server until then. Number Loom goes in a
// frame next to it, is handed the puzzle in the frame's address (the page's own scrambled
// `d`), and says what happens by `postMessage`. When it reports a solve, this script tells the
// site about it exactly the way the site's own solver does (a GET of `solve.php`).
//
// If Number Loom doesn't start, or the page isn't what this script expects, the site's solver
// is what you get.

(function () {
    'use strict';

    // Latest version, always: the frame and this script talk in messages that only ever grow.
    const EMBED_URL = 'https://paulstansifer.github.io/number-loom/embed/';
    const LOAD_TIMEOUT_MS = 30000;
    const PREFER_ORIGINAL_KEY = 'number-loom.use-original-solver';

    const d = window.d;
    if (!Array.isArray(d) || d.length < 6 || !d.every(Array.isArray)) {
        return; // Not a puzzle page that we understand. Leave it be.
    }
    const original = findOriginalSolver();
    if (!original) {
        return;
    }

    // The site's number for the puzzle, worked out the way its solver does.
    const id = (() => {
        const [a, b, c, m] = d[0];
        return (a % m) * (a % m) + (b % m) * 2 + (c % m);
    })();
    const pendingKey = 'number-loom.unreported-solve.' + id;

    // ---- What's on the page ----

    // The solver's script writes its grid, timer and checkboxes as siblings, between its own
    // <script> tag and the comments. There are two solvers: `nonogram.min.*.js` (an HTML table)
    // and `nonogram2.min.*.js` (a canvas; logged-in users with the "beta" solver get this one).
    function findOriginalSolver() {
        const script = document.querySelector('script[src*="/js/nonogram.min."], script[src*="/js/nonogram2.min."]');
        const end = document.getElementById('form_comment_nonogram_wrapper');
        if (!script || !end || script.parentNode !== end.parentNode ||
            !(document.getElementById('nonogram_table') || document.getElementById('nonogram_canvas'))) {
            return null;
        }
        const wrapper = document.createElement('div');
        wrapper.id = 'nl-original';
        let node = script.nextSibling;
        while (node && node !== end) {
            const next = node.nextSibling;
            wrapper.appendChild(node);
            node = next;
        }
        end.parentNode.insertBefore(wrapper, end);
        return wrapper;
    }

    const iconFont = document.createElement('link');
    iconFont.rel = 'stylesheet';
    iconFont.href = 'https://fonts.googleapis.com/css2?family=Material+Symbols+Outlined&icon_names=fullscreen,fullscreen_exit';
    document.head.appendChild(iconFont);

    const style = document.createElement('style');
    style.textContent = `
        #nl-root { margin: 8px 0 16px; }
        #nl-root.nl-original { margin: 4px 0; }
        #nl-root.nl-original iframe,
        #nl-root.nl-original .nl-fullscreen { display: none; }
        #nl-root .nl-bar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center;
                           padding: 4px 0; font-size: 14px; }
        #nl-root .nl-status { flex: 1 1 200px; }
        #nl-root .nl-bar button { font-size: 14px; line-height: 16px; padding: 6px 10px;
                                  display: inline-flex; align-items: center; }
        #nl-root .nl-bar .material-symbols-outlined { font-size: 18px; line-height: 16px; }
        #nl-root iframe { display: block; width: 100%; height: clamp(400px, 55vh, 600px);
                          border: 1px solid #888; background: #909090; }
        #nl-root.nl-full { position: fixed; inset: 0; z-index: 2147483647; margin: 0;
                           background: #f0f0f0; display: flex; flex-direction: column; }
        #nl-root.nl-full iframe { flex: 1 1 auto; height: auto; min-height: 0; border: 0; }
        #nl-root.nl-full .nl-bar { padding: 4px 8px; }`;
    document.head.appendChild(style);

    const root = document.createElement('div');
    root.id = 'nl-root';
    const bar = document.createElement('div');
    bar.className = 'nl-bar';
    const statusBox = document.createElement('span');
    statusBox.className = 'nl-status';
    const status = document.createElement('span');
    const retryButton = button('Retry', () => report(pendingSecs()));
    retryButton.style.display = 'none';
    statusBox.append(status, ' ', retryButton);
    const fullscreenIcon = document.createElement('span');
    fullscreenIcon.className = 'material-symbols-outlined';
    fullscreenIcon.setAttribute('aria-hidden', 'true');
    const fullscreenButton = button('', toggleFullscreen);
    fullscreenButton.className = 'nl-fullscreen';
    fullscreenButton.append(fullscreenIcon);
    const switchButton = button('', () => setUsingOriginal(!usingOriginal()));
    bar.append(switchButton, fullscreenButton, statusBox);
    root.append(bar);
    original.parentNode.insertBefore(root, original);

    function button(label, onclick) {
        const b = document.createElement('button');
        b.type = 'button';
        b.textContent = label;
        b.addEventListener('click', onclick);
        return b;
    }

    // ---- Which solver is showing ----

    let frame = null;
    let loadTimer = null;
    let fullscreen = false;
    let failed = false;
    let addedViewport = null;

    function usingOriginal() {
        return failed || localStorage.getItem(PREFER_ORIGINAL_KEY) === '1';
    }

    function setUsingOriginal(useOriginal) {
        if (!failed) {
            localStorage.setItem(PREFER_ORIGINAL_KEY, useOriginal ? '1' : '0');
        }
        failed = false;
        show();
    }

    function updateFullscreenButton() {
        const label = fullscreen ? 'Exit fullscreen' : 'Fullscreen';
        fullscreenIcon.textContent = fullscreen ? 'fullscreen_exit' : 'fullscreen';
        fullscreenButton.title = label;
        fullscreenButton.setAttribute('aria-label', label);
    }

    function show() {
        const useOriginal = usingOriginal();
        original.style.display = useOriginal ? '' : 'none';
        root.classList.toggle('nl-original', useOriginal);
        switchButton.textContent = useOriginal
            ? 'Use Number Loom'
            : 'Use the original interface';
        if (useOriginal && fullscreen) {
            toggleFullscreen();
        }
        if (!useOriginal && !frame) {
            startFrame();
        }
    }

    function startFrame() {
        setStatus('Loading Number Loom…');
        frame = document.createElement('iframe');
        frame.title = 'Number Loom';
        frame.src = EMBED_URL + '#nnorg=' + encodeURIComponent(JSON.stringify(d));
        root.append(frame);
        loadTimer = setTimeout(() => fail('timed out'), LOAD_TIMEOUT_MS);
    }

    function fail(why) {
        console.warn('Number Loom could not start:', why);
        clearTimeout(loadTimer);
        if (frame) {
            frame.remove();
            frame = null;
        }
        failed = true;
        setStatus('Failed to load Number Loom!');
        show();
    }

    function setStatus(text) {
        status.textContent = text;
    }

    function toggleFullscreen() {
        fullscreen = !fullscreen;
        root.classList.toggle('nl-full', fullscreen);
        updateFullscreenButton();
        document.documentElement.style.overflow = fullscreen ? 'hidden' : '';
        // A phone should show this at its own width, so that Number Loom gets a phone-sized window
        // (and its compact layout). The site already asks for that, and gets it; but if some page
        // doesn't, ask for it here, pinned so that the page's wide content doesn't zoom it out.
        if (fullscreen && !document.querySelector('meta[name=viewport]')) {
            addedViewport = document.createElement('meta');
            addedViewport.name = 'viewport';
            addedViewport.content = 'width=device-width, initial-scale=1, minimum-scale=1, maximum-scale=1';
            document.head.append(addedViewport);
        } else if (!fullscreen && addedViewport) {
            addedViewport.remove();
            addedViewport = null;
        }
        if (fullscreen) {
            window.scrollTo(0, 0);
        }
    }

    // ---- What the frame says ----

    window.addEventListener('message', (event) => {
        const data = event.data;
        if (!frame || event.source !== frame.contentWindow || event.origin !== new URL(EMBED_URL).origin ||
            !data || data.source !== 'number-loom') {
            return;
        }
        switch (data.type) {
            case 'ready':
                clearTimeout(loadTimer);
                setStatus('');
                break;
            case 'error':
                fail(data.message);
                break;
            case 'solved':
                if (Number.isFinite(data.secs) && data.secs >= 0) {
                    report(Math.floor(data.secs));
                }
                break;
        }
    });

    // ---- Telling the site ----

    function pendingSecs() {
        return parseInt(localStorage.getItem(pendingKey), 10);
    }

    function formatTime(secs) {
        const pad = (n) => (n < 10 ? '0' : '') + n;
        return Math.floor(secs / 3600) + ':' + pad(Math.floor(secs / 60) % 60) + ':' + pad(secs % 60);
    }

    // The same request the site's own solver makes when a puzzle comes out right.
    async function report(secs) {
        if (!Number.isFinite(secs)) {
            return;
        }
        localStorage.setItem(pendingKey, String(secs)); // until the site says it has it
        if (!(window.usrid > 0)) {
            // Where the site keeps solves for people who aren't logged in.
            try { localStorage.setItem('nonogram_' + id + '_solved', String(secs)); } catch (e) { /* oh well */ }
        }
        retryButton.style.display = 'none';
        const url = '/public/nonograms/solve.php?id=' + id + '&time=' + secs +
            '&user=' + encodeURIComponent(window.usrid) + '&url=' + escape(document.URL) +
            '&usrpwd=' + encodeURIComponent(window.usrpwd) + '&rand=' + Math.random();
        try {
            const response = await fetch(url, { credentials: 'same-origin', cache: 'no-store' });
            const text = await response.text();
            if (!response.ok || text !== '[response]OK[/response]') {
                throw new Error(response.ok ? 'unexpected answer' : 'status ' + response.status);
            }
            localStorage.removeItem(pendingKey);
            setStatus('Solved in ' + formatTime(secs) + '!');
            revealTitle();
        } catch (e) {
            setStatus('Solved in ' + formatTime(secs) + '; error updating nonograms.org: ' +
                e.message + '.');
            retryButton.style.display = '';
        }
    }

    // The site hides what the puzzle is called until it's solved; so did its solver, when the page
    // loaded. It shows the name again when it's solved, so put it back.
    async function revealTitle() {
        try {
            const html = await (await fetch(location.href, { credentials: 'same-origin' })).text();
            const fresh = new DOMParser().parseFromString(html, 'text/html');
            const heading = document.querySelector('h1');
            if (heading && fresh.querySelector('h1')) {
                heading.innerHTML = fresh.querySelector('h1').innerHTML;
            }
            if (fresh.title) {
                document.title = fresh.title;
            }
        } catch (e) { /* It's only the name. */ }
    }

    // ---- Go ----

    updateFullscreenButton();
    show();
    // A solve that the site never heard about (the connection dropped, say): try again.
    if (Number.isFinite(pendingSecs())) {
        report(pendingSecs());
    }
})();
