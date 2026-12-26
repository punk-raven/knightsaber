/**
 * Proa UI - Hydration Runtime
 *
 * Single event delegation system for all interactive components.
 * Each component registers its handlers, and the runtime dispatches events.
 */

(function() {
  'use strict';

  // Component state stored on elements via WeakMap (no memory leaks)
  const componentState = new WeakMap();

  // Get or create state for an element
  function getState(el, defaults = {}) {
    if (!componentState.has(el)) {
      componentState.set(el, { ...defaults });
    }
    return componentState.get(el);
  }

  // Root-owned compound components render their parts independently, so a
  // descendant cannot truthfully duplicate a root's `default_open` value in
  // SSR. These helpers copy the canonical root state to animated parts when
  // the runtime starts and establish the ID/ARIA relationships that require
  // knowledge of both the root and its descendants.
  let generatedContractId = 0;

  function findOwnedPart(root, rootSelector, partSelector) {
    for (const part of root.querySelectorAll(partSelector)) {
      if (part.closest(rootSelector) === root) return part;
    }
    return null;
  }

  function findOwnedDescendant(owner, ownerSelector, partSelector) {
    if (!owner || !partSelector) return null;
    for (const part of owner.querySelectorAll(partSelector)) {
      if (part.closest(ownerSelector) === owner) return part;
    }
    return null;
  }

  // Let the browser close the top native surface before a delegated menu or
  // dialog underneath it. No preventDefault: native Escape remains in charge.
  function noJsPopoverHandlesEscape(event) {
    return event.key === 'Escape' && 'popover' in HTMLElement.prototype &&
      document.querySelector('[data-no-js-popover-content]:popover-open') !== null;
  }

  function ensureContractId(root, dataAttribute, prefix) {
    let id = root.getAttribute(dataAttribute) || root.id;
    if (!id) {
      generatedContractId += 1;
      id = `proa-${prefix}-${generatedContractId}`;
    }
    if (!root.id) root.id = id;
    root.setAttribute(dataAttribute, id);
    return id;
  }

  function wireModalContract(root, config) {
    const portal = findOwnedPart(root, config.root, config.portal);
    const content = findOwnedPart(root, config.root, config.content);
    const overlay = findOwnedPart(root, config.root, config.overlay);
    const baseId = ensureContractId(root, config.idAttribute, config.idPrefix);

    if (content && !content.id) content.id = `${baseId}--content`;

    const title = findOwnedDescendant(content, config.content, config.title);
    const description = findOwnedDescendant(content, config.content, config.description);
    if (title && !title.id) title.id = `${baseId}--title`;
    if (description && !description.id) description.id = `${baseId}--description`;

    // All launchers for the same modal share its ARIA state. Nested modals
    // own their triggers independently.
    const triggers = Array.from(root.querySelectorAll(config.trigger))
      .filter(trigger => trigger.closest(config.root) === root);
    const [trigger] = triggers;
    if (trigger && !trigger.id) trigger.id = `${baseId}--trigger`;
    if (content) {
      for (const trigger of triggers) trigger.setAttribute('aria-controls', content.id);
    }
    if (content && title) {
      content.setAttribute('aria-labelledby', title.id);
    }
    if (content && description) {
      content.setAttribute('aria-describedby', description.id);
    }

    return { portal, content, overlay, triggers };
  }

  function setModalExpanded(triggers, open) {
    for (const trigger of triggers) {
      trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
    }
  }

  function restoreModalFocus(root, triggers) {
    const state = getState(root);
    // Programmatic opens and a removed opener fall back to the first trigger.
    const target = triggers.includes(state.opener) ? state.opener : triggers[0];
    state.opener = null;
    target?.focus({ preventScroll: true });
  }

  function syncModalContract(root, config, open) {
    const parts = wireModalContract(root, config);
    const state = open ? 'open' : 'closed';

    root.dataset.state = state;
    root.style.setProperty('--proa-overlay-display', open ? 'block' : 'none');
    if (parts.portal) {
      parts.portal.dataset.state = state;
      parts.portal.style.display = open ? 'block' : 'none';
    }
    if (parts.content) {
      parts.content.dataset.state = state;
      parts.content.setAttribute('aria-hidden', open ? 'false' : 'true');
    }
    if (parts.overlay) parts.overlay.dataset.state = state;
    setModalExpanded(parts.triggers, open);

    return parts;
  }

  function syncModalScrollLock() {
    if (!document.body) return;
    const openModal = document.querySelector(
      '[data-dialog-root][data-state="open"], [data-drawer-root][data-state="open"]'
    );
    document.body.style.overflow = openModal ? 'hidden' : '';
  }

  function initializeOnReady(callback) {
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', callback);
    } else {
      callback();
    }
    document.addEventListener('turbo:load', callback);
    document.addEventListener('proa:load', callback);
    document.addEventListener('turbo:render', callback);
    document.addEventListener('proa:render', callback);
    document.addEventListener('turbo:frame-load', callback);
  }

  // ============================================================
  // LINK COMPONENT
  // ============================================================
  // Proa owns document visits and the cache consumed by Link prefetches. This
  // stays in the existing runtime so applications do not need a second router.
  const Navigation = {
    cache: new Map(),
    cacheLimit: 20,
    cacheTTL: 30000,
    sequence: 0,
    controller: null,
    scripts: new Set(),
    scriptLoads: new Map(),
    historyKey: '__proa_navigation',
    started: false,
    installing: null,
    reloadOnRestore: false,
    entrySequence: 0,
    entryId: null,
    documentURL: null,
    scrollPositions: new Map(),
    scrollStorageKey: 'proa:navigation:scroll',
    pendingSubmission: null,

    key(url) { return url.origin + url.pathname + url.search; },

    emit(name, detail = {}, target = document.documentElement, cancelable = false) {
      return target.dispatchEvent(new CustomEvent('proa:' + name, { bubbles: true, cancelable, detail }));
    },

    clearCache() {
      this.cache.forEach(entry => entry.controller?.abort());
      this.cache.clear();
      LinkNavigation.queue.clear();
      LinkNavigation.attempted = new WeakMap();
    },

    cancelVisit() {
      if (this.installing) this.reloadOnRestore = true;
      this.sequence++;
      this.controller?.abort();
      this.installing = null;
      document.documentElement.removeAttribute('aria-busy');
      history.scrollRestoration = 'auto';
    },

    cached(url) {
      const key = this.key(url), entry = this.cache.get(key);
      if (!entry || entry.expires <= Date.now() || (!entry.complete && entry.signal?.aborted)) { this.cache.delete(key); return null; }
      this.cache.delete(key); this.cache.set(key, entry);
      return entry;
    },

    async fetchPage(url, { prefetch = false, signal } = {}) {
      const existing = this.cached(url);
      if (existing) return existing.promise;
      const key = this.key(url);
      const entry = { expires: Date.now() + this.cacheTTL, controller: prefetch ? new AbortController() : null };
      entry.signal = signal || entry.controller?.signal;
      const timer = prefetch ? setTimeout(() => entry.controller.abort(), 10000) : null;
      entry.promise = (async () => {
        const response = await fetch(url.href, {
          credentials: 'same-origin', cache: 'no-cache', signal: entry.signal,
          // Speculation must never follow a redirect into another origin.
          redirect: prefetch ? 'manual' : 'follow',
          headers: { Accept: 'text/html', ...(prefetch ? { 'X-Sec-Purpose': 'prefetch' } : {}) },
        });
        const finalURL = new URL(response.url || url.href);
        if (!response.ok || finalURL.origin !== location.origin ||
            !/^text\/html(?:;|$)/i.test(response.headers.get('Content-Type') || '') ||
            response.headers.has('Content-Disposition')) throw new Error('Native document required');
        const control = response.headers.get('Cache-Control') || '';
        const maxAge = /(?:^|,)\s*max-age=(\d+)/i.exec(control);
        if (maxAge) entry.expires = Math.min(entry.expires, Date.now() + Math.max(0, Number(maxAge[1]) - Number(response.headers.get('Age') || 0)) * 1000);
        const html = await response.text();
        // Store only fresh server HTML, never live DOM, form values or islands.
        if (/\b(?:no-store|no-cache)\b/i.test(control) ||
            response.headers.get('Vary')?.trim() === '*') {
          if (this.cache.get(key) === entry) this.cache.delete(key);
        }
        entry.complete = true;
        return { html, url: finalURL };
      })().catch(error => {
        if (this.cache.get(key) === entry) this.cache.delete(key);
        throw error;
      }).finally(() => clearTimeout(timer));
      this.cache.set(key, entry);
      while (this.cache.size > this.cacheLimit) this.cache.delete(this.cache.keys().next().value);
      return entry.promise;
    },

    pageRuntime() {
      const bridge = window[Symbol.for('rsjs.page-runtime')];
      if (!bridge) {
        if (document.querySelector('rsjs-island')) throw new Error('RSJS runtime is not ready');
        return null;
      }
      if (bridge.abi_version !== 1 || typeof bridge.disposePage !== 'function' || typeof bridge.installPage !== 'function') {
        throw new Error('Unsupported RSJS page lifecycle');
      }
      return bridge;
    },

    nextEntryId() { return globalThis.crypto?.randomUUID?.() || Date.now().toString(36) + '-' + (++this.entrySequence); },

    state(position = { x: scrollX, y: scrollY }, url = location.href, id = history.state?.[this.historyKey]?.id || this.nextEntryId()) {
      return { ...(history.state || {}), [this.historyKey]: { id, url, ...position } };
    },

    rememberEntry() {
      const state = history.state?.[this.historyKey];
      this.entryId = state?.id;
      this.documentURL = location.href;
      if (state) this.scrollPositions.set(state.id, { x: state.x, y: state.y });
    },

    storedScroll(id) {
      try {
        const position = new Map(JSON.parse(sessionStorage.getItem(this.scrollStorageKey) || '[]')).get(id);
        return position && Number.isFinite(position.x) && Number.isFinite(position.y) ? position : null;
      } catch (_) { return null; }
    },

    persistScroll(id, position) {
      try {
        const positions = new Map(JSON.parse(sessionStorage.getItem(this.scrollStorageKey) || '[]'));
        positions.delete(id); positions.set(id, position);
        while (positions.size > 100) positions.delete(positions.keys().next().value);
        sessionStorage.setItem(this.scrollStorageKey, JSON.stringify([...positions]));
      } catch (_) {}
    },

    saveScroll(flush = false) {
      if (!this.entryId) return;
      this.scrollPositions.set(this.entryId, { x: scrollX, y: scrollY });
      if (flush) this.flushScroll();
    },

    flushScroll(updateHistory = true) {
      const position = this.scrollPositions.get(this.entryId);
      // The outgoing window may already report (0,0) during pagehide. Use its
      // last rendered coordinates, without issuing History API writes per frame.
      if (!position) return;
      this.persistScroll(this.entryId, position);
      if (updateHistory && history.state?.[this.historyKey]?.id === this.entryId && this.documentURL === location.href) {
        try { history.replaceState(this.state(position), '', location.href); } catch (_) {}
      }
    },

    writeHistory(url, replace, position = { x: scrollX, y: scrollY }, id = replace ? history.state?.[this.historyKey]?.id || this.nextEntryId() : this.nextEntryId()) {
      try {
        history[replace ? 'replaceState' : 'pushState'](this.state(position, url.href, id), '', url.href);
        this.rememberEntry();
        return true;
      } catch (_) { this.native(url, replace); return false; }
    },

    elementKey(element, baseURL = document.baseURI) {
      const copy = element.cloneNode(true);
      for (const attr of ['href', 'src']) {
        if (copy.hasAttribute(attr)) copy.setAttribute(attr, new URL(copy.getAttribute(attr), baseURL).href);
      }
      return copy.outerHTML;
    },

    tracked(doc, baseURL) {
      return [...doc.head.querySelectorAll('[data-proa-track="reload"]')].map(el => this.elementKey(el, baseURL)).sort().join('');
    },

    async assetLoaded(promise, signal) {
      let timer, abort;
      try {
        const pending = [promise, new Promise((_, reject) => {
          timer = setTimeout(() => reject(new Error('Asset load timed out')), 10000);
        })];
        if (signal) pending.push(new Promise((_, reject) => {
          abort = () => reject(new Error('Visit superseded'));
          if (signal.aborted) abort(); else signal.addEventListener('abort', abort, { once: true });
        }));
        return await Promise.race(pending);
      } finally {
        clearTimeout(timer);
        if (abort) signal.removeEventListener('abort', abort);
      }
    },

    native(url, replace) {
      history.scrollRestoration = 'auto';
      if (replace) location.replace(url.href); else location.assign(url.href);
    },

    executableScript(script) {
      const type = (script.getAttribute('type') || '').trim().toLowerCase();
      return (!type || ['module', 'text/javascript', 'application/javascript'].includes(type)) &&
        !(type !== 'module' && script.noModule);
    },

    async activateScript(inert, current) {
      if (!this.executableScript(inert) || inert.getAttribute('data-proa-eval') === 'false') return;
      const type = (inert.getAttribute('type') || '').trim().toLowerCase();
      const src = inert.getAttribute('src');
      const key = src && new URL(src, document.baseURI).href;
      if (key && this.scripts.has(key)) return;
      if (!current()) return;
      if (key && this.scriptLoads.has(key)) { await this.assetLoaded(this.scriptLoads.get(key)); return; }
      const script = document.createElement('script');
      for (const attr of inert.attributes) script.setAttribute(attr.name, attr.value);
      script.textContent = inert.textContent;
      script.async = false;
      const loaded = src || type === 'module'
        ? new Promise((resolve, reject) => { script.onload = resolve; script.onerror = () => reject(new Error('Script failed')); })
        : null;
      const completion = loaded && loaded.then(() => {
        if (key) this.scripts.add(key);
      }).finally(() => {
        if (key && this.scriptLoads.get(key) === completion) this.scriptLoads.delete(key);
      });
      if (key) this.scriptLoads.set(key, completion);
      inert.replaceWith(script);
      if (completion) await this.assetLoaded(completion);
    },

    async mergeHead(next, current, baseURL, signal) {
      // Stage styles without applying them to the outgoing page. Committing the
      // head and body is synchronous; canceled visits only discard their copies.
      const incoming = [...next.head.children].filter(el => !['TITLE', 'META', 'BASE', 'SCRIPT'].includes(el.tagName));
      const wanted = new Set(incoming.map(el => this.elementKey(el, baseURL)));
      const existing = new Set([...document.head.children].map(el => this.elementKey(el)));
      const additions = [], loads = [];
      let committed = false;
      const discard = () => {
        if (!committed) additions.forEach(({ copy }) => copy.remove());
      };
      try {
        for (const element of incoming) {
          if (existing.has(this.elementKey(element, baseURL))) continue;
          const copy = document.importNode(element, true);
          if (copy.hasAttribute('href')) copy.href = new URL(copy.getAttribute('href'), baseURL).href;
          const style = copy.matches('style, link[rel~="stylesheet"]');
          const media = copy.getAttribute('media');
          additions.push({ copy, style, media });
          if (!style) continue;
          copy.setAttribute('media', 'not all');
          if (copy.matches('link[rel~="stylesheet"]:not([disabled]):not([rel~="alternate"])')) loads.push(new Promise((resolve, reject) => {
            copy.onload = resolve; copy.onerror = () => reject(new Error('Stylesheet failed'));
          }));
          document.head.append(copy);
        }
        await this.assetLoaded(Promise.all(loads), signal);
        if (!current()) { discard(); return null; }
        return {
          discard,
          commit: () => {
            committed = true;
            additions.forEach(({ copy, style, media }) => {
              if (!style) document.head.append(copy);
              else if (media === null) copy.removeAttribute('media');
              else copy.setAttribute('media', media);
            });
            document.head.querySelectorAll('style, link[rel~="stylesheet"], link[rel="canonical"]').forEach(el => {
              if (!wanted.has(this.elementKey(el))) el.remove();
            });
            document.title = next.title;
            document.head.querySelectorAll('meta:not([charset])').forEach(el => el.remove());
            next.head.querySelectorAll('meta:not([charset])').forEach(el => document.head.append(document.importNode(el, true)));
            const existingScripts = new Set([...document.head.querySelectorAll('script')].map(el => this.elementKey(el)));
            const scripts = [];
            for (const inert of next.head.querySelectorAll('script')) {
              if (existingScripts.has(this.elementKey(inert, baseURL)) ||
                  (inert.src && this.scripts.has(new URL(inert.getAttribute('src'), baseURL).href))) continue;
              const copy = document.importNode(inert, true);
              if (copy.hasAttribute('src')) copy.src = new URL(copy.getAttribute('src'), baseURL).href;
              document.head.append(copy);
              scripts.push(copy);
            }
            return scripts;
          },
        };
      } catch (error) { discard(); throw error; }
    },

    async visit(href, { replace = false, scroll = 'reset', restore = null, historyVisit = false, approved = false } = {}) {
      const url = new URL(href, location.href);
      if (!['http:', 'https:'].includes(url.protocol)) return;
      if (url.origin !== location.origin || url.username || url.password) {
        this.native(url, replace); return;
      }
      if (!document.head.querySelector('[data-proa-track="reload"]')) { this.native(url, replace); return; }
      this.init();
      if (!historyVisit && !approved && !this.emit('before-visit', { url: url.href }, document.documentElement, true)) return;
      const sameDocument = !historyVisit && (url.hash || location.hash) && this.key(url) === this.key(new URL(location.href));
      // An anchor click on a body that is still activating must not cancel the
      // remaining modules/scripts. Let that page finish, then apply this anchor.
      if (sameDocument && this.installing?.id === this.sequence) {
        const position = scroll === 'preserve' ? { x: scrollX, y: scrollY } : null;
        this.saveScroll(true);
        if (!this.writeHistory(url, replace)) return;
        this.installing.anchor = { url, position };
        this.scrollTo(url, position);
        LinkNavigation.scan();
        return;
      }
      // A previous body may have been retired before all of its scripts ran.
      // An anchor-only visit cannot reinstall it; use a fresh document instead.
      if (sameDocument && this.reloadOnRestore) {
        this.cancelVisit();
        this.saveScroll(true);
        if (!this.writeHistory(url, replace)) return;
        location.reload();
        return;
      }
      if (this.installing) this.reloadOnRestore = true;
      const id = ++this.sequence;
      this.controller?.abort();
      const controller = this.controller = new AbortController();
      const current = () => id === this.sequence;
      const previousScroll = { x: scrollX, y: scrollY };
      if (!historyVisit) this.saveScroll(true);
      history.scrollRestoration = historyVisit ? 'manual' : 'auto';
      // The browser has already changed history for popstate. Only restore its
      // coordinates after the requested document has been installed.
      if (sameDocument) {
        document.documentElement.removeAttribute('aria-busy');
        if (!this.writeHistory(url, replace)) return;
        this.scrollTo(url, scroll === 'preserve' ? previousScroll : null);
        if (!current()) return;
        LinkNavigation.scan();
        this.emit('load', { url: url.href });
        return;
      }
      let committed = false, preparedHead = null;
      const timeout = setTimeout(() => controller.abort(), 15000);
      document.documentElement.setAttribute('aria-busy', 'true');
      this.emit('visit', { url: url.href, action: historyVisit ? 'restore' : replace ? 'replace' : 'advance' });
      try {
        const page = await this.fetchPage(url, { signal: controller.signal });
        while (this.pendingSubmission) await this.pendingSubmission;
        if (!current()) return;
        const next = new DOMParser().parseFromString(page.html, 'text/html');
        const baseURL = new URL(next.querySelector('base')?.getAttribute('href') || page.url.href, page.url);
        const tracked = this.tracked(document);
        // Destinations opt in by carrying the same versioned runtime assets.
        if (!tracked || tracked !== this.tracked(next, baseURL) || next.querySelector('meta[name="proa-visit-control"][content="reload"]') ||
            next.querySelector('base')?.getAttribute('href') !== document.querySelector('base')?.getAttribute('href')) {
          throw new Error('Document assets changed');
        }
        const runtime = this.pageRuntime();
        preparedHead = await this.mergeHead(next, current, baseURL, controller.signal);
        while (this.pendingSubmission) await this.pendingSubmission;
        if (!current() || !preparedHead) return;
        // Observers may supersede this visit; notify before committing the head.
        this.emit('before-render', { url: page.url.href, newBody: next.body });
        if (!current()) return;
        runtime?.disposePage();
        if (!current()) return;
        // Set the final URL before body scripts run (relative URLs and auth
        // callbacks must see the destination, including a server redirect).
        const finalURL = new URL(page.url.href);
        if (url.hash && !finalURL.hash) finalURL.hash = url.hash;
        const headScripts = preparedHead.commit();
        if (!this.writeHistory(finalURL, historyVisit || replace, historyVisit ? restore || { x: 0, y: 0 } : { x: 0, y: 0 })) return;
        committed = true;
        const installation = this.installing = { id, anchor: null };
        document.body.replaceWith(document.importNode(next.body, true));
        if (!current()) return;
        for (const name of ['lang', 'dir']) {
          if (next.documentElement.hasAttribute(name)) document.documentElement.setAttribute(name, next.documentElement.getAttribute(name));
          else document.documentElement.removeAttribute(name);
        }
        for (const script of headScripts) {
          if (!current()) return;
          await this.activateScript(script, current);
        }
        if (!current()) return;
        runtime?.installPage();
        this.emit('render', { url: finalURL.href });
        for (const script of document.body.querySelectorAll('script')) {
          if (!current()) return;
          await this.activateScript(script, current);
        }
        if (!current()) return;
        this.pageRuntime()?.installPage();
        LinkNavigation.scan();
        const completedURL = installation.anchor?.url || finalURL;
        this.scrollTo(completedURL, installation.anchor ? installation.anchor.position : restore || (scroll === 'preserve' ? previousScroll : null));
        if (!current()) return;
        while (this.pendingSubmission) await this.pendingSubmission;
        if (!current()) return;
        this.installing = null;
        this.reloadOnRestore = false;
        // Finish history before observers can start a subsequent visit.
        this.saveScroll(true);
        if (!installation.nativeSubmit) this.emit('load', { url: location.href });
      } catch (error) {
        while (this.pendingSubmission) await this.pendingSubmission;
        if (this.installing?.nativeSubmit && current()) this.reloadOnRestore = true;
        else if (current()) this.native(committed ? new URL(location.href) : url, replace || historyVisit || committed);
      } finally {
        clearTimeout(timeout);
        preparedHead?.discard();
        if (this.installing?.id === id) this.installing = null;
        if (current()) {
          history.scrollRestoration = 'auto';
          document.documentElement.removeAttribute('aria-busy');
        }
      }
    },

    scrollTo(url, position) {
      let anchor;
      try { anchor = url.hash && document.getElementById(decodeURIComponent(url.hash.slice(1))); } catch (_) {}
      const focus = anchor || document.querySelector('[autofocus]') || document.querySelector('main, h1');
      if (focus instanceof HTMLElement) {
        const tabindex = focus.getAttribute('tabindex');
        if (tabindex === null) focus.setAttribute('tabindex', '-1');
        focus.focus({ preventScroll: true });
        if (tabindex === null) focus.removeAttribute('tabindex');
      }
      if (position) window.scrollTo(position.x, position.y);
      else if (anchor) anchor.scrollIntoView(); else window.scrollTo(0, 0);
    },

    init() {
      if (this.started) return;
      this.started = true;
      document.querySelectorAll('script[src]').forEach(script => {
        if (this.executableScript(script)) this.scripts.add(script.src);
      });
      if (history.scrollRestoration !== 'auto') history.scrollRestoration = 'auto';
      const initial = history.state?.[this.historyKey];
      if (!initial?.id || initial.url !== location.href) history.replaceState(this.state(), '', location.href);
      this.rememberEntry();
      const navigationType = performance.getEntriesByType('navigation')[0]?.type;
      const saved = initial?.url === location.href && ['reload', 'back_forward'].includes(navigationType) && this.storedScroll(initial.id);
      if (saved && document.readyState !== 'complete') {
        const id = this.entryId, sequence = this.sequence, x = scrollX, y = scrollY;
        let moved = false;
        const onScroll = () => { moved = true; };
        window.addEventListener('scroll', onScroll, { passive: true });
        window.addEventListener('load', () => requestAnimationFrame(() => {
          window.removeEventListener('scroll', onScroll);
          if (!moved && scrollX === x && scrollY === y && this.entryId === id && this.sequence === sequence) {
            window.scrollTo(saved.x, saved.y); this.saveScroll();
          }
        }), { once: true });
      }
      let scheduled = false;
      window.addEventListener('scroll', () => {
        if (scheduled) return;
        scheduled = true;
        requestAnimationFrame(() => { scheduled = false; this.saveScroll(); });
      }, { passive: true });
      window.addEventListener('popstate', event => {
        const outgoing = this.scrollPositions.get(this.entryId);
        if (outgoing) this.persistScroll(this.entryId, outgoing);
        const state = event.state?.[this.historyKey];
        const url = new URL(location.href);
        if (this.documentURL && this.key(url) === this.key(new URL(this.documentURL))) {
          // Native hash entries belong to this document even when their state
          // is null. Let the browser scroll them without replacing the body.
          if (this.reloadOnRestore && this.installing?.id !== this.sequence) {
            this.cancelVisit(); location.reload(); return;
          }
          if (this.installing?.id === this.sequence) this.installing.anchor = { url, position: null };
          else this.cancelVisit();
          history.scrollRestoration = 'auto';
          if (!state?.id || state.url !== url.href) {
            if (!this.writeHistory(url, true, undefined, this.nextEntryId())) return;
          } else this.rememberEntry();
          LinkNavigation.scan();
          return;
        }
        this.saveScroll();
        if (!state) { history.scrollRestoration = 'auto'; location.reload(); return; }
        const position = this.scrollPositions.get(state.id) || { x: state.x, y: state.y };
        history.scrollRestoration = 'manual';
        this.visit(location.href, { historyVisit: true, restore: position });
      });
      window.addEventListener('pagehide', () => { this.flushScroll(false); this.cancelVisit(); this.clearCache(); });
      window.addEventListener('pageshow', event => {
        if (event.persisted && this.reloadOnRestore) { location.reload(); return; }
        if (event.persisted) { history.scrollRestoration = 'auto'; LinkNavigation.scan(); }
      });
      // Same-origin credentials can change through native form submissions.
      document.addEventListener('submit', event => {
        // Real user events run microtasks between listeners. Wait a task so
        // bubble handlers can preventDefault, and hold a pending visit until
        // that decision is known before retiring it or clearing speculation.
        const submittedSequence = this.sequence;
        let finish;
        const pending = new Promise(resolve => { finish = resolve; });
        this.pendingSubmission = pending;
        setTimeout(() => {
          const method = event.submitter?.formMethod || event.target.getAttribute('method') || 'get';
          if (!event.defaultPrevented && method.toLowerCase() !== 'dialog') {
            const target = event.submitter?.formTarget || event.target.getAttribute('target') || document.querySelector('base[target]')?.getAttribute('target') || '_self';
            const self = ['_self', '_parent', '_top'].includes(target.toLowerCase()) || target === window.name;
            if (self && this.sequence === submittedSequence) {
              if (this.installing?.id === this.sequence) this.installing.nativeSubmit = true;
              else this.cancelVisit();
            }
            this.clearCache();
          }
          if (this.pendingSubmission === pending) this.pendingSubmission = null;
          finish();
        }, 0);
      }, true);
    },
  };

  const LinkNavigation = {
    selector: 'a[data-link][href]',
    activeStates: new WeakMap(),
    attempted: new WeakMap(),
    observing: new Set(),
    queue: new Map(),
    running: 0,
    scanScheduled: false,

    url(link) {
      if (!link.matches(this.selector)) return null;
      try {
        const url = new URL(link.getAttribute('href'), document.baseURI);
        if (!['http:', 'https:'].includes(url.protocol) || url.origin !== location.origin || url.username || url.password) return null;
        return url;
      } catch (_) { return null; }
    },

    eligible(link) {
      return !!document.head.querySelector('[data-proa-track="reload"]') && !!this.url(link) && !link.matches('[target], [download], [ping], [data-remote], [data-method], [data-confirm], [data-turbo-method], [data-turbo-confirm], [rel~="external"]') &&
        !link.closest('turbo-frame, [contenteditable="true"], [data-proa-navigation="false"]');
    },

    canPreload(link) {
      const url = this.url(link);
      if (!url || !this.eligible(link) || !['hover', 'viewport'].includes(link.dataset.prefetch || 'hover')) return false;
      if (Navigation.key(url) === Navigation.key(new URL(location.href))) return false;
      if (document.querySelector('meta[name="proa-prefetch"]')?.content === 'false' || navigator.connection?.saveData ||
          /(^|-)2g$/.test(navigator.connection?.effectiveType || '')) return false;
      return link.parentElement?.closest('[data-proa-prefetch]')?.getAttribute('data-proa-prefetch') !== 'false';
    },

    preload(link) {
      if (!link.isConnected || !this.canPreload(link)) return;
      const url = this.url(link), key = Navigation.key(url);
      if (this.attempted.get(link)?.key === key && this.attempted.get(link).expires > Date.now()) return;
      if (!Navigation.emit('before-prefetch', { url: url.href }, link, true)) return;
      // Defer so event handlers may invalidate a URL/policy before any request.
      queueMicrotask(() => {
        if (!link.isConnected || !this.canPreload(link) || Navigation.key(this.url(link)) !== key) return;
        if (this.queue.size >= Navigation.cacheLimit) return;
        this.attempted.set(link, { key, expires: Date.now() + Navigation.cacheTTL });
        if (!this.queue.has(key)) this.queue.set(key, { link, url });
        this.drain();
      });
    },

    drain() {
      while (this.running < 2 && this.queue.size) {
        const [key, entry] = this.queue.entries().next().value;
        this.queue.delete(key);
        const { link, url } = entry;
        if (!link.isConnected || !this.canPreload(link) || Navigation.key(this.url(link)) !== key) continue;
        this.running++;
        Navigation.fetchPage(url, { prefetch: true }).catch(() => {}).finally(() => { this.running--; this.drain(); });
      }
    },

    release(link) {
      this.observer?.unobserve(link); this.observing.delete(link); this.attempted.delete(link);
      const state = this.activeStates.get(link);
      if (!state) return;
      state.added.forEach(token => link.classList.remove(token));
      if (state.aria === null) link.removeAttribute('aria-current'); else link.setAttribute('aria-current', state.aria);
      this.activeStates.delete(link);
    },

    updateActive(link) {
      let state = this.activeStates.get(link);
      if (!state) {
        state = { added: [], aria: link.getAttribute('aria-current') };
        this.activeStates.set(link, state);
      }
      state.added.forEach(token => link.classList.remove(token)); state.added = [];
      const url = this.url(link), normalize = path => path.replace(/\/+$/, '') || '/';
      if (url && normalize(url.pathname) === normalize(location.pathname) && link.hasAttribute('data-active-class')) {
        for (const token of link.dataset.activeClass.split(/\s+/).filter(Boolean)) {
          if (!link.classList.contains(token)) { link.classList.add(token); state.added.push(token); }
        }
        link.setAttribute('aria-current', 'page');
      } else if (state.aria === null) link.removeAttribute('aria-current'); else link.setAttribute('aria-current', state.aria);
    },

    scan() {
      this.scanScheduled = false;
      if (!this.observer && typeof IntersectionObserver === 'function') {
        this.observer = new IntersectionObserver(entries => entries.forEach(entry => {
          if (entry.isIntersecting && entry.target.dataset.prefetch === 'viewport') this.preload(entry.target);
        }));
      }
      this.observing.forEach(link => {
        if (!link.isConnected || !link.matches(this.selector) || link.dataset.prefetch !== 'viewport') {
          this.observer?.unobserve(link); this.observing.delete(link);
        }
      });
      if (document.querySelector(this.selector) && document.head.querySelector('[data-proa-track="reload"]')) Navigation.init();
      document.querySelectorAll(this.selector).forEach(link => {
        this.updateActive(link);
        if (link.dataset.prefetch === 'viewport' && this.canPreload(link) && this.observer) {
          this.observer.unobserve(link); this.observing.add(link); this.observer.observe(link);
        }
      });
    },

    scheduleScan() {
      if (this.scanScheduled) return;
      this.scanScheduled = true;
      requestAnimationFrame(() => this.scan());
    },

    init() {
      const ready = () => this.scan();
      if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', ready, { once: true }); else ready();
      new MutationObserver(records => {
        records.forEach(record => {
          if (record.type === 'attributes' && record.target.matches('a') && !record.target.matches(this.selector)) this.release(record.target);
        });
        this.scheduleScan();
      }).observe(document.documentElement, {
        subtree: true, childList: true, attributes: true,
        attributeFilter: ['href', 'data-link', 'data-prefetch', 'data-active-class', 'target', 'download', 'data-proa-navigation', 'data-proa-prefetch', 'content'],
      });
      let hoverTimer;
      document.addEventListener('pointerover', event => {
        const link = event.target.closest?.(this.selector);
        if (!link || link.contains(event.relatedTarget) || (link.dataset.prefetch || 'hover') !== 'hover') return;
        clearTimeout(hoverTimer);
        hoverTimer = setTimeout(() => this.preload(link), 100);
      });
      document.addEventListener('pointerout', event => {
        const link = event.target.closest?.(this.selector);
        if (link && !link.contains(event.relatedTarget)) clearTimeout(hoverTimer);
      });
      document.addEventListener('focusin', event => {
        if (event.target.matches?.(this.selector) && (event.target.dataset.prefetch || 'hover') === 'hover') this.preload(event.target);
      });
      // Bubble at window so component/document click handlers get first refusal.
      window.addEventListener('click', event => {
        if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
        const link = event.target.closest?.(this.selector);
        if (!link || !this.eligible(link)) return;
        const url = this.url(link);
        event.preventDefault();
        if (!Navigation.emit('before-visit', { url: url.href }, link, true)) return;
        Navigation.visit(url.href, { replace: link.hasAttribute('data-replace'), scroll: link.dataset.scroll, approved: true });
      });
      document.addEventListener('proa:before-render', () => {
        this.queue.clear();
        this.observer?.disconnect(); this.observing.clear();
        document.querySelectorAll(this.selector).forEach(link => this.release(link));
      });
      window.addEventListener('hashchange', () => { Navigation.saveScroll(); this.scheduleScan(); });
    },
  };
  LinkNavigation.init();

  // ============================================================
  // DIALOG COMPONENT
  // ============================================================
  const DIALOG_CONTRACT = {
    root: '[data-dialog-root]',
    trigger: '[data-dialog-trigger]',
    portal: '[data-dialog-portal]',
    content: '[data-dialog-content], [data-sheet-content]',
    overlay: '[data-dialog-overlay]',
    title: '[data-dialog-title], [data-sheet-title]',
    description: '[data-dialog-description], [data-sheet-description]',
    idAttribute: 'data-dialog-id',
    idPrefix: 'dialog',
  };

  const Dialog = {
    selectors: {
      root: DIALOG_CONTRACT.root,
      trigger: DIALOG_CONTRACT.trigger,
      portal: DIALOG_CONTRACT.portal,
      content: DIALOG_CONTRACT.content,
      overlay: DIALOG_CONTRACT.overlay,
      close: '[data-dialog-close]',
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        syncModalContract(root, DIALOG_CONTRACT, root.dataset.state === 'open');
      });
      syncModalScrollLock();
    },

    open(root, opener) {
      const state = getState(root, { isAnimating: false });
      if (state.isAnimating) return;

      const { portal, content, overlay, triggers } = wireModalContract(root, DIALOG_CONTRACT);

      if (!portal || !content) return;

      state.opener = opener;
      root.dataset.state = 'open';
      root.style.setProperty('--proa-overlay-display', 'block');
      portal.style.display = 'block';
      portal.dataset.state = 'open';
      content.dataset.state = 'open';
      content.setAttribute('aria-hidden', 'false');
      if (overlay) overlay.dataset.state = 'open';
      setModalExpanded(triggers, true);
      syncModalScrollLock();

      requestAnimationFrame(() => {
        if (root.dataset.state !== 'open') return;
        if (root.hasAttribute('data-alert-dialog-root')) {
          const cancel = findOwnedDescendant(
            content,
            this.selectors.content,
            '[data-alert-dialog-cancel]'
          );
          if (cancel) {
            cancel.focus({ preventScroll: true });
            return;
          }
        }
        content.focus({ preventScroll: true });
      });
    },

    close(root) {
      const state = getState(root, { isAnimating: false });
      if (state.isAnimating || root.dataset.state !== 'open') return;

      const { portal, content, overlay, triggers } = wireModalContract(root, DIALOG_CONTRACT);

      if (!portal || !content) return;
      restoreModalFocus(root, triggers);

      state.isAnimating = true;
      root.dataset.state = 'closed';
      root.style.setProperty('--proa-overlay-display', 'none');
      portal.dataset.state = 'closed';
      content.dataset.state = 'closed';
      content.setAttribute('aria-hidden', 'true');
      if (overlay) overlay.dataset.state = 'closed';
      setModalExpanded(triggers, false);
      syncModalScrollLock();

      const onAnimationEnd = () => {
        content.removeEventListener('animationend', onAnimationEnd);
        state.isAnimating = false;
        if (root.dataset.state === 'closed') {
          portal.style.display = 'none';
        }
      };
      content.addEventListener('animationend', onAnimationEnd);

      // Fallback timeout
      setTimeout(() => {
        if (state.isAnimating) {
          state.isAnimating = false;
          if (root.dataset.state === 'closed') {
            portal.style.display = 'none';
          }
        }
      }, 200);

    },

    toggle(root, opener) {
      if (root.dataset.state === 'open') {
        this.close(root);
      } else {
        this.open(root, opener);
      }
    },

    // Handle focus trap
    handleTab(root, e) {
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      if (!content) return;

      const focusable = Array.from(content.querySelectorAll(
        'button, [href], input, select, textarea, [tabindex]'
      )).filter(element => {
        if (element.disabled || element.tabIndex < 0) return false;
        if (element.closest('[hidden], [aria-hidden="true"]')) return false;
        return element.getClientRects().length > 0;
      });
      const active = document.activeElement;

      if (focusable.length === 0) {
        e.preventDefault();
        content.focus();
        return;
      }

      const first = focusable[0];
      const last = focusable[focusable.length - 1];

      if (active === content || !content.contains(active)) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      } else if (e.shiftKey && active === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    },

    handleClick(target, e) {
      // Trigger click
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        const root = trigger.closest(this.selectors.root);
        if (root) this.toggle(root, trigger);
        return true;
      }

      // Close button click
      const closeBtn = target.closest(this.selectors.close);
      if (closeBtn) {
        const root = closeBtn.closest(this.selectors.root);
        if (root) this.close(root);
        return true;
      }

      // Overlay click (only direct clicks)
      const overlay = target.closest(this.selectors.overlay);
      if (overlay && e.target === overlay) {
        const root = overlay.closest(this.selectors.root);
        if (root && root.hasAttribute('data-alert-dialog-root')) {
          e.preventDefault();
          return true;
        }
        if (root) this.close(root);
        return true;
      }

      return false;
    },

    handleKeydown(e) {
      // Escape to close
      if (e.key === 'Escape') {
        const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
        if (openRoot) {
          if (openRoot.hasAttribute('data-alert-dialog-root')) {
            e.preventDefault();
            return true;
          }
          const state = getState(openRoot, { isAnimating: false });
          if (!state.isAnimating) {
            this.close(openRoot);
            return true;
          }
        }
      }

      // Tab for focus trap
      if (e.key === 'Tab') {
        const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
        if (openRoot) {
          this.handleTab(openRoot, e);
          return true;
        }
      }

      return false;
    }
  };

  initializeOnReady(() => Dialog.init());

  // ============================================================
  // POPOVER COMPONENT
  // ============================================================
  const Popover = {
    selectors: {
      root: '[data-popover-root]',
      trigger: '[data-popover-trigger]',
      content: '[data-popover-content]',
      close: '[data-popover-close]',
    },

    wire(root) {
      const trigger = findOwnedPart(root, this.selectors.root, this.selectors.trigger);
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      const id = ensureContractId(root, 'data-popover-id', 'popover');

      if (trigger && !trigger.id) trigger.id = `${id}--trigger`;
      if (content && !content.id) content.id = `${id}--content`;
      if (trigger && content) {
        trigger.setAttribute('aria-controls', content.id);
        content.setAttribute('aria-labelledby', trigger.id);
      }

      return { trigger, content };
    },

    sync(root, open) {
      const { trigger, content } = this.wire(root);
      const state = open ? 'open' : 'closed';

      root.dataset.state = state;
      root.style.setProperty('--proa-overlay-display', open ? 'block' : 'none');
      if (trigger) trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
      if (content) {
        content.dataset.state = state;
        content.setAttribute('aria-hidden', open ? 'false' : 'true');
        content.style.display = open ? 'block' : 'none';
      }

      return { trigger, content };
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        this.sync(root, root.dataset.state === 'open');
        if (root.dataset.state === 'open') this.position(root);
      });
    },

    // Position the popover relative to root (which wraps the trigger)
    position(root) {
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      if (!content) return;

      const side = root.dataset.side || 'bottom';
      const align = root.dataset.align || 'center';
      const gap = 8; // pixels between trigger and content

      // Use offsetWidth/offsetHeight for reliable measurement
      const rootWidth = root.offsetWidth;
      const rootHeight = root.offsetHeight;
      const contentWidth = content.offsetWidth;
      const contentHeight = content.offsetHeight;

      let top = 0;
      let left = 0;

      // Calculate position based on side
      switch (side) {
        case 'top':
          top = -contentHeight - gap;
          break;
        case 'bottom':
          top = rootHeight + gap;
          break;
        case 'left':
          left = -contentWidth - gap;
          top = (rootHeight - contentHeight) / 2;
          break;
        case 'right':
          left = rootWidth + gap;
          top = (rootHeight - contentHeight) / 2;
          break;
      }

      // Calculate alignment for top/bottom
      if (side === 'top' || side === 'bottom') {
        switch (align) {
          case 'start':
            left = 0;
            break;
          case 'center':
            left = (rootWidth - contentWidth) / 2;
            break;
          case 'end':
            left = rootWidth - contentWidth;
            break;
        }
      }

      // Calculate alignment for left/right
      if (side === 'left' || side === 'right') {
        switch (align) {
          case 'start':
            top = 0;
            break;
          case 'center':
            top = (rootHeight - contentHeight) / 2;
            break;
          case 'end':
            top = rootHeight - contentHeight;
            break;
        }
      }

      content.style.left = `${left}px`;
      content.style.top = `${top}px`;
      content.dataset.side = side;
    },

    open(root) {
      const state = getState(root, { isAnimating: false });
      if (state.isAnimating) return;

      const { content, trigger } = this.wire(root);
      if (!content) return;

      root.dataset.state = 'open';
      root.style.setProperty('--proa-overlay-display', 'block');
      content.style.display = 'block';
      content.dataset.state = 'open';
      content.setAttribute('aria-hidden', 'false');
      if (trigger) trigger.setAttribute('aria-expanded', 'true');

      // Position after display
      this.position(root);

      requestAnimationFrame(() => content.focus());
    },

    close(root, restoreFocus = true) {
      const state = getState(root, { isAnimating: false });
      if (state.isAnimating || root.dataset.state !== 'open') return;

      const { content, trigger } = this.wire(root);
      if (!content) return;

      state.isAnimating = true;
      root.dataset.state = 'closed';
      content.dataset.state = 'closed';
      content.setAttribute('aria-hidden', 'true');
      if (trigger) trigger.setAttribute('aria-expanded', 'false');

      const onAnimationEnd = () => {
        content.removeEventListener('animationend', onAnimationEnd);
        state.isAnimating = false;
        if (root.dataset.state === 'closed') {
          content.style.display = 'none';
          root.style.setProperty('--proa-overlay-display', 'none');
        }
      };
      content.addEventListener('animationend', onAnimationEnd);

      // Fallback timeout
      setTimeout(() => {
        if (state.isAnimating) {
          state.isAnimating = false;
          if (root.dataset.state === 'closed') {
            content.style.display = 'none';
            root.style.setProperty('--proa-overlay-display', 'none');
          }
        }
      }, 200);

      if (restoreFocus && trigger) trigger.focus();
    },

    toggle(root) {
      if (root.dataset.state === 'open') {
        this.close(root);
      } else {
        this.open(root);
      }
    },

    handleClick(target, e) {
      // Trigger click
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        const root = trigger.closest(this.selectors.root);
        if (root) {
          this.toggle(root);
          return true;
        }
      }

      // Close button click
      const closeBtn = target.closest(this.selectors.close);
      if (closeBtn) {
        const root = closeBtn.closest(this.selectors.root);
        if (root) {
          this.close(root);
          return true;
        }
      }

      // Click outside to close
      const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
      if (openRoot) {
        const { content, trigger } = this.wire(openRoot);
        // If click is outside both content and trigger, close
        if (content && !content.contains(target) && trigger && !trigger.contains(target)) {
          // Outside clicks transfer focus to the clicked control, including
          // native popover invokers. Restoring it here breaks that contract.
          this.close(openRoot, false);
          // Don't return true - let other handlers process the click
        }
      }

      return false;
    },

    handleKeydown(e) {
      // Escape to close
      if (e.key === 'Escape') {
        const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
        if (openRoot) {
          const state = getState(openRoot, { isAnimating: false });
          if (!state.isAnimating) {
            this.close(openRoot);
            return true;
          }
        }
      }

      return false;
    }
  };

  initializeOnReady(() => Popover.init());

  // ============================================================
  // TOOLTIP COMPONENT
  // ============================================================
  const Tooltip = {
    selectors: {
      root: '[data-tooltip-root]',
      trigger: '[data-tooltip-trigger]',
      content: '[data-tooltip-content]',
    },

    listenersInstalled: false,
    supportsCssAnchors: typeof CSS !== 'undefined' &&
      CSS.supports('anchor-name', '--proa-tooltip-trigger') &&
      CSS.supports('anchor-scope', '--proa-tooltip-trigger') &&
      CSS.supports('top', 'anchor(bottom)') &&
      CSS.supports('position-try-fallbacks', 'flip-block') &&
      typeof HTMLElement.prototype.showPopover === 'function',

    // Only nested top-layer tooltips need this one-time behavior probe. Some
    // engines accept the syntax but misplace anchors after the parent flips.
    chainedAnchorsSupported: null,

    canPositionChainedAnchors() {
      if (!this.supportsCssAnchors) return false;
      if (this.chainedAnchorsSupported !== null) return this.chainedAnchorsSupported;
      const fixture = document.createElement('div');
      fixture.setAttribute('aria-hidden', 'true');
      fixture.style.cssText = 'position:fixed;left:0;top:calc(100vh - 20px);width:40px;height:10px;visibility:hidden;pointer-events:none;anchor-name:--proa-tooltip-probe-parent';
      const parent = document.createElement('div');
      parent.setAttribute('popover', 'manual');
      parent.style.cssText = 'position:fixed;position-anchor:--proa-tooltip-probe-parent;inset:auto;top:anchor(bottom);left:anchor(left);width:200px;height:200px;margin:0;padding:0;border:0;position-try-fallbacks:flip-block';
      const trigger = document.createElement('div');
      trigger.style.cssText = 'margin-top:20px;width:40px;height:10px;anchor-name:--proa-tooltip-probe-child';
      const child = document.createElement('div');
      child.setAttribute('popover', 'manual');
      child.style.cssText = 'position:fixed;position-anchor:--proa-tooltip-probe-child;inset:auto;top:anchor(top);left:anchor(right);width:100px;height:100px;margin:0;padding:0;border:0;position-try-fallbacks:flip-inline,flip-block';
      fixture.append(parent);
      parent.append(trigger, child);
      document.body.append(fixture);
      try {
        parent.showPopover();
        child.showPopover();
        this.chainedAnchorsSupported = Math.abs(child.getBoundingClientRect().top - trigger.getBoundingClientRect().top) < 1;
      } finally {
        fixture.remove();
      }
      return this.chainedAnchorsSupported;
    },

    hidePanel(root, content) {
      if (content.hasAttribute('popover') && content.matches(':popover-open')) content.hidePopover();
      content.style.display = 'none';
      root.style.setProperty('--proa-overlay-display', 'none');
    },

    positionWithCssAnchors(root, content) {
      if (!this.supportsCssAnchors) return false;
      if (root.parentElement?.closest('[popover]') && !this.canPositionChainedAnchors()) return false;
      root.dataset.positioning = 'css-anchor';
      content.dataset.positioning = 'css-anchor';
      content.dataset.side = root.dataset.side || 'top';
      content.dataset.align = root.dataset.align || 'center';
      content.setAttribute('popover', 'manual');
      for (const property of ['position', 'inset', 'left', 'top', 'right', 'bottom', 'max-width', 'max-height', 'margin', 'overflow']) {
        content.style.removeProperty(property);
      }
      if (!content.matches(':popover-open')) content.showPopover();
      return true;
    },

    wire(root) {
      const trigger = findOwnedPart(root, this.selectors.root, this.selectors.trigger);
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      const id = ensureContractId(root, 'data-tooltip-id', 'tooltip');

      if (trigger && !trigger.id) trigger.id = `${id}--trigger`;
      if (content && !content.id) content.id = `${id}--content`;
      if (trigger && content) trigger.setAttribute('aria-describedby', content.id);

      return { trigger, content };
    },

    sync(root, open) {
      const { content } = this.wire(root);
      const state = open ? 'open' : 'closed';

      root.dataset.state = state;
      root.style.setProperty('--proa-overlay-display', open ? 'block' : 'none');
      if (content) {
        content.dataset.state = state;
        content.setAttribute('aria-hidden', open ? 'false' : 'true');
        if (open) content.style.display = 'block';
        else this.hidePanel(root, content);
      }
    },

    // Position the tooltip relative to root (which wraps the trigger).
    // The offsets are root-relative, but collision handling has to happen in
    // viewport space: flip to the opposite side when the preferred side lacks
    // room, then clamp so the bubble never renders outside the window.
    position(root) {
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      if (!content) return;
      if (this.positionWithCssAnchors(root, content)) return;
      root.dataset.positioning = 'javascript';
      content.dataset.positioning = 'javascript';
      const topLayer = typeof content.showPopover === 'function';
      content.style.position = topLayer ? 'fixed' : 'absolute';
      content.style.inset = 'auto';
      content.style.margin = '0';
      if (topLayer) {
        content.setAttribute('popover', 'manual');
        if (!content.matches(':popover-open')) content.showPopover();
      } else content.removeAttribute('popover');

      const preferredSide = root.dataset.side || 'top';
      const align = root.dataset.align || 'center';
      const rtl = getComputedStyle(root).direction === 'rtl';
      const horizontalAlign = rtl && align !== 'center' ? (align === 'start' ? 'end' : 'start') : align;
      const gap = 6; // smaller gap for tooltips
      const margin = 8; // minimum clearance from the viewport edge

      const rootRect = root.getBoundingClientRect();
      const viewportWidth = window.innerWidth;
      const viewportHeight = window.innerHeight;

      // Cap the width before measuring: the recipe sizes the bubble to its
      // text (max-content), so this cap is what makes long text wrap instead
      // of overflowing the window.
      content.style.maxWidth = `${Math.max(0, viewportWidth - margin * 2)}px`;
      content.style.maxHeight = `${Math.max(0, viewportHeight - margin * 2)}px`;
      content.style.overflow = 'auto';

      // Use offsetWidth/offsetHeight for more reliable measurement
      const rootWidth = root.offsetWidth;
      const rootHeight = root.offsetHeight;
      const contentWidth = content.offsetWidth;
      const contentHeight = content.offsetHeight;

      // Flip to the opposite side when the preferred side cannot fit the
      // bubble and the other side has more room.
      const spaceAbove = rootRect.top - gap - margin;
      const spaceBelow = viewportHeight - rootRect.bottom - gap - margin;
      const spaceLeft = rootRect.left - gap - margin;
      const spaceRight = viewportWidth - rootRect.right - gap - margin;

      let side = preferredSide;
      if (side === 'top' && contentHeight > spaceAbove && spaceBelow > spaceAbove) {
        side = 'bottom';
      } else if (side === 'bottom' && contentHeight > spaceBelow && spaceAbove > spaceBelow) {
        side = 'top';
      } else if (side === 'left' && contentWidth > spaceLeft && spaceRight > spaceLeft) {
        side = 'right';
      } else if (side === 'right' && contentWidth > spaceRight && spaceLeft > spaceRight) {
        side = 'left';
      }

      let top = 0;
      let left = 0;

      // Calculate position based on side
      switch (side) {
        case 'top':
          top = -contentHeight - gap;
          break;
        case 'bottom':
          top = rootHeight + gap;
          break;
        case 'left':
          left = -contentWidth - gap;
          top = (rootHeight - contentHeight) / 2;
          break;
        case 'right':
          left = rootWidth + gap;
          top = (rootHeight - contentHeight) / 2;
          break;
      }

      // Calculate alignment for top/bottom
      if (side === 'top' || side === 'bottom') {
        switch (horizontalAlign) {
          case 'start':
            left = 0;
            break;
          case 'center':
            left = (rootWidth - contentWidth) / 2;
            break;
          case 'end':
            left = rootWidth - contentWidth;
            break;
        }
      }

      // Calculate alignment for left/right
      if (side === 'left' || side === 'right') {
        switch (align) {
          case 'start':
            top = 0;
            break;
          case 'center':
            top = (rootHeight - contentHeight) / 2;
            break;
          case 'end':
            top = rootHeight - contentHeight;
            break;
        }
      }

      // Clamp to the viewport, converting the viewport-space bounds into
      // root-relative offsets.
      left = Math.max(
        margin - rootRect.left,
        Math.min(left, viewportWidth - margin - contentWidth - rootRect.left)
      );
      top = Math.max(
        margin - rootRect.top,
        Math.min(top, viewportHeight - margin - contentHeight - rootRect.top)
      );

      content.style.left = `${topLayer ? rootRect.left + left : left}px`;
      content.style.top = `${topLayer ? rootRect.top + top : top}px`;
      content.dataset.side = side;
    },

    show(root) {
      const state = getState(root, { isAnimating: false, showTimeout: null, hideTimeout: null });

      // Clear any pending hide
      if (state.hideTimeout) {
        clearTimeout(state.hideTimeout);
        state.hideTimeout = null;
      }

      if (state.hideCleanup) state.hideCleanup();
      // Multiple focus/hover events share one pending disclosure.
      if (root.dataset.state === 'open' || state.showTimeout) return;

      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      if (!content) return;

      // Get delay from data attribute (default 200ms)
      const delay = parseInt(root.dataset.delay || '200', 10);

      // Set timeout for showing
      state.showTimeout = setTimeout(() => {
        state.showTimeout = null;
        if (!root.isConnected) return;
        this.sync(root, true);

        // Position after display
        this.position(root);
      }, delay);
    },

    hide(root) {
      const state = getState(root, { isAnimating: false, showTimeout: null, hideTimeout: null });

      // Clear any pending show
      if (state.showTimeout) {
        clearTimeout(state.showTimeout);
        state.showTimeout = null;
      }

      // If already closed, do nothing
      if (root.dataset.state !== 'open') return;

      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      if (!content) return;

      // Hide immediately (no delay on hide)
      root.dataset.state = 'closed';
      content.dataset.state = 'closed';
      content.setAttribute('aria-hidden', 'true');

      const cleanup = () => {
        content.removeEventListener('animationend', finishHide);
        if (state.hideTimeout) clearTimeout(state.hideTimeout);
        state.hideTimeout = null;
        state.hideCleanup = null;
      };
      const finishHide = (event) => {
        if (event && event.target !== content) return;
        cleanup();
        if (root.dataset.state === 'closed') this.hidePanel(root, content);
      };
      if (state.hideCleanup) state.hideCleanup();
      state.hideCleanup = cleanup;
      content.addEventListener('animationend', finishHide);
      // Read animation timing, never layout, so customized durations retain
      // their exit animation. Missing/reduced animations close immediately.
      const style = getComputedStyle(content);
      const delays = style.animationDelay.split(',').map(value => parseFloat(value) * 1000);
      const duration = Math.max(0, ...style.animationDuration.split(',').map((value, index) =>
        parseFloat(value) * 1000 + delays[index % delays.length]));
      if (style.animationName === 'none' || duration === 0) finishHide();
      else state.hideTimeout = setTimeout(finishHide, duration + 50);
    },

    // Setup hover/focus listeners on init
    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        const open = root.dataset.state === 'open';
        this.sync(root, open);
        if (open) this.position(root);
      });

      if (this.listenersInstalled) return;
      this.listenersInstalled = true;

      // Mouseenter on trigger - show tooltip
      document.addEventListener('mouseenter', (e) => {
        if (!e.target || !e.target.closest) return;
        const trigger = e.target.closest(this.selectors.trigger);
        if (trigger) {
          const root = trigger.closest(this.selectors.root);
          if (root) this.show(root);
        }
      }, true);

      // Mouseleave on trigger - hide tooltip
      document.addEventListener('mouseleave', (e) => {
        if (!e.target || !e.target.closest) return;
        const trigger = e.target.closest(this.selectors.trigger);
        if (trigger) {
          const root = trigger.closest(this.selectors.root);
          if (root) this.hide(root);
        }
      }, true);

      // Focus on trigger - show tooltip
      document.addEventListener('focusin', (e) => {
        if (!e.target || !e.target.closest) return;
        const trigger = e.target.closest(this.selectors.trigger);
        if (trigger) {
          const root = trigger.closest(this.selectors.root);
          if (root) this.show(root);
        }
      });

      // Blur on trigger - hide tooltip
      document.addEventListener('focusout', (e) => {
        if (!e.target || !e.target.closest) return;
        const trigger = e.target.closest(this.selectors.trigger);
        if (trigger) {
          const root = trigger.closest(this.selectors.root);
          if (root) this.hide(root);
        }
      });
    },

    handleKeydown(e) {
      // Escape to hide all tooltips
      if (e.key === 'Escape') {
        const focusedRoot = e.target?.closest?.(this.selectors.root);
        const pending = focusedRoot && getState(focusedRoot).showTimeout;
        const openRoots = document.querySelectorAll(`${this.selectors.root}[data-state="open"]`);
        if (focusedRoot) this.hide(focusedRoot);
        openRoots.forEach(root => this.hide(root));
        const handled = Boolean(pending || openRoots.length);
        if (handled) e.preventDefault();
        return handled;
      }
      return false;
    }
  };

  // Initialize tooltip hover/focus listeners
  initializeOnReady(() => Tooltip.init());

  // ============================================================
  // THEME TOGGLE COMPONENT
  // ============================================================
  const ThemeToggle = {
    selectors: {
      button: '[data-theme-toggle-button]',
    },

    // Shared with the docs-site chrome toggle: same storage key, same root
    // class, so component instances and host-page toggles stay in agreement.
    storageKey: 'theme',

    apply(dark) {
      const root = document.documentElement;
      root.classList.toggle('dark', dark);
      root.style.colorScheme = dark ? 'dark' : 'light';
    },

    // Stored choice wins; otherwise follow the OS preference.
    preferredDark() {
      let saved = null;
      try { saved = localStorage.getItem(this.storageKey); } catch (_) { /* storage unavailable */ }
      if (saved === 'dark') return true;
      if (saved === 'light') return false;
      return !!(window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches);
    },

    toggle() {
      const dark = !document.documentElement.classList.contains('dark');
      this.apply(dark);
      try { localStorage.setItem(this.storageKey, dark ? 'dark' : 'light'); } catch (_) { /* storage unavailable */ }
    },

    handleClick(target) {
      if (!target || !target.closest) return false;
      const button = target.closest(this.selectors.button);
      if (!button) return false;
      this.toggle();
      return true;
    },

    // Apply the stored/OS theme on load — but only on pages that actually
    // render a toggle. Hosts without one keep full control of the root class.
    init() {
      if (!document.querySelector(this.selectors.button)) return;
      this.apply(this.preferredDark());
    },
  };

  initializeOnReady(() => ThemeToggle.init());

  // ============================================================
  // ACCORDION COMPONENT
  // ============================================================
  const Accordion = {
    selectors: {
      root: '[data-accordion-root]',
      item: '[data-accordion-item]',
      trigger: '[data-accordion-trigger]',
      content: '[data-accordion-content]',
    },

    open(item) {
      const root = item.closest(this.selectors.root);
      if (!root) return;

      const state = getState(item, { isAnimating: false });
      if (state.isAnimating) return;

      // Check if disabled
      if (item.dataset.disabled === 'true') return;

      const content = item.querySelector(this.selectors.content);
      const trigger = item.querySelector(this.selectors.trigger);
      if (!content) return;

      // For single mode, close other items first
      const accordionType = root.dataset.type || 'single';
      if (accordionType === 'single') {
        const openItems = root.querySelectorAll(`${this.selectors.item}[data-state="open"]`);
        openItems.forEach(openItem => {
          if (openItem !== item) {
            this.close(openItem);
          }
        });
      }

      // Update state
      item.dataset.state = 'open';
      content.dataset.state = 'open';
      content.hidden = false;
      if (trigger) trigger.setAttribute('aria-expanded', 'true');

      // Store content height for CSS animation
      const height = content.scrollHeight;
      content.style.setProperty('--proa-accordion-height', `${height}px`);

      // Update root value
      this.updateRootValue(root);
    },

    close(item) {
      const root = item.closest(this.selectors.root);
      if (!root) return;

      const state = getState(item, { isAnimating: false });
      if (state.isAnimating || item.dataset.state !== 'open') return;

      // In single non-collapsible mode, prevent closing
      const accordionType = root.dataset.type || 'single';
      const collapsible = root.dataset.collapsible === 'true';
      if (accordionType === 'single' && !collapsible) {
        // Check if this is the only open item
        const openItems = root.querySelectorAll(`${this.selectors.item}[data-state="open"]`);
        if (openItems.length === 1 && openItems[0] === item) {
          return; // Can't close the only open item
        }
      }

      const content = item.querySelector(this.selectors.content);
      const trigger = item.querySelector(this.selectors.trigger);
      if (!content) return;

      state.isAnimating = true;
      item.dataset.state = 'closed';
      content.dataset.state = 'closed';
      if (trigger) trigger.setAttribute('aria-expanded', 'false');

      const onAnimationEnd = () => {
        content.removeEventListener('animationend', onAnimationEnd);
        state.isAnimating = false;
        if (item.dataset.state === 'closed') {
          content.hidden = true;
        }
      };
      content.addEventListener('animationend', onAnimationEnd);

      // Fallback timeout
      setTimeout(() => {
        if (state.isAnimating) {
          state.isAnimating = false;
          if (item.dataset.state === 'closed') {
            content.hidden = true;
          }
        }
      }, 200);

      // Update root value
      this.updateRootValue(root);
    },

    toggle(item) {
      if (item.dataset.state === 'open') {
        this.close(item);
      } else {
        this.open(item);
      }
    },

    updateRootValue(root) {
      const openItems = root.querySelectorAll(`${this.selectors.item}[data-state="open"]`);
      const values = Array.from(openItems).map(item => item.dataset.value).filter(Boolean);
      root.dataset.value = values.join(',');
    },

    // Initialize default open items
    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        const defaultValue = root.dataset.value;
        if (defaultValue) {
          const values = defaultValue.split(',').map(v => v.trim());
          values.forEach(value => {
            const item = root.querySelector(`${this.selectors.item}[data-value="${value}"]`);
            if (item) {
              // Open without animation on init
              const content = item.querySelector(this.selectors.content);
              const trigger = item.querySelector(this.selectors.trigger);
              if (content) {
                item.dataset.state = 'open';
                content.dataset.state = 'open';
                content.hidden = false;
                const height = content.scrollHeight;
                content.style.setProperty('--proa-accordion-height', `${height}px`);
              }
              if (trigger) trigger.setAttribute('aria-expanded', 'true');
            }
          });
        }
      });
    },

    handleClick(target, e) {
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        const item = trigger.closest(this.selectors.item);
        if (item) {
          this.toggle(item);
          return true;
        }
      }
      return false;
    },

    handleKeydown(e) {
      const trigger = e.target.closest(this.selectors.trigger);
      if (!trigger) return false;

      const item = trigger.closest(this.selectors.item);
      const root = item?.closest(this.selectors.root);
      if (!root) return false;

      const items = Array.from(root.querySelectorAll(this.selectors.item));
      const triggers = items.map(i => i.querySelector(this.selectors.trigger)).filter(Boolean);
      const currentIndex = triggers.indexOf(trigger);

      switch (e.key) {
        case 'ArrowDown':
          e.preventDefault();
          const nextIndex = (currentIndex + 1) % triggers.length;
          triggers[nextIndex]?.focus();
          return true;

        case 'ArrowUp':
          e.preventDefault();
          const prevIndex = (currentIndex - 1 + triggers.length) % triggers.length;
          triggers[prevIndex]?.focus();
          return true;

        case 'Home':
          e.preventDefault();
          triggers[0]?.focus();
          return true;

        case 'End':
          e.preventDefault();
          triggers[triggers.length - 1]?.focus();
          return true;

        case 'Enter':
        case ' ':
          e.preventDefault();
          this.toggle(item);
          return true;
      }

      return false;
    }
  };

  // Initialize accordion default values
  Accordion.init();

  // ============================================================
  // COLLAPSIBLE COMPONENT
  // ============================================================
  const Collapsible = {
    selectors: {
      root: '[data-collapsible-root]',
      trigger: '[data-collapsible-trigger]',
      content: '[data-collapsible-content]',
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        this.sync(root, root.dataset.state === 'open');
      });
    },

    sync(root, open) {
      const state = open ? 'open' : 'closed';
      const trigger = findOwnedPart(root, this.selectors.root, this.selectors.trigger);
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      const id = ensureContractId(root, 'data-collapsible-id', 'collapsible');
      const isDisabled = root.dataset.disabled === 'true';

      root.dataset.state = state;
      root.style.setProperty('--proa-collapsible-display', open ? 'block' : 'none');

      if (trigger) {
        if (!trigger.id) trigger.id = `${id}--trigger`;
        trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
        trigger.setAttribute('aria-disabled', isDisabled ? 'true' : 'false');
        if ('disabled' in trigger) trigger.disabled = isDisabled;
      }

      if (content) {
        if (!content.id) content.id = `${id}--content`;
        content.dataset.state = state;
        content.setAttribute('aria-hidden', open ? 'false' : 'true');
        content.hidden = !open;
      }

      if (trigger && content) trigger.setAttribute('aria-controls', content.id);
    },

    toggle(root) {
      if (root.dataset.disabled === 'true') return;
      this.sync(root, root.dataset.state !== 'open');
    },

    handleClick(target) {
      const trigger = target.closest(this.selectors.trigger);
      if (!trigger) return false;
      const root = trigger.closest(this.selectors.root);
      if (!root) return false;
      this.toggle(root);
      return true;
    },

    handleKeydown(e) {
      if (e.key !== 'Enter' && e.key !== ' ') return false;
      const trigger = e.target.closest(this.selectors.trigger);
      if (!trigger) return false;
      const root = trigger.closest(this.selectors.root);
      if (!root) return false;
      e.preventDefault();
      this.toggle(root);
      return true;
    },
  };

  Collapsible.init();
  document.addEventListener('DOMContentLoaded', () => Collapsible.init());
  document.addEventListener('turbo:load', () => Collapsible.init());
  document.addEventListener('proa:load', () => Collapsible.init());
  document.addEventListener('turbo:render', () => Collapsible.init());
  document.addEventListener('proa:render', () => Collapsible.init());

  // ============================================================
  // DRAWER COMPONENT
  // ============================================================
  const DRAWER_CONTRACT = {
    root: '[data-drawer-root]',
    trigger: '[data-drawer-trigger]',
    portal: '[data-drawer-portal]',
    content: '[data-drawer-content]',
    overlay: '[data-drawer-overlay]',
    title: '[data-drawer-title]',
    description: '[data-drawer-description]',
    idAttribute: 'data-drawer-id',
    idPrefix: 'drawer',
  };

  const Drawer = {
    selectors: {
      root: DRAWER_CONTRACT.root,
      trigger: DRAWER_CONTRACT.trigger,
      portal: DRAWER_CONTRACT.portal,
      content: DRAWER_CONTRACT.content,
      overlay: DRAWER_CONTRACT.overlay,
      close: '[data-drawer-close]',
      handle: '[data-drawer-handle]',
    },

    // Drag state
    dragState: {
      isDragging: false,
      startY: 0,
      startX: 0,
      currentY: 0,
      currentX: 0,
      root: null,
      content: null,
      direction: 'bottom',
    },

    // Threshold for closing (percentage of drawer size)
    closeThreshold: 0.25,
    // Velocity threshold for quick flick to close
    velocityThreshold: 500,

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        syncModalContract(root, DRAWER_CONTRACT, root.dataset.state === 'open');
      });
      syncModalScrollLock();
    },

    open(root, opener) {
      const state = getState(root, { isAnimating: false });
      if (state.isAnimating) return;

      const { portal, content, overlay, triggers } = wireModalContract(root, DRAWER_CONTRACT);

      if (!portal || !content) return;

      state.opener = opener;
      root.dataset.state = 'open';
      root.style.setProperty('--proa-overlay-display', 'block');
      portal.style.display = 'block';
      portal.dataset.state = 'open';
      content.dataset.state = 'open';
      content.setAttribute('aria-hidden', 'false');
      content.style.transform = ''; // Reset any drag transform
      if (overlay) overlay.dataset.state = 'open';
      setModalExpanded(triggers, true);
      syncModalScrollLock();

      requestAnimationFrame(() => {
        if (root.dataset.state === 'open') content.focus({ preventScroll: true });
      });
    },

    close(root) {
      const state = getState(root, { isAnimating: false });
      if (state.isAnimating || root.dataset.state !== 'open') return;

      const { portal, content, overlay, triggers } = wireModalContract(root, DRAWER_CONTRACT);

      if (!portal || !content) return;
      restoreModalFocus(root, triggers);

      state.isAnimating = true;
      root.dataset.state = 'closed';
      root.style.setProperty('--proa-overlay-display', 'none');
      portal.dataset.state = 'closed';
      content.dataset.state = 'closed';
      content.setAttribute('aria-hidden', 'true');
      content.style.transform = ''; // Reset any drag transform
      if (overlay) overlay.dataset.state = 'closed';
      setModalExpanded(triggers, false);
      syncModalScrollLock();

      const onAnimationEnd = () => {
        content.removeEventListener('animationend', onAnimationEnd);
        state.isAnimating = false;
        if (root.dataset.state === 'closed') {
          portal.style.display = 'none';
        }
      };
      content.addEventListener('animationend', onAnimationEnd);

      // Fallback timeout (longer for drawer slide animations)
      setTimeout(() => {
        if (state.isAnimating) {
          state.isAnimating = false;
          if (root.dataset.state === 'closed') {
            portal.style.display = 'none';
          }
        }
      }, 550);

    },

    toggle(root, opener) {
      if (root.dataset.state === 'open') {
        this.close(root);
      } else {
        this.open(root, opener);
      }
    },

    // Start dragging
    startDrag(e, root, content) {
      const direction = content.dataset.direction || 'bottom';
      const isVertical = direction === 'top' || direction === 'bottom';

      // Get start position
      const clientY = e.touches ? e.touches[0].clientY : e.clientY;
      const clientX = e.touches ? e.touches[0].clientX : e.clientX;

      this.dragState = {
        isDragging: true,
        startY: clientY,
        startX: clientX,
        currentY: clientY,
        currentX: clientX,
        startTime: Date.now(),
        root,
        content,
        direction,
        isVertical,
      };

      // Disable transitions and animations during drag
      // The animation with 'forwards' overrides inline transforms, so we must disable it
      content.style.transition = 'none';
      content.style.animation = 'none';
    },

    // Handle drag move
    moveDrag(e) {
      if (!this.dragState.isDragging) return;

      const clientY = e.touches ? e.touches[0].clientY : e.clientY;
      const clientX = e.touches ? e.touches[0].clientX : e.clientX;

      this.dragState.currentY = clientY;
      this.dragState.currentX = clientX;

      const { content, direction, isVertical, startY, startX } = this.dragState;

      let delta = isVertical ? clientY - startY : clientX - startX;

      // Only allow dragging in the close direction
      if (direction === 'bottom' && delta < 0) delta = 0;
      if (direction === 'top' && delta > 0) delta = 0;
      if (direction === 'right' && delta < 0) delta = 0;
      if (direction === 'left' && delta > 0) delta = 0;

      // Apply transform
      if (isVertical) {
        content.style.transform = `translateY(${delta}px)`;
      } else {
        content.style.transform = `translateX(${delta}px)`;
      }

      // Update overlay opacity based on drag distance
      const overlay = this.dragState.root.querySelector(this.selectors.overlay);
      if (overlay) {
        const contentSize = isVertical ? content.offsetHeight : content.offsetWidth;
        const progress = Math.abs(delta) / contentSize;
        overlay.style.opacity = 1 - progress;
      }
    },

    // End dragging
    endDrag(e) {
      if (!this.dragState.isDragging) return;

      const { root, content, direction, isVertical, startY, startX, currentY, currentX, startTime } = this.dragState;

      this.dragState.isDragging = false;

      const delta = isVertical ? currentY - startY : currentX - startX;
      const absDelta = Math.abs(delta);
      const contentSize = isVertical ? content.offsetHeight : content.offsetWidth;
      const progress = absDelta / contentSize;

      // Calculate velocity
      const elapsed = Date.now() - startTime;
      const velocity = (absDelta / elapsed) * 1000; // pixels per second

      // Determine if we should close
      const shouldClose = progress > this.closeThreshold || velocity > this.velocityThreshold;

      // Check direction is correct for closing
      const isCorrectDirection =
        (direction === 'bottom' && delta > 0) ||
        (direction === 'top' && delta < 0) ||
        (direction === 'right' && delta > 0) ||
        (direction === 'left' && delta < 0);

      const overlay = root.querySelector(this.selectors.overlay);

      if (shouldClose && isCorrectDirection) {
        // Close from drag - use transition instead of animation to avoid snap-back
        // Keep animation disabled, use transition to slide from current position to closed
        content.style.transition = 'transform 300ms cubic-bezier(0.32, 0.72, 0, 1)';

        // Animate overlay opacity to 0 from current position (don't reset it first)
        if (overlay) {
          overlay.style.transition = 'opacity 300ms cubic-bezier(0.32, 0.72, 0, 1)';
          overlay.style.opacity = '0';
        }

        // Set the final closed position
        const closedTransform = isVertical
          ? `translateY(${direction === 'bottom' ? '100%' : '-100%'})`
          : `translateX(${direction === 'right' ? '100%' : '-100%'})`;
        content.style.transform = closedTransform;

        // Update state after transition
        const onTransitionEnd = () => {
          clearTimeout(fallback);
          content.removeEventListener('transitionend', onTransitionEnd);
          content.style.transition = '';
          content.style.animation = '';
          content.style.transform = '';
          if (overlay) {
            overlay.style.transition = '';
            overlay.style.opacity = '';
          }
          this.closeInternal(root);
        };
        content.addEventListener('transitionend', onTransitionEnd);

        // Finish once even if the browser skips the transition event.
        const fallback = setTimeout(onTransitionEnd, 350);
      } else {
        // Snap back to open position
        content.style.transition = 'transform 300ms cubic-bezier(0.32, 0.72, 0, 1)';
        content.style.transform = '';

        // Animate overlay back to full opacity
        if (overlay) {
          overlay.style.transition = 'opacity 300ms cubic-bezier(0.32, 0.72, 0, 1)';
          overlay.style.opacity = '';
        }

        // Re-enable animation after snap back
        const onTransitionEnd = () => {
          content.removeEventListener('transitionend', onTransitionEnd);
          content.style.transition = '';
          content.style.animation = '';
          if (overlay) {
            overlay.style.transition = '';
          }
        };
        content.addEventListener('transitionend', onTransitionEnd);

        setTimeout(() => {
          content.removeEventListener('transitionend', onTransitionEnd);
          content.style.transition = '';
          content.style.animation = '';
          if (overlay) {
            overlay.style.transition = '';
          }
        }, 350);
      }
    },

    // Internal close without animation (used after drag close)
    closeInternal(root) {
      const { portal, content, overlay, triggers } = wireModalContract(root, DRAWER_CONTRACT);

      if (!portal || !content) return;
      restoreModalFocus(root, triggers);

      root.dataset.state = 'closed';
      root.style.setProperty('--proa-overlay-display', 'none');
      portal.dataset.state = 'closed';
      content.dataset.state = 'closed';
      content.setAttribute('aria-hidden', 'true');
      if (overlay) overlay.dataset.state = 'closed';
      setModalExpanded(triggers, false);
      portal.style.display = 'none';
      syncModalScrollLock();

    },

    // Initialize drag handlers
    initDrag() {
      // Mouse events
      document.addEventListener('mousedown', (e) => {
        const handle = e.target.closest(this.selectors.handle);
        if (!handle) return;

        const content = handle.closest(this.selectors.content);
        const root = handle.closest(this.selectors.root);
        if (!content || !root || root.dataset.state !== 'open') return;

        e.preventDefault();
        this.startDrag(e, root, content);
      });

      document.addEventListener('mousemove', (e) => {
        if (this.dragState.isDragging) {
          e.preventDefault();
          this.moveDrag(e);
        }
      });

      document.addEventListener('mouseup', (e) => {
        if (this.dragState.isDragging) {
          this.endDrag(e);
        }
      });

      // Touch events
      document.addEventListener('touchstart', (e) => {
        const handle = e.target.closest(this.selectors.handle);
        if (!handle) return;

        const content = handle.closest(this.selectors.content);
        const root = handle.closest(this.selectors.root);
        if (!content || !root || root.dataset.state !== 'open') return;

        this.startDrag(e, root, content);
      }, { passive: true });

      document.addEventListener('touchmove', (e) => {
        if (this.dragState.isDragging) {
          this.moveDrag(e);
        }
      }, { passive: true });

      document.addEventListener('touchend', (e) => {
        if (this.dragState.isDragging) {
          this.endDrag(e);
        }
      });
    },

    // Handle focus trap
    handleTab(root, e) {
      const content = root.querySelector(this.selectors.content);
      if (!content) return;

      const focusable = content.querySelectorAll(
        'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'
      );
      if (focusable.length === 0) return;

      const first = focusable[0];
      const last = focusable[focusable.length - 1];

      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    },

    handleClick(target, e) {
      // Don't handle clicks if we're dragging
      if (this.dragState.isDragging) return false;

      // Trigger click
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        const root = trigger.closest(this.selectors.root);
        if (root) this.toggle(root, trigger);
        return true;
      }

      // Close button click
      const closeBtn = target.closest(this.selectors.close);
      if (closeBtn) {
        const root = closeBtn.closest(this.selectors.root);
        if (root) this.close(root);
        return true;
      }

      // Overlay click (only direct clicks)
      const overlay = target.closest(this.selectors.overlay);
      if (overlay && e.target === overlay) {
        const root = overlay.closest(this.selectors.root);
        if (root) this.close(root);
        return true;
      }

      return false;
    },

    handleKeydown(e) {
      // Escape to close
      if (e.key === 'Escape') {
        const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
        if (openRoot) {
          const state = getState(openRoot, { isAnimating: false });
          if (!state.isAnimating) {
            this.close(openRoot);
            return true;
          }
        }
      }

      // Tab for focus trap
      if (e.key === 'Tab') {
        const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
        if (openRoot) {
          this.handleTab(openRoot, e);
          return true;
        }
      }

      return false;
    }
  };

  // Initialize drawer drag functionality
  Drawer.initDrag();
  initializeOnReady(() => Drawer.init());

  // ============================================================
  // AVATAR COMPONENT
  // ============================================================
  const Avatar = {
    selectors: {
      root: '[data-avatar]',
      image: '[data-avatar-image]',
      fallback: '[data-avatar-fallback]',
    },

    // Initialize all avatars on page load
    init() {
      document.querySelectorAll(this.selectors.root).forEach(avatar => {
        this.initAvatar(avatar);
      });
    },

    initAvatar(avatar) {
      // Idempotency guard: this attaches load/error listeners to the image, and
      // the bootstrap below re-runs on every Turbo navigation. Without this a
      // morph refresh would stack duplicate listeners on the same element.
      if (avatar._avatarInit) return;
      avatar._avatarInit = true;

      const image = avatar.querySelector(this.selectors.image);
      const fallback = avatar.querySelector(this.selectors.fallback);

      if (!fallback) return;

      // If no image, show fallback immediately
      if (!image) {
        fallback.style.display = '';
        return;
      }

      // Hide fallback initially (image will show)
      fallback.style.display = 'none';

      // Handle image load error - show fallback
      image.addEventListener('error', () => {
        image.style.display = 'none';
        fallback.style.display = '';
      });

      // Handle successful load - ensure image is shown
      image.addEventListener('load', () => {
        image.style.display = '';
        fallback.style.display = 'none';
      });

      // Check if image is already loaded or errored (cached images)
      if (image.complete) {
        if (image.naturalWidth === 0) {
          // Image failed to load
          image.style.display = 'none';
          fallback.style.display = '';
        } else {
          // Image loaded successfully
          fallback.style.display = 'none';
        }
      }
    },
  };

  // Initialize avatars on DOM ready. /proa.js is a <head> script and Turbo
  // never re-evaluates it, nor does DOMContentLoaded fire again, so bootstrap
  // on the Turbo lifecycle events too. Avatar.initAvatar is guarded above.
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => Avatar.init());
  } else {
    Avatar.init();
  }
  document.addEventListener('turbo:load', () => Avatar.init());
  document.addEventListener('proa:load', () => Avatar.init());
  document.addEventListener('turbo:render', () => Avatar.init());
  document.addEventListener('proa:render', () => Avatar.init());
  document.addEventListener('turbo:frame-load', () => Avatar.init());

  // ============================================================
  // DROPDOWN MENU COMPONENT
  // ============================================================
  const DropdownMenu = {
    selectors: {
      root: '[data-dropdown-root]',
      trigger: '[data-dropdown-trigger]',
      content: '[data-dropdown-content]',
      item: '[data-dropdown-item]',
      checkboxItem: '[data-dropdown-checkbox-item]',
      radioGroup: '[data-dropdown-radio-group]',
      radioItem: '[data-dropdown-radio-item]',
      subTrigger: '[data-dropdown-sub-trigger]',
      subContent: '[data-dropdown-sub-content]',
      sub: '[data-dropdown-sub]',
    },

    // Share Tooltip's cached nested-anchor behavior probe. Syntax alone is
    // insufficient when a parent top-layer menu has flipped at an edge.
    canUseCssAnchors() {
      // Dropdowns can acquire nested panels at any time. Require working
      // chained anchors for the whole menu tree.
      return Tooltip.canPositionChainedAnchors();
    },

    positionWithCssAnchors(owner, content, submenu = false) {
      if (!this.canUseCssAnchors()) return false;
      owner.dataset.positioning = 'css-anchor';
      content.dataset.positioning = 'css-anchor';
      content.dataset.side = submenu ? (content.dataset.side || 'right') : (owner.dataset.side || 'bottom');
      content.dataset.align = submenu ? 'start' : (owner.dataset.align || 'start');
      content.setAttribute('popover', 'manual');
      for (const property of ['position', 'inset', 'left', 'top', 'right', 'bottom', 'margin', 'visibility', 'z-index', 'translate', 'max-width', 'max-height', 'overflow']) {
        content.style.removeProperty(property);
      }
      if (!content.matches(':popover-open')) content.showPopover();
      return true;
    },

    hidePanel(content) {
      if (content.hasAttribute('popover') && content.matches(':popover-open')) content.hidePopover();
      content.style.display = 'none';
    },

    // Own each closing callback so a rapid reopen cannot hide a new panel.
    cancelClose(owner) {
      const state = getState(owner, {});
      if (state.closeCleanup) state.closeCleanup();
    },

    finishClose(owner, content, afterHide = () => {}) {
      this.cancelClose(owner);
      const state = getState(owner, {});
      let timer;
      const cleanup = () => {
        clearTimeout(timer);
        content.removeEventListener('animationend', finish);
        state.closeCleanup = null;
      };
      const finish = event => {
        if (event && event.target !== content) return;
        cleanup();
        if (owner.dataset.state === 'closed') {
          this.hidePanel(content);
          afterHide();
        }
      };
      state.closeCleanup = cleanup;
      const style = getComputedStyle(content);
      const times = value => value.split(',').map(t => parseFloat(t) * (t.trim().endsWith('ms') ? 1 : 1000));
      const durations = times(style.animationDuration), delays = times(style.animationDelay);
      const duration = style.animationName === 'none' ? 0 : Math.max(...durations.map((t, i) => t + delays[i % delays.length]));
      if (!duration) finish();
      else {
        content.addEventListener('animationend', finish);
        timer = setTimeout(finish, duration + 50);
      }
    },

    // Get the content element for a root (may be portalled to body)
    getContent(root) {
      return root._dropdownContent || root.querySelector(this.selectors.content);
    },

    // The trigger is a neutral wrapper element (usually wrapping a <button>),
    // so the focusable element is often a descendant rather than the trigger.
    getTriggerFocusTarget(trigger) {
      if (!trigger) return null;
      if (trigger.matches('button, a[href], [tabindex]')) return trigger;
      return trigger.querySelector(
        'button, a[href], input, select, textarea, [tabindex]:not([tabindex="-1"])'
      ) || trigger;
    },

    // Keep aria-expanded/aria-haspopup in sync on both the trigger wrapper and
    // the interactive element a screen reader actually lands on.
    setExpanded(trigger, expanded) {
      if (!trigger) return;
      const value = expanded ? 'true' : 'false';
      trigger.setAttribute('aria-expanded', value);
      const focusTarget = this.getTriggerFocusTarget(trigger);
      if (focusTarget && focusTarget !== trigger) {
        focusTarget.setAttribute('aria-expanded', value);
        focusTarget.setAttribute('aria-haspopup', 'menu');
        const controls = trigger.getAttribute('aria-controls');
        if (controls) focusTarget.setAttribute('aria-controls', controls);
      }
    },

    wireRoot(root) {
      const id = ensureContractId(root, 'data-dropdown-id', 'dropdown');
      const trigger = findOwnedPart(root, this.selectors.root, this.selectors.trigger);
      const content = this.getContent(root);

      if (trigger && !trigger.id) trigger.id = `${id}--trigger-wrapper`;
      const focusTarget = this.getTriggerFocusTarget(trigger);
      if (focusTarget && !focusTarget.id) focusTarget.id = `${id}--trigger`;
      if (content && !content.id) content.id = `${id}--content`;

      if (trigger && content) {
        trigger.setAttribute('aria-controls', content.id);
        if (focusTarget) {
          focusTarget.setAttribute('aria-controls', content.id);
          focusTarget.setAttribute('aria-haspopup', 'menu');
        }
      }
      if (content && focusTarget) {
        content.setAttribute('aria-labelledby', focusTarget.id);
      }

      return { trigger, content };
    },

    syncSubContracts(root, rootId) {
      const container = this.getContent(root) || root;
      const subs = container.querySelectorAll(this.selectors.sub);
      subs.forEach((sub, index) => {
        const trigger = findOwnedPart(sub, this.selectors.sub, this.selectors.subTrigger);
        const content = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
        const id = `${rootId}--sub-${index + 1}`;
        const open = sub.dataset.state === 'open';
        const state = open ? 'open' : 'closed';

        if (trigger && !trigger.id) trigger.id = `${id}--trigger`;
        if (content && !content.id) content.id = `${id}--content`;
        if (trigger && content) {
          trigger.setAttribute('aria-controls', content.id);
          trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
          trigger.dataset.state = state;
          sub.style.setProperty('--proa-dropdown-sub-display', open ? 'block' : 'none');
          content.setAttribute('aria-labelledby', trigger.id);
          content.dataset.state = state;
          content.style.display = open ? 'block' : 'none';
          content.setAttribute('aria-hidden', open ? 'false' : 'true');
        }
      });
    },

    initializeRoots() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        const { trigger, content } = this.wireRoot(root);
        if (!content) return;
        this.syncSubContracts(root, root.getAttribute('data-dropdown-id'));

        if (root.dataset.state === 'open') {
          this.open(root);
        } else {
          root.dataset.state = 'closed';
          root.style.setProperty('--proa-dropdown-display', 'none');
          content.dataset.state = 'closed';
          content.style.display = 'none';
          content.setAttribute('aria-hidden', 'true');
          this.setExpanded(trigger, false);
        }
      });
    },

    focusTrigger(trigger) {
      const focusTarget = this.getTriggerFocusTarget(trigger);
      if (focusTarget && typeof focusTarget.focus === 'function') focusTarget.focus();
    },

    // Triggers whose children are not focusable (e.g. plain text) would be
    // unreachable by keyboard now that the wrapper is not a <button>.
    enhanceTriggers() {
      document.querySelectorAll(this.selectors.trigger).forEach(trigger => {
        if (this.getTriggerFocusTarget(trigger) !== trigger) return;
        if (trigger.matches('button, a[href], [tabindex]')) return;
        trigger.setAttribute('tabindex', '0');
        if (!trigger.hasAttribute('role')) trigger.setAttribute('role', 'button');
      });
    },

    // Position content using fixed positioning relative to trigger
    position(root) {
      const content = this.getContent(root);
      const trigger = root.querySelector(this.selectors.trigger);
      if (!content || !trigger) return;
      if (this.positionWithCssAnchors(root, content)) return;
      root.dataset.positioning = 'javascript';
      content.dataset.positioning = 'javascript';
      content.style.position = 'fixed';
      content.style.inset = 'auto';
      content.style.margin = '0';
      content.style.translate = 'none';
      content.style.maxWidth = 'calc(100vw - 8px)';
      content.style.maxHeight = 'calc(100dvh - 8px)';
      content.style.overflow = 'auto';
      if (typeof content.showPopover === 'function') {
        content.setAttribute('popover', 'manual');
        if (!content.matches(':popover-open')) content.showPopover();
      }

      const preferredSide = root.dataset.side || 'bottom';
      const logicalAlign = root.dataset.align || 'start';
      const align = getComputedStyle(root).direction === 'rtl' && logicalAlign !== 'center'
        ? (logicalAlign === 'start' ? 'end' : 'start') : logicalAlign;
      const gap = 4;

      const triggerRect = trigger.getBoundingClientRect();
      const contentWidth = content.offsetWidth;
      const contentHeight = content.offsetHeight;
      const viewportHeight = window.innerHeight;
      const viewportWidth = window.innerWidth;

      // Determine actual side based on available space
      let actualSide = preferredSide;

      if (preferredSide === 'bottom') {
        const spaceBelow = viewportHeight - triggerRect.bottom;
        const spaceAbove = triggerRect.top;
        if (spaceBelow < contentHeight + gap && spaceAbove > spaceBelow) {
          actualSide = 'top';
        }
      } else if (preferredSide === 'top') {
        const spaceAbove = triggerRect.top;
        const spaceBelow = viewportHeight - triggerRect.bottom;
        if (spaceAbove < contentHeight + gap && spaceBelow > spaceAbove) {
          actualSide = 'bottom';
        }
      } else if (preferredSide === 'right') {
        const spaceRight = viewportWidth - triggerRect.right;
        const spaceLeft = triggerRect.left;
        if (spaceRight < contentWidth + gap && spaceLeft > spaceRight) {
          actualSide = 'left';
        }
      } else if (preferredSide === 'left') {
        const spaceLeft = triggerRect.left;
        const spaceRight = viewportWidth - triggerRect.right;
        if (spaceLeft < contentWidth + gap && spaceRight > spaceLeft) {
          actualSide = 'right';
        }
      }

      let top = 0;
      let left = 0;

      // Calculate position based on actual side (using viewport coordinates)
      switch (actualSide) {
        case 'top':
          top = triggerRect.top - contentHeight - gap;
          break;
        case 'bottom':
          top = triggerRect.bottom + gap;
          break;
        case 'left':
          left = triggerRect.left - contentWidth - gap;
          top = triggerRect.top;
          break;
        case 'right':
          left = triggerRect.right + gap;
          top = triggerRect.top;
          break;
      }

      // Calculate alignment for top/bottom
      if (actualSide === 'top' || actualSide === 'bottom') {
        switch (align) {
          case 'start':
            left = triggerRect.left;
            break;
          case 'center':
            left = triggerRect.left + (triggerRect.width - contentWidth) / 2;
            break;
          case 'end':
            left = triggerRect.right - contentWidth;
            break;
        }
      }

      // Calculate alignment for left/right
      if (actualSide === 'left' || actualSide === 'right') {
        switch (align) {
          case 'start':
            top = triggerRect.top;
            break;
          case 'center':
            top = triggerRect.top + (triggerRect.height - contentHeight) / 2;
            break;
          case 'end':
            top = triggerRect.bottom - contentHeight;
            break;
        }
      }

      // Clamp to viewport
      left = Math.max(4, Math.min(left, viewportWidth - contentWidth - 4));
      top = Math.max(4, Math.min(top, viewportHeight - contentHeight - 4));

      content.style.position = 'fixed';
      content.style.left = `${left}px`;
      content.style.top = `${top}px`;
      content.dataset.side = actualSide;

      // The content is portalled to <body> with fixed positioning, so once
      // the trigger scrolls fully out of view the clamped menu would float
      // over unrelated content. Hide it until the trigger is visible again.
      // This also restores the measurement-hiding applied by open().
      const detached =
        triggerRect.bottom < 0 ||
        triggerRect.top > viewportHeight ||
        triggerRect.right < 0 ||
        triggerRect.left > viewportWidth;
      content.style.visibility = detached ? 'hidden' : '';
    },

    // Position sub-content relative to sub-trigger
    positionSub(sub) {
      const trigger = findOwnedPart(sub, this.selectors.sub, this.selectors.subTrigger);
      const content = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
      if (!trigger || !content) return;

      if (this.positionWithCssAnchors(sub, content, true)) return;
      sub.dataset.positioning = 'javascript';
      content.dataset.positioning = 'javascript';
      const side = content.dataset.side || 'right';
      const rtl = getComputedStyle(sub).direction === 'rtl';
      const preferLeft = rtl ? side === 'right' : side === 'left';
      if (typeof content.showPopover === 'function') {
        content.setAttribute('popover', 'manual');
        content.style.display = 'block';
        content.style.position = 'fixed';
        content.style.inset = 'auto';
        content.style.margin = '0';
        content.style.maxWidth = 'calc(100vw - 8px)';
        content.style.maxHeight = 'calc(100dvh - 8px)';
        content.style.overflow = 'auto';
        if (!content.matches(':popover-open')) content.showPopover();
        const rect = trigger.getBoundingClientRect();
        const width = content.offsetWidth, height = content.offsetHeight;
        let left = preferLeft ? rect.left - width - 4 : rect.right + 4;
        if (left + width > window.innerWidth - 4) left = rect.left - width - 4;
        if (left < 4) left = rect.right + 4;
        content.style.left = `${Math.max(4, Math.min(left, window.innerWidth - width - 4))}px`;
        content.style.top = `${Math.max(4, Math.min(rect.top, window.innerHeight - height - 4))}px`;
      } else {
        content.style.position = 'absolute';
        content.style.left = `${preferLeft ? -content.offsetWidth - 4 : trigger.offsetWidth + 4}px`;
        content.style.top = '0px';
      }
    },

    // The portalled content uses fixed positioning, so it does not move with
    // the page. Re-anchor it to the trigger on every scroll (capture phase,
    // to catch nested scroll containers) and window resize while a menu is
    // open. Listeners are installed once and stay inert while no menu is open.
    trackedRoot: null,

    startTracking(root) {
      this.trackedRoot = root;
      if (this.onReposition) return;
      // Reposition synchronously: scroll events already fire at most once
      // per frame, so deferring to requestAnimationFrame would only make the
      // menu visibly trail the page by a frame.
      this.onReposition = () => {
        const tracked = this.trackedRoot;
        if (tracked && tracked.dataset.state === 'open') {
          this.position(tracked);
          this.getContent(tracked)?.querySelectorAll(`${this.selectors.sub}[data-state="open"]`).forEach(sub => this.positionSub(sub));
        }
      };
      window.addEventListener('scroll', this.onReposition, true);
      window.addEventListener('resize', this.onReposition);
    },

    stopTracking(root) {
      if (this.trackedRoot === root) this.trackedRoot = null;
    },

    // Close all other open dropdowns
    closeOthers(exceptRoot) {
      document.querySelectorAll(`${this.selectors.root}[data-state="open"]`).forEach(openRoot => {
        if (openRoot !== exceptRoot) {
          this.close(openRoot);
        }
      });
    },

    open(root) {
      this.cancelClose(root);

      const { content, trigger } = this.wireRoot(root);
      if (!content) return;

      // Close any other open dropdowns first
      this.closeOthers(root);

      // Portal content to body to escape overflow:hidden containers. If a
      // previous close has not restored it yet, keep the original anchor.
      if (typeof content.showPopover !== 'function' && !content._originalParent) {
        content._originalParent = content.parentElement;
        content._originalNextSibling = content.nextSibling;
        content._originalDirection = content.style.direction;
        content.style.direction = getComputedStyle(content).direction;
      }
      root._dropdownContent = content;
      if (content._originalParent) document.body.appendChild(content);

      root.dataset.state = 'open';
      root.style.setProperty('--proa-dropdown-display', 'block');
      content.style.position = 'fixed';
      content.style.left = '0px';
      content.style.top = '0px';
      content.style.visibility = 'hidden';
      content.style.display = 'block';
      content.style.zIndex = '50';
      content.dataset.state = 'open';
      content.setAttribute('aria-hidden', 'false');
      this.setExpanded(trigger, true);
      this.syncSubContracts(root, root.getAttribute('data-dropdown-id'));

      // Position after display (uses fixed positioning). position() clears
      // the measurement-hiding visibility once the menu is anchored.
      this.position(root);
      this.startTracking(root);
    },

    close(root, restoreFocus = true) {
      if (root.dataset.state !== 'open') return;

      const { content, trigger } = this.wireRoot(root);
      if (!content) return;
      this.stopTracking(root);
      if (restoreFocus) this.focusTrigger(trigger);

      // Close all submenus first
      this.closeAllSubs(root);

      root.dataset.state = 'closed';
      root.style.setProperty('--proa-dropdown-display', 'none');
      content.dataset.state = 'closed';
      content.setAttribute('aria-hidden', 'true');
      this.setExpanded(trigger, false);

      const restorePortal = () => {
        content.querySelectorAll(this.selectors.sub).forEach(sub => {
          this.cancelClose(sub);
          const panel = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
          if (panel) this.hidePanel(panel);
        });
        // Move content back to original DOM position
        if (content._originalParent) {
          if (content._originalNextSibling && content._originalNextSibling.parentElement === content._originalParent) {
            content._originalParent.insertBefore(content, content._originalNextSibling);
          } else {
            content._originalParent.appendChild(content);
          }
          content.style.position = 'absolute';
          content.style.left = '';
          content.style.top = '';
          content.style.visibility = '';
          content.style.zIndex = '';
          delete content._originalParent;
          delete content._originalNextSibling;
          content.style.direction = content._originalDirection;
          delete content._originalDirection;
        }
        delete root._dropdownContent;
      };

      this.finishClose(root, content, restorePortal);
    },

    toggle(root) {
      if (root.dataset.state === 'open') {
        this.close(root);
      } else {
        this.open(root);
      }
    },

    clearSubHoverTimers(sub) {
      const state = getState(sub);
      clearTimeout(state.hoverOpenTimer);
      clearTimeout(state.hoverCloseTimer);
      state.hoverOpenTimer = null;
      state.hoverCloseTimer = null;
    },

    keepSubAncestorsOpen(sub) {
      while (sub) {
        const state = getState(sub);
        clearTimeout(state.hoverCloseTimer);
        state.hoverCloseTimer = null;
        sub = sub.parentElement?.closest(this.selectors.sub);
      }
    },

    // Submenu handling
    openSub(sub) {
      const root = sub.closest(this.selectors.root) || this.trackedRoot;
      const parentSub = sub.parentElement?.closest(this.selectors.sub);
      if (root?.dataset.state !== 'open' || (parentSub && parentSub.dataset.state !== 'open')) return;
      this.clearSubHoverTimers(sub);
      this.keepSubAncestorsOpen(sub);
      const content = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
      const trigger = findOwnedPart(sub, this.selectors.sub, this.selectors.subTrigger);
      if (!content || trigger?.hasAttribute('data-disabled')) return;

      // Click, hover and keyboard opening share sibling ownership. An already
      // open trigger stays open when clicked after hover has disclosed it.
      const panels = `${this.selectors.content}, ${this.selectors.subContent}`;
      const container = sub.parentElement?.closest(panels);
      container?.querySelectorAll(`${this.selectors.sub}[data-state="open"]`).forEach(sibling => {
        if (sibling !== sub && sibling.parentElement?.closest(panels) === container) this.closeSub(sibling);
      });
      if (sub.dataset.state === 'open') return;
      this.cancelClose(sub);
      sub.dataset.state = 'open';
      sub.style.setProperty('--proa-dropdown-sub-display', 'block');
      content.style.display = 'block';
      content.dataset.state = 'open';
      content.setAttribute('aria-hidden', 'false');
      if (trigger) {
        trigger.dataset.state = 'open';
        trigger.setAttribute('aria-expanded', 'true');
      }

      this.positionSub(sub);
    },

    closeSub(sub) {
      this.clearSubHoverTimers(sub);
      const content = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
      const trigger = findOwnedPart(sub, this.selectors.sub, this.selectors.subTrigger);
      if (!content) return;

      content.querySelectorAll(this.selectors.sub).forEach(child => this.closeSub(child));
      if (sub.dataset.state !== 'open') return;
      sub.dataset.state = 'closed';
      sub.style.setProperty('--proa-dropdown-sub-display', 'none');
      content.dataset.state = 'closed';
      if (trigger) {
        trigger.dataset.state = 'closed';
        trigger.setAttribute('aria-expanded', 'false');
      }

      content.setAttribute('aria-hidden', 'true');
      this.finishClose(sub, content);
    },

    closeAllSubs(root) {
      // Content may be portalled to body, so search within content element
      const content = this.getContent(root);
      const container = content || root;
      const subs = container.querySelectorAll(this.selectors.sub);
      subs.forEach(sub => this.closeSub(sub));
    },

    // Checkbox item toggle
    toggleCheckbox(item) {
      if (item.hasAttribute('data-disabled')) return;

      const checked = item.dataset.checked === 'true';
      item.dataset.checked = checked ? 'false' : 'true';
      item.setAttribute('aria-checked', !checked);

      // Dispatch change event
      item.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { checked: !checked }
      }));
    },

    // Radio item selection
    selectRadio(item) {
      if (item.hasAttribute('data-disabled')) return;

      const group = item.closest(this.selectors.radioGroup);
      if (!group) return;

      // Deselect all items in group
      const items = group.querySelectorAll(this.selectors.radioItem);
      items.forEach(i => {
        i.dataset.checked = 'false';
        i.setAttribute('aria-checked', 'false');
      });

      // Select this item
      item.dataset.checked = 'true';
      item.setAttribute('aria-checked', 'true');

      // Update group value
      const value = item.dataset.value;
      if (value) {
        group.dataset.value = value;
      }

      // Dispatch change event
      group.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { value }
      }));
    },

    // Get all focusable items in a content container
    getFocusableItems(container) {
      return Array.from(container.querySelectorAll(
        `${this.selectors.item}:not([data-disabled]), ` +
        `${this.selectors.checkboxItem}:not([data-disabled]), ` +
        `${this.selectors.radioItem}:not([data-disabled]), ` +
        `${this.selectors.subTrigger}:not([data-disabled])`
      )).filter(item => item.closest(`${this.selectors.content}, ${this.selectors.subContent}`) === container);
    },

    handleClick(target, e) {
      // Trigger click
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        const root = trigger.closest(this.selectors.root);
        if (root) {
          this.toggle(root);
          return true;
        }
      }

      // Regular item click (content may be portalled to body)
      const item = target.closest(this.selectors.item);
      if (item) {
        if (!item.hasAttribute('data-disabled')) {
          // Find root - may not be an ancestor if content is portalled
          const root = item.closest(this.selectors.root)
            || document.querySelector(`${this.selectors.root}[data-state="open"]`);
          if (root) {
            this.close(root);
          }
        }
        return true;
      }

      // Checkbox item click
      const checkboxItem = target.closest(this.selectors.checkboxItem);
      if (checkboxItem) {
        this.toggleCheckbox(checkboxItem);
        // Don't close menu on checkbox click
        return true;
      }

      // Radio item click
      const radioItem = target.closest(this.selectors.radioItem);
      if (radioItem) {
        this.selectRadio(radioItem);
        // Don't close menu on radio click
        return true;
      }

      // Opening is idempotent: a mouse click often follows hover opening.
      const subTrigger = target.closest(this.selectors.subTrigger);
      if (subTrigger) {
        const sub = subTrigger.closest(this.selectors.sub);
        if (sub && !subTrigger.hasAttribute('data-disabled')) this.openSub(sub);
        return true;
      }

      // Click outside to close
      const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
      if (openRoot) {
        const content = this.getContent(openRoot);
        const trigger = openRoot.querySelector(this.selectors.trigger);
        if (content && !content.contains(target) && trigger && !trigger.contains(target)) {
          this.close(openRoot, false);
        }
      }

      return false;
    },

    // Initialize hover behavior for submenus (following Radix patterns)
    init() {
      const self = this;

      // Keep non-focusable triggers keyboard reachable, on first paint and
      // after every (Turbo) navigation.
      const enhance = () => {
        self.enhanceTriggers();
        self.initializeRoots();
      };
      if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', enhance);
      } else {
        enhance();
      }
      document.addEventListener('turbo:load', enhance);
      document.addEventListener('proa:load', enhance);
      document.addEventListener('turbo:render', enhance);
      document.addEventListener('proa:render', enhance);
      document.addEventListener('turbo:frame-load', enhance);

      const onPointerMove = e => {
        if (e.pointerType !== 'mouse') return;
        const target = e.target;
        if (!target?.closest) return;
        self.keepSubAncestorsOpen(target.closest(self.selectors.sub));

        const trigger = target.closest(self.selectors.subTrigger);
        if (!trigger || trigger.hasAttribute('data-disabled')) return;
        const sub = trigger.closest(self.selectors.sub);
        if (!sub || sub.dataset.state === 'open') return;
        const state = getState(sub);
        if (state.hoverOpenTimer) return;
        state.hoverOpenTimer = setTimeout(() => {
          state.hoverOpenTimer = null;
          if (sub.isConnected) self.openSub(sub);
        }, 100);
      };
      document.addEventListener('pointerover', onPointerMove);
      document.addEventListener('pointermove', onPointerMove);

      // Each submenu owns one close timer, including its top-layer descendants.
      // Multiple leave events cannot leave uncancellable timers behind. Allow
      // time to cross the gap or move diagonally into a nested menu.
      document.addEventListener('pointerout', e => {
        if (e.pointerType !== 'mouse' || !e.target?.closest) return;
        let sub = e.target.closest(self.selectors.sub);
        while (sub) {
          if (e.relatedTarget && sub.contains(e.relatedTarget)) break;
          self.clearSubHoverTimers(sub);
          if (sub.dataset.state === 'open') {
            const owner = sub;
            const state = getState(owner);
            state.hoverCloseTimer = setTimeout(() => {
              state.hoverCloseTimer = null;
              if (owner.isConnected && !owner.matches(':hover')) self.closeSub(owner);
            }, 300);
          }
          sub = sub.parentElement?.closest(self.selectors.sub);
        }
      });
    },

    handleKeydown(e) {
      // Keyboard activation on the trigger itself.
      const triggerEl = e.target && e.target.closest
        ? e.target.closest(this.selectors.trigger)
        : null;
      if (triggerEl) {
        const triggerRoot = triggerEl.closest(this.selectors.root);
        if (triggerRoot) {
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault();
            if (triggerRoot.dataset.state !== 'open') this.open(triggerRoot);
            const openContent = this.getContent(triggerRoot);
            if (openContent) {
              const items = this.getFocusableItems(openContent);
              if (items.length > 0) {
                (e.key === 'ArrowDown' ? items[0] : items[items.length - 1]).focus();
              }
            }
            return true;
          }
          // Enter/Space only when the wrapper itself has focus. When it wraps a
          // real button the browser already synthesises a click, and handling
          // the key here too would toggle twice.
          if ((e.key === 'Enter' || e.key === ' ') && e.target === triggerEl) {
            e.preventDefault();
            this.toggle(triggerRoot);
            return true;
          }
          if (e.key === 'Escape' && triggerRoot.dataset.state === 'open') {
            e.preventDefault();
            this.close(triggerRoot);
            return true;
          }
        }
      }

      const openRoot = document.querySelector(`${this.selectors.root}[data-state="open"]`);
      if (!openRoot) return false;

      // Content is portalled to <body> while open, so it is not a descendant
      // of the root any more - getContent() handles both cases.
      const content = this.getContent(openRoot);
      if (!content || !content.contains(e.target)) return false;

      // Check if we're in a submenu
      const activeElement = document.activeElement;
      let currentContainer = content;
      const activePanel = activeElement?.closest(this.selectors.subContent);
      const openSub = activePanel?.closest(`${this.selectors.sub}[data-state="open"]`);
      if (openSub) currentContainer = activePanel;

      const items = this.getFocusableItems(currentContainer);
      const currentIndex = items.indexOf(activeElement);

      switch (e.key) {
        case 'Escape':
          e.preventDefault();
          // If in submenu, close submenu; otherwise close menu
          if (openSub) {
            this.closeSub(openSub);
            const subTrigger = openSub.querySelector(this.selectors.subTrigger);
            if (subTrigger) subTrigger.focus();
          } else {
            this.close(openRoot);
          }
          return true;

        case 'ArrowDown':
          e.preventDefault();
          if (items.length > 0) {
            const nextIndex = currentIndex < 0 ? 0 : (currentIndex + 1) % items.length;
            items[nextIndex]?.focus();
          }
          return true;

        case 'ArrowUp':
          e.preventDefault();
          if (items.length > 0) {
            const prevIndex = currentIndex < 0 ? items.length - 1 : (currentIndex - 1 + items.length) % items.length;
            items[prevIndex]?.focus();
          }
          return true;

        case 'ArrowRight':
          // Open submenu if on sub-trigger
          const subTrigger = activeElement?.closest(this.selectors.subTrigger);
          if (subTrigger) {
            e.preventDefault();
            const sub = subTrigger.closest(this.selectors.sub);
            if (sub) {
              this.openSub(sub);
              const subContent = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
              if (subContent) {
                const subItems = this.getFocusableItems(subContent);
                if (subItems.length > 0) subItems[0].focus();
              }
            }
            return true;
          }
          break;

        case 'ArrowLeft':
          // Close submenu and focus trigger
          if (openSub) {
            e.preventDefault();
            this.closeSub(openSub);
            const trigger = openSub.querySelector(this.selectors.subTrigger);
            if (trigger) trigger.focus();
            return true;
          }
          break;

        case 'Enter':
        case ' ':
          if (activeElement) {
            e.preventDefault();
            // Handle checkbox
            if (activeElement.matches(this.selectors.checkboxItem)) {
              this.toggleCheckbox(activeElement);
              return true;
            }
            // Handle radio
            if (activeElement.matches(this.selectors.radioItem)) {
              this.selectRadio(activeElement);
              return true;
            }
            // Handle sub-trigger
            if (activeElement.matches(this.selectors.subTrigger)) {
              const sub = activeElement.closest(this.selectors.sub);
              if (sub) {
                this.openSub(sub);
                const subContent = findOwnedPart(sub, this.selectors.sub, this.selectors.subContent);
                if (subContent) {
                  const subItems = this.getFocusableItems(subContent);
                  if (subItems.length > 0) subItems[0].focus();
                }
              }
              return true;
            }
            // Handle regular item
            if (activeElement.matches(this.selectors.item)) {
              activeElement.click();
              this.close(openRoot);
              return true;
            }
          }
          break;

        case 'Home':
          e.preventDefault();
          if (items.length > 0) items[0]?.focus();
          return true;

        case 'End':
          e.preventDefault();
          if (items.length > 0) items[items.length - 1]?.focus();
          return true;
      }

      return false;
    }
  };

  // Initialize dropdown menu hover handlers
  DropdownMenu.init();

  // ============================================================
  // MENUBAR COMPONENT
  // ============================================================
  const Menubar = {
    selectors: {
      root: '[data-menubar-root]',
      menu: '[data-menubar-menu]',
      trigger: '[data-menubar-trigger]',
      content: '[data-menubar-content]',
      item: '[data-menubar-item]',
      checkboxItem: '[data-menubar-checkbox-item]',
      radioGroup: '[data-menubar-radio-group]',
      radioItem: '[data-menubar-radio-item]',
      subTrigger: '[data-menubar-sub-trigger]',
      subContent: '[data-menubar-sub-content]',
      sub: '[data-menubar-sub]',
    },

    // Geometry is CSS-owned where scoped anchors and top-layer panels are
    // available. Keep the existing positioning path for older browsers.
    supportsCssAnchors: typeof CSS !== 'undefined' &&
      CSS.supports('anchor-name', '--proa-menubar-trigger') &&
      CSS.supports('anchor-scope', '--proa-menubar-trigger') &&
      CSS.supports('top', 'anchor(bottom)') &&
      CSS.supports('position-try-fallbacks', 'flip-inline') &&
      typeof HTMLElement.prototype.showPopover === 'function',

    // Syntax support alone is insufficient for chained position fallbacks in
    // some engines. Probe once, off the interaction geometry path, without UA
    // sniffing. The fixture is invisible, inert to input, and removed immediately.
    chainedAnchorsSupported: null,

    canPositionWithCssAnchors() {
      if (!this.supportsCssAnchors) return false;
      if (this.chainedAnchorsSupported !== null) return this.chainedAnchorsSupported;
      const fixture = document.createElement('div');
      fixture.setAttribute('aria-hidden', 'true');
      fixture.style.cssText = 'position:fixed;left:0;top:calc(100vh - 20px);width:40px;height:10px;visibility:hidden;pointer-events:none;anchor-name:--proa-menubar-probe-parent';
      const parent = document.createElement('div');
      parent.setAttribute('popover', 'manual');
      parent.style.cssText = 'position:fixed;position-anchor:--proa-menubar-probe-parent;inset:auto;top:anchor(bottom);left:anchor(left);width:200px;height:200px;margin:0;padding:0;border:0;position-try-fallbacks:flip-block';
      const trigger = document.createElement('div');
      trigger.style.cssText = 'margin-top:20px;width:40px;height:10px;anchor-name:--proa-menubar-probe-child';
      const child = document.createElement('div');
      child.setAttribute('popover', 'manual');
      child.style.cssText = 'position:fixed;position-anchor:--proa-menubar-probe-child;inset:auto;top:anchor(top);left:anchor(right);width:100px;height:100px;margin:0;padding:0;border:0;position-try-fallbacks:flip-inline,flip-block';
      fixture.append(parent);
      parent.append(trigger, child);
      document.body.append(fixture);
      try {
        parent.showPopover();
        child.showPopover();
        this.chainedAnchorsSupported = Math.abs(child.getBoundingClientRect().top - trigger.getBoundingClientRect().top) < 1;
      } finally {
        fixture.remove();
      }
      return this.chainedAnchorsSupported;
    },

    // Track which menu is open
    openMenu: null,

    positionWithCssAnchors(owner, content) {
      if (!this.canPositionWithCssAnchors()) return false;
      owner.dataset.positioning = 'css-anchor';
      content.dataset.positioning = 'css-anchor';
      // Manual popovers provide a top layer without taking over menu state,
      // keyboard handling, focus or dismissal from the Menubar controller.
      content.setAttribute('popover', 'manual');
      for (const property of ['position', 'top', 'left']) {
        content.style.removeProperty(property);
      }
      if (content.isConnected && !content.matches(':popover-open')) content.showPopover();
      return true;
    },

    hidePanel(content) {
      if (content.hasAttribute('popover') && content.matches(':popover-open')) content.hidePopover();
      content.style.display = 'none';
    },

    wire(menu) {
      const trigger = findOwnedDescendant(menu, this.selectors.menu, this.selectors.trigger);
      const content = findOwnedDescendant(menu, this.selectors.menu, this.selectors.content);
      const id = ensureContractId(menu, 'data-menubar-id', 'menubar');

      if (trigger && !trigger.id) trigger.id = `${id}--trigger`;
      if (content && !content.id) content.id = `${id}--content`;
      if (trigger && content) {
        trigger.setAttribute('aria-controls', content.id);
        content.setAttribute('aria-labelledby', trigger.id);
      }

      return { trigger, content };
    },

    sync(menu, open, hideClosed = true) {
      const { trigger, content } = this.wire(menu);
      const state = open ? 'open' : 'closed';

      menu.dataset.state = state;
      menu.style.setProperty('--proa-menubar-display', open ? 'block' : 'none');
      if (trigger) {
        trigger.dataset.state = state;
        trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
      }
      if (content) {
        content.dataset.state = state;
        content.setAttribute('aria-hidden', open ? 'false' : 'true');
        if (open) content.style.display = 'block';
        else if (hideClosed) this.hidePanel(content);
      }

      return { trigger, content };
    },

    wireSub(sub) {
      const trigger = findOwnedDescendant(sub, this.selectors.sub, this.selectors.subTrigger);
      const content = findOwnedDescendant(sub, this.selectors.sub, this.selectors.subContent);
      const id = ensureContractId(sub, 'data-menubar-sub-id', 'menubar-sub');

      if (trigger && !trigger.id) trigger.id = `${id}--trigger`;
      if (content && !content.id) content.id = `${id}--content`;
      if (trigger && content) {
        trigger.setAttribute('aria-controls', content.id);
        content.setAttribute('aria-labelledby', trigger.id);
      }

      return { trigger, content };
    },

    syncSub(sub, open, hideClosed = true) {
      const { trigger, content } = this.wireSub(sub);
      const state = open ? 'open' : 'closed';

      sub.dataset.state = state;
      sub.style.setProperty('--proa-menubar-sub-display', open ? 'block' : 'none');
      if (trigger) {
        trigger.dataset.state = state;
        trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
      }
      if (content) {
        content.dataset.state = state;
        content.setAttribute('aria-hidden', open ? 'false' : 'true');
        if (open) content.style.display = 'block';
        else if (hideClosed) this.hidePanel(content);
      }

      return { trigger, content };
    },

    initContracts() {
      if (this.openMenu && !document.contains(this.openMenu)) this.openMenu = null;
      document.querySelectorAll(this.selectors.root).forEach(root => {
        const menus = Array.from(root.querySelectorAll(this.selectors.menu))
          .filter(menu => menu.closest(this.selectors.root) === root);
        menus.forEach(menu => {
          const open = menu.dataset.state === 'open';
          this.sync(menu, open);
          if (open) {
            if (this.openMenu && this.openMenu !== menu) this.sync(this.openMenu, false);
            this.openMenu = menu;
            this.position(menu);
          }

          menu.querySelectorAll(this.selectors.sub).forEach(sub => {
            if (sub.closest(this.selectors.menu) !== menu) return;
            const subOpen = sub.dataset.state === 'open';
            this.syncSub(sub, subOpen);
            if (subOpen) this.positionSub(sub);
          });
        });
      });
    },

    // Position content below the trigger
    position(menu) {
      const content = findOwnedDescendant(menu, this.selectors.menu, this.selectors.content);
      if (!content) return;
      content.dataset.side = 'bottom';
      if (this.positionWithCssAnchors(menu, content)) return;
      content.dataset.positioning = 'javascript';

      const gap = 4;
      content.style.position = 'absolute';
      content.style.top = `calc(100% + ${gap}px)`;
      content.style.left = '0';
      content.dataset.side = 'bottom';
    },

    // Position sub-content relative to sub-trigger (matches DropdownMenu implementation)
    positionSub(sub) {
      const trigger = findOwnedDescendant(sub, this.selectors.sub, this.selectors.subTrigger);
      const content = findOwnedDescendant(sub, this.selectors.sub, this.selectors.subContent);
      if (!trigger || !content) return;
      if (this.positionWithCssAnchors(sub, content)) return;
      content.dataset.positioning = 'javascript';

      const side = content.dataset.side || 'right';
      const gap = 4;

      let top = 0;
      let left = 0;

      switch (side) {
        case 'right':
          left = trigger.offsetWidth + gap;
          top = 0;
          break;
        case 'left':
          left = -content.offsetWidth - gap;
          top = 0;
          break;
      }

      content.style.position = 'absolute';
      content.style.left = `${left}px`;
      content.style.top = `${top}px`;
      content.dataset.side = side;
    },

    open(menu, immediate = false) {
      // Close any other open menu first (immediately when switching)
      if (this.openMenu && this.openMenu !== menu) {
        this.closeImmediate(this.openMenu);
      }

      const { content } = this.sync(menu, true);
      if (!content) return;

      this.openMenu = menu;

      this.position(menu);
    },

    // Close immediately without animation (used when switching menus)
    closeImmediate(menu) {
      if (!menu || menu.dataset.state !== 'open') return;

      const content = findOwnedDescendant(menu, this.selectors.menu, this.selectors.content);
      if (!content) return;

      // Close all submenus immediately
      this.closeAllSubsImmediate(menu);

      this.sync(menu, false);

      if (this.openMenu === menu) {
        this.openMenu = null;
      }
    },

    close(menu) {
      if (!menu || menu.dataset.state !== 'open') return;

      const content = findOwnedDescendant(menu, this.selectors.menu, this.selectors.content);
      if (!content) return;

      // Close all submenus first
      this.closeAllSubs(menu);

      this.sync(menu, false, false);

      // Hide after short delay for animation
      setTimeout(() => {
        if (menu.dataset.state === 'closed') {
          this.hidePanel(content);
        }
      }, 150);

      if (this.openMenu === menu) {
        this.openMenu = null;
      }
    },

    toggle(menu) {
      if (menu.dataset.state === 'open') {
        this.close(menu);
      } else {
        this.open(menu);
      }
    },

    // Submenu handling (Menubar-specific)
    openSub(sub) {
      // A delayed hover must not reopen an orphaned top-layer submenu after
      // its owning menu or a parent submenu has already closed.
      const menu = sub.closest(this.selectors.menu);
      const parentSub = sub.parentElement?.closest(this.selectors.sub);
      if (menu?.dataset.state !== 'open' || (parentSub && parentSub.dataset.state !== 'open')) return;
      const { content } = this.syncSub(sub, true);
      if (!content) return;

      this.positionSub(sub);
    },

    closeSub(sub) {
      const content = findOwnedDescendant(sub, this.selectors.sub, this.selectors.subContent);
      if (!content) return;

      this.closeAllSubs(sub);
      this.syncSub(sub, false, false);

      setTimeout(() => {
        if (sub.dataset.state === 'closed') {
          this.hidePanel(content);
        }
      }, 150);
    },

    closeAllSubs(menu) {
      const owner = menu.matches(this.selectors.sub) ? menu : null;
      const subs = menu.querySelectorAll(`${this.selectors.sub}[data-state="open"]`);
      subs.forEach(sub => {
        if (sub.parentElement?.closest(this.selectors.sub) === owner) this.closeSub(sub);
      });
    },

    closeSubImmediate(sub) {
      const content = findOwnedDescendant(sub, this.selectors.sub, this.selectors.subContent);
      if (!content) return;

      this.closeAllSubsImmediate(sub);
      this.syncSub(sub, false);
    },

    closeAllSubsImmediate(menu) {
      const owner = menu.matches(this.selectors.sub) ? menu : null;
      // Include already-closing panels: they may still occupy the top layer.
      const subs = menu.querySelectorAll(this.selectors.sub);
      subs.forEach(sub => {
        if (sub.parentElement?.closest(this.selectors.sub) === owner) this.closeSubImmediate(sub);
      });
    },

    // Checkbox item toggle
    toggleCheckbox(item) {
      if (item.dataset.disabled === 'true') return;

      const checked = item.dataset.checked === 'true';
      item.dataset.checked = checked ? 'false' : 'true';
      item.setAttribute('aria-checked', !checked);

      item.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { checked: !checked }
      }));
    },

    // Radio item selection
    selectRadio(item) {
      if (item.dataset.disabled === 'true') return;

      const group = item.closest(this.selectors.radioGroup);
      if (!group) return;

      const items = group.querySelectorAll(this.selectors.radioItem);
      items.forEach(i => {
        i.dataset.checked = 'false';
        i.setAttribute('aria-checked', 'false');
      });

      item.dataset.checked = 'true';
      item.setAttribute('aria-checked', 'true');

      const value = item.dataset.value;
      if (value) {
        group.dataset.value = value;
      }

      group.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { value }
      }));
    },

    // Get all focusable items in a content container
    getFocusableItems(container) {
      return Array.from(container.querySelectorAll(
        `${this.selectors.item}:not([data-disabled="true"]), ` +
        `${this.selectors.checkboxItem}:not([data-disabled="true"]), ` +
        `${this.selectors.radioItem}:not([data-disabled="true"]), ` +
        `${this.selectors.subTrigger}:not([data-disabled="true"])`
      )).filter(item => item.closest(`${this.selectors.content}, ${this.selectors.subContent}`) === container);
    },

    // Get all menu triggers in the menubar
    getMenuTriggers(root) {
      return Array.from(root.querySelectorAll(this.selectors.trigger));
    },

    handleClick(target, e) {
      // Trigger click - toggle menu
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        const menu = trigger.closest(this.selectors.menu);
        if (menu) {
          this.toggle(menu);
          return true;
        }
      }

      // Regular item click
      const item = target.closest(this.selectors.item);
      if (item && item.closest(this.selectors.root)) {
        if (item.dataset.disabled !== 'true') {
          const menu = item.closest(this.selectors.menu);
          if (menu) {
            this.close(menu);
          }
        }
        return true;
      }

      // Checkbox item click
      const checkboxItem = target.closest(this.selectors.checkboxItem);
      if (checkboxItem && checkboxItem.closest(this.selectors.root)) {
        this.toggleCheckbox(checkboxItem);
        return true;
      }

      // Radio item click
      const radioItem = target.closest(this.selectors.radioItem);
      if (radioItem && radioItem.closest(this.selectors.root)) {
        this.selectRadio(radioItem);
        return true;
      }

      // Sub trigger click
      const subTrigger = target.closest(this.selectors.subTrigger);
      if (subTrigger && subTrigger.closest(this.selectors.root)) {
        const sub = subTrigger.closest(this.selectors.sub);
        if (sub) {
          if (sub.dataset.state === 'open') {
            this.closeSub(sub);
          } else {
            const parent = sub.parentElement;
            if (parent) {
              parent.querySelectorAll(`${this.selectors.sub}[data-state="open"]`).forEach(s => {
                if (s !== sub) this.closeSub(s);
              });
            }
            this.openSub(sub);
          }
          return true;
        }
      }

      // Click outside to close
      if (this.openMenu) {
        const content = this.openMenu.querySelector(this.selectors.content);
        const trigger = this.openMenu.querySelector(this.selectors.trigger);
        if (content && !content.contains(target) && trigger && !trigger.contains(target)) {
          this.close(this.openMenu);
        }
      }

      return false;
    },

    // Initialize hover behavior for submenus (following Radix patterns - same as DropdownMenu)
    init() {
      const self = this;

      // Track open timers per sub-trigger
      const openTimers = new WeakMap();
      const closeTimers = new WeakMap();

      // Use pointermove (like Radix) for reliable hover detection
      document.addEventListener('pointermove', (e) => {
        // Only handle mouse events, not touch
        if (e.pointerType !== 'mouse') return;

        const target = e.target;
        if (!target || !target.closest) return;

        // Check if hovering over a menubar trigger (for switching menus)
        const trigger = target.closest(self.selectors.trigger);
        if (trigger && trigger.closest(self.selectors.root)) {
          const menu = trigger.closest(self.selectors.menu);
          // Only auto-open on hover if another menu is already open
          if (menu && self.openMenu && self.openMenu !== menu) {
            self.open(menu);
          }
        }

        // Check if pointer is over a sub-trigger (Menubar submenu handling)
        // Top-layer descendants retain DOM ownership, but may trigger a
        // pointerleave on an ancestor's layout box. Cancel ancestor timers as
        // the pointer enters any of their descendant panels.
        for (let owner = target.closest(self.selectors.sub); owner; owner = owner.parentElement?.closest(self.selectors.sub)) {
          const timer = closeTimers.get(owner);
          if (timer) { clearTimeout(timer); closeTimers.delete(owner); }
        }
        const subTrigger = target.closest(self.selectors.subTrigger);
        if (subTrigger) {
          const sub = subTrigger.closest(self.selectors.sub);
          if (!sub) return;

          // Cancel any pending close timer for this sub
          const closeTimer = closeTimers.get(sub);
          if (closeTimer) {
            clearTimeout(closeTimer);
            closeTimers.delete(sub);
          }

          // If not already open and no open timer, start one (100ms delay like Radix)
          if (sub.dataset.state !== 'open' && !openTimers.has(sub)) {
            const timer = setTimeout(() => {
              openTimers.delete(sub);
              // Close sibling subs first
              const parent = sub.parentElement;
              if (parent) {
                parent.querySelectorAll(`${self.selectors.sub}[data-state="open"]`).forEach(s => {
                  if (s !== sub) self.closeSub(s);
                });
              }
              self.openSub(sub);
            }, 100);
            openTimers.set(sub, timer);
          }
          return;
        }

        // Check if pointer is over sub-content (cancel close timer)
        const subContent = target.closest(self.selectors.subContent);
        if (subContent) {
          const sub = subContent.closest(self.selectors.sub);
          if (sub) {
            const closeTimer = closeTimers.get(sub);
            if (closeTimer) {
              clearTimeout(closeTimer);
              closeTimers.delete(sub);
            }
          }
        }
      });

      // Use pointerleave for closing (fires when leaving an element)
      document.addEventListener('pointerleave', (e) => {
        if (e.pointerType !== 'mouse') return;

        const target = e.target;
        if (!target || !target.matches) return;

        const owner = target.closest(self.selectors.sub);
        if (owner && e.relatedTarget instanceof Node && owner.contains(e.relatedTarget)) return;

        // If leaving a sub-trigger, cancel open timer and maybe start close timer
        if (target.matches(self.selectors.subTrigger)) {
          const sub = target.closest(self.selectors.sub);
          if (sub) {
            // Cancel open timer
            const openTimer = openTimers.get(sub);
            if (openTimer) {
              clearTimeout(openTimer);
              openTimers.delete(sub);
            }

            // Start close timer if open
            if (sub.dataset.state === 'open') {
              const timer = setTimeout(() => {
                closeTimers.delete(sub);
                if (!sub.matches(':hover')) {
                  self.closeSub(sub);
                }
              }, 100);
              closeTimers.set(sub, timer);
            }
          }
        }

        // If leaving sub-content, start close timer
        if (target.matches(self.selectors.subContent)) {
          const sub = target.closest(self.selectors.sub);
          if (sub && sub.dataset.state === 'open') {
            const timer = setTimeout(() => {
              closeTimers.delete(sub);
              if (!sub.matches(':hover')) {
                self.closeSub(sub);
              }
            }, 100);
            closeTimers.set(sub, timer);
          }
        }

        // If leaving a sub container entirely
        if (target.matches(self.selectors.sub)) {
          const sub = target;
          if (sub.dataset.state === 'open') {
            const timer = setTimeout(() => {
              closeTimers.delete(sub);
              self.closeSub(sub);
            }, 100);
            closeTimers.set(sub, timer);
          }
        }
      }, true); // Use capture to catch events on the actual elements
    },

    handleKeydown(e) {
      // Check if we're in a menubar context
      const root = document.querySelector(this.selectors.root);
      if (!root) return false;

      // If no menu is open, check if focus is on a trigger
      const focusedTrigger = e.target.closest(this.selectors.trigger);
      if (focusedTrigger && focusedTrigger.closest(this.selectors.root)) {
        const menu = focusedTrigger.closest(this.selectors.menu);
        const menuRoot = focusedTrigger.closest(this.selectors.root);
        const triggers = this.getMenuTriggers(menuRoot);
        const currentIndex = triggers.indexOf(focusedTrigger);

        switch (e.key) {
          case 'ArrowRight':
            e.preventDefault();
            const nextIndex = (currentIndex + 1) % triggers.length;
            triggers[nextIndex]?.focus();
            if (this.openMenu) {
              const nextMenu = triggers[nextIndex]?.closest(this.selectors.menu);
              if (nextMenu) this.open(nextMenu);
            }
            return true;

          case 'ArrowLeft':
            e.preventDefault();
            const prevIndex = (currentIndex - 1 + triggers.length) % triggers.length;
            triggers[prevIndex]?.focus();
            if (this.openMenu) {
              const prevMenu = triggers[prevIndex]?.closest(this.selectors.menu);
              if (prevMenu) this.open(prevMenu);
            }
            return true;

          case 'ArrowDown':
          case 'Enter':
          case ' ':
            e.preventDefault();
            if (menu) {
              this.open(menu);
              const content = menu.querySelector(this.selectors.content);
              if (content) {
                const items = this.getFocusableItems(content);
                if (items.length > 0) items[0].focus();
              }
            }
            return true;

          case 'Escape':
            if (this.openMenu) {
              e.preventDefault();
              this.close(this.openMenu);
              focusedTrigger.focus();
              return true;
            }
            break;
        }
      }

      // If a menu is open, handle navigation within it
      if (this.openMenu) {
        const content = this.openMenu.querySelector(this.selectors.content);
        if (!content) return false;

        const activeElement = document.activeElement;
        let currentContainer = content;
        const openSub = activeElement?.closest(`${this.selectors.sub}[data-state="open"]`);
        if (openSub) {
          const subContent = openSub.querySelector(this.selectors.subContent);
          if (subContent) currentContainer = subContent;
        }

        const items = this.getFocusableItems(currentContainer);
        const currentIndex = items.indexOf(activeElement);

        switch (e.key) {
          case 'Escape':
            e.preventDefault();
            if (openSub) {
              this.closeSub(openSub);
              const subTrigger = openSub.querySelector(this.selectors.subTrigger);
              if (subTrigger) subTrigger.focus();
            } else {
              const trigger = this.openMenu.querySelector(this.selectors.trigger);
              this.close(this.openMenu);
              if (trigger) trigger.focus();
            }
            return true;

          case 'ArrowDown':
            e.preventDefault();
            if (items.length > 0) {
              const nextIndex = currentIndex < 0 ? 0 : (currentIndex + 1) % items.length;
              items[nextIndex]?.focus();
            }
            return true;

          case 'ArrowUp':
            e.preventDefault();
            if (items.length > 0) {
              const prevIndex = currentIndex < 0 ? items.length - 1 : (currentIndex - 1 + items.length) % items.length;
              items[prevIndex]?.focus();
            }
            return true;

          case 'ArrowRight':
            // Open submenu if on sub-trigger
            const subTrigger = activeElement?.closest(this.selectors.subTrigger);
            if (subTrigger) {
              e.preventDefault();
              const sub = subTrigger.closest(this.selectors.sub);
              if (sub) {
                this.openSub(sub);
                const subContent = sub.querySelector(this.selectors.subContent);
                if (subContent) {
                  const subItems = this.getFocusableItems(subContent);
                  if (subItems.length > 0) subItems[0].focus();
                }
              }
              return true;
            }
            // Move to next menu in menubar
            if (!openSub) {
              e.preventDefault();
              const menuRoot = this.openMenu.closest(this.selectors.root);
              const triggers = this.getMenuTriggers(menuRoot);
              const currentTrigger = this.openMenu.querySelector(this.selectors.trigger);
              const triggerIndex = triggers.indexOf(currentTrigger);
              const nextTriggerIndex = (triggerIndex + 1) % triggers.length;
              const nextMenu = triggers[nextTriggerIndex]?.closest(this.selectors.menu);
              if (nextMenu) {
                this.open(nextMenu);
                const nextContent = nextMenu.querySelector(this.selectors.content);
                if (nextContent) {
                  const nextItems = this.getFocusableItems(nextContent);
                  if (nextItems.length > 0) nextItems[0].focus();
                }
              }
              return true;
            }
            break;

          case 'ArrowLeft':
            // Close submenu
            if (openSub) {
              e.preventDefault();
              this.closeSub(openSub);
              const trigger = openSub.querySelector(this.selectors.subTrigger);
              if (trigger) trigger.focus();
              return true;
            }
            // Move to previous menu in menubar
            e.preventDefault();
            const menuRoot2 = this.openMenu.closest(this.selectors.root);
            const triggers2 = this.getMenuTriggers(menuRoot2);
            const currentTrigger2 = this.openMenu.querySelector(this.selectors.trigger);
            const triggerIndex2 = triggers2.indexOf(currentTrigger2);
            const prevTriggerIndex = (triggerIndex2 - 1 + triggers2.length) % triggers2.length;
            const prevMenu = triggers2[prevTriggerIndex]?.closest(this.selectors.menu);
            if (prevMenu) {
              this.open(prevMenu);
              const prevContent = prevMenu.querySelector(this.selectors.content);
              if (prevContent) {
                const prevItems = this.getFocusableItems(prevContent);
                if (prevItems.length > 0) prevItems[0].focus();
              }
            }
            return true;

          case 'Enter':
          case ' ':
            if (activeElement) {
              e.preventDefault();
              if (activeElement.matches(this.selectors.checkboxItem)) {
                this.toggleCheckbox(activeElement);
                return true;
              }
              if (activeElement.matches(this.selectors.radioItem)) {
                this.selectRadio(activeElement);
                return true;
              }
              if (activeElement.matches(this.selectors.subTrigger)) {
                const sub = activeElement.closest(this.selectors.sub);
                if (sub) {
                  this.openSub(sub);
                  const subContent = sub.querySelector(this.selectors.subContent);
                  if (subContent) {
                    const subItems = this.getFocusableItems(subContent);
                    if (subItems.length > 0) subItems[0].focus();
                  }
                }
                return true;
              }
              if (activeElement.matches(this.selectors.item)) {
                activeElement.click();
                const trigger = this.openMenu.querySelector(this.selectors.trigger);
                this.close(this.openMenu);
                if (trigger) trigger.focus();
                return true;
              }
            }
            break;

          case 'Home':
            e.preventDefault();
            if (items.length > 0) items[0]?.focus();
            return true;

          case 'End':
            e.preventDefault();
            if (items.length > 0) items[items.length - 1]?.focus();
            return true;
        }
      }

      return false;
    }
  };

  // Initialize menubar hover handlers
  Menubar.init();
  initializeOnReady(() => Menubar.initContracts());

  // ============================================================
  // TABS COMPONENT
  // ============================================================
  const Tabs = {
    selectors: {
      root: '[data-tabs-root]',
      list: '[data-tabs-list]',
      trigger: '[data-tabs-trigger]',
      content: '[data-tabs-content]',
    },

    wire(root) {
      const baseId = ensureContractId(root, 'data-tabs-id', 'tabs');
      const triggers = Array.from(root.querySelectorAll(this.selectors.trigger));
      const contents = Array.from(root.querySelectorAll(this.selectors.content));

      triggers.forEach((trigger, index) => {
        const value = trigger.dataset.value;
        const content = contents.find(candidate => candidate.dataset.value === value);
        if (!trigger.id) trigger.id = `${baseId}--trigger-${index + 1}`;
        if (!content) return;
        if (!content.id) content.id = `${baseId}--panel-${index + 1}`;
        trigger.setAttribute('aria-controls', content.id);
        content.setAttribute('aria-labelledby', trigger.id);
      });

      return { triggers, contents };
    },

    // Activate a specific tab by its trigger
    activate(trigger) {
      const root = trigger.closest(this.selectors.root);
      if (!root) return;

      // Check if disabled
      if (trigger.dataset.disabled === 'true') return;

      const value = trigger.dataset.value;
      if (!value) return;

      // Deactivate all triggers and content in this root
      const { triggers, contents } = this.wire(root);

      triggers.forEach(t => {
        t.dataset.state = 'inactive';
        t.setAttribute('aria-selected', 'false');
        t.setAttribute('tabindex', '-1');
      });

      contents.forEach(c => {
        c.dataset.state = 'inactive';
        c.hidden = true;
      });

      // Activate the selected trigger
      trigger.dataset.state = 'active';
      trigger.setAttribute('aria-selected', 'true');
      trigger.setAttribute('tabindex', '0');

      // Activate the matching content
      const content = contents.find(candidate => candidate.dataset.value === value);
      if (content) {
        content.dataset.state = 'active';
        content.hidden = false;
      }

      // Update root value
      root.dataset.value = value;
    },

    // Initialize tabs with default value
    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        const defaultValue = root.dataset.value;
        const { triggers } = this.wire(root);

        if (triggers.length === 0) return;

        // Idempotency guard: the bootstrap below re-runs on every Turbo
        // navigation. A morph refresh preserves the live DOM, so re-activating
        // the default here would silently discard the user's current tab.
        if (triggers.some(trigger => trigger.dataset.state === 'active')) return;

        // Find the trigger to activate
        let triggerToActivate = null;

        if (defaultValue) {
          // Find trigger matching default value
          triggerToActivate = triggers.find(trigger => trigger.dataset.value === defaultValue);
        }

        // If no default or not found, activate first non-disabled trigger
        if (!triggerToActivate) {
          triggerToActivate = triggers.find(trigger => trigger.dataset.disabled !== 'true');
        }

        if (triggerToActivate) {
          this.activate(triggerToActivate);
        }
      });
    },

    // Get all triggers in a tabs list
    getTriggers(root) {
      const list = root.querySelector(this.selectors.list);
      if (!list) return [];
      return Array.from(list.querySelectorAll(this.selectors.trigger));
    },

    // Get non-disabled triggers
    getEnabledTriggers(root) {
      return this.getTriggers(root).filter(t => t.dataset.disabled !== 'true');
    },

    handleClick(target, e) {
      const trigger = target.closest(this.selectors.trigger);
      if (trigger) {
        this.activate(trigger);
        return true;
      }
      return false;
    },

    handleKeydown(e) {
      const trigger = e.target.closest(this.selectors.trigger);
      if (!trigger) return false;

      const root = trigger.closest(this.selectors.root);
      if (!root) return false;

      const list = root.querySelector(this.selectors.list);
      if (!list) return false;

      const orientation = root.dataset.orientation || 'horizontal';
      const activationMode = root.dataset.activationMode || 'automatic';
      const loop = list.dataset.loop !== 'false'; // Default to true

      const triggers = this.getEnabledTriggers(root);
      const currentIndex = triggers.indexOf(trigger);

      // Determine which arrow keys to use based on orientation
      const nextKey = orientation === 'vertical' ? 'ArrowDown' : 'ArrowRight';
      const prevKey = orientation === 'vertical' ? 'ArrowUp' : 'ArrowLeft';

      let newIndex = -1;

      switch (e.key) {
        case nextKey:
          e.preventDefault();
          if (loop) {
            newIndex = (currentIndex + 1) % triggers.length;
          } else {
            newIndex = Math.min(currentIndex + 1, triggers.length - 1);
          }
          break;

        case prevKey:
          e.preventDefault();
          if (loop) {
            newIndex = (currentIndex - 1 + triggers.length) % triggers.length;
          } else {
            newIndex = Math.max(currentIndex - 1, 0);
          }
          break;

        case 'Home':
          e.preventDefault();
          newIndex = 0;
          break;

        case 'End':
          e.preventDefault();
          newIndex = triggers.length - 1;
          break;

        case 'Enter':
        case ' ':
          // Manual mode: activate on Enter/Space
          if (activationMode === 'manual') {
            e.preventDefault();
            this.activate(trigger);
            return true;
          }
          break;

        default:
          return false;
      }

      if (newIndex >= 0 && newIndex < triggers.length) {
        const newTrigger = triggers[newIndex];
        newTrigger.focus();

        // Automatic mode: activate on focus
        if (activationMode === 'automatic') {
          this.activate(newTrigger);
        }
        return true;
      }

      return false;
    }
  };

  // Initialize tabs on page load. /proa.js is a <head> script and Turbo never
  // re-evaluates it, nor does DOMContentLoaded fire again, so bootstrap on the
  // Turbo lifecycle events too. Tabs.init is guarded above.
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => Tabs.init());
  } else {
    Tabs.init();
  }
  document.addEventListener('turbo:load', () => Tabs.init());
  document.addEventListener('proa:load', () => Tabs.init());
  document.addEventListener('turbo:render', () => Tabs.init());
  document.addEventListener('proa:render', () => Tabs.init());
  document.addEventListener('turbo:frame-load', () => Tabs.init());

  // ============================================================
  // TOGGLE COMPONENT
  // ============================================================
  const Toggle = {
    selectors: {
      toggle: '[data-toggle]',
    },

    // Toggle the pressed state
    toggle(button) {
      // Check if disabled
      if (button.disabled || button.dataset.disabled === 'true') return;

      const isPressed = button.dataset.state === 'on';
      const newState = !isPressed;

      // Update state
      button.dataset.state = newState ? 'on' : 'off';
      button.setAttribute('aria-pressed', String(newState));

      // Dispatch change event
      button.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { pressed: newState }
      }));
    },

    handleClick(target, e) {
      const toggle = target.closest(this.selectors.toggle);
      if (toggle) {
        this.toggle(toggle);
        return true;
      }
      return false;
    },

    handleKeydown(e) {
      const toggle = e.target.closest(this.selectors.toggle);
      if (!toggle) return false;

      // Toggle on Enter or Space
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        this.toggle(toggle);
        return true;
      }

      return false;
    }
  };

  // ============================================================
  // SWITCH COMPONENT
  // ============================================================
  const Switch = {
    selectors: {
      switch: '[data-switch]',
      thumb: '[data-switch-thumb]',
    },

    // Toggle the switch state
    toggle(button) {
      // Check if disabled
      if (button.disabled) return;

      const isChecked = button.dataset.state === 'checked';
      const newState = !isChecked;
      const stateStr = newState ? 'checked' : 'unchecked';

      // Update button state
      button.dataset.state = stateStr;
      button.setAttribute('aria-checked', String(newState));

      // Update thumb state
      const thumb = button.querySelector(this.selectors.thumb);
      if (thumb) {
        thumb.dataset.state = stateStr;
      }

      // Dispatch change event
      button.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { checked: newState }
      }));
    },

    handleClick(target, e) {
      const sw = target.closest(this.selectors.switch);
      if (sw) {
        this.toggle(sw);
        return true;
      }
      return false;
    },

    handleKeydown(e) {
      const sw = e.target.closest(this.selectors.switch);
      if (!sw) return false;

      // Toggle on Enter or Space
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        this.toggle(sw);
        return true;
      }

      return false;
    }
  };

  // ============================================================
  // INPUT OTP COMPONENT
  // ============================================================
  const InputOTP = {
    selectors: {
      root: '[data-slot="input-otp"]',
      input: '[data-otp-input]',
      group: '[data-slot="input-otp-group"]',
      slot: '[data-slot="input-otp-slot"]',
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        this.hydrate(root);
      });
    },

    /**
     * Idempotently wire up one OTP root.
     *
     * Returns true once the root has listeners attached. Hydration must be safe to
     * call at any time: `/proa.js` sits in <head> and Turbo Drive never
     * re-evaluates it, so the old `DOMContentLoaded`-only bootstrap left every
     * OTP reached by client-side navigation completely unhydrated. The real input
     * is `opacity-0`, so an unhydrated widget looks exactly like "I can't type in
     * it" - keystrokes landed in the invisible input and nothing was ever mirrored
     * into the slots.
     */
    hydrate(root) {
      if (!root) return false;
      if (root._otpHydrated) return true;
      const input = root.querySelector(this.selectors.input);
      if (!input) return false;
      const id = ensureContractId(root, 'data-input-otp-id', 'input-otp');
      if (!input.id) input.id = `${id}--hidden-input`;
      root._otpHydrated = true;

      const maxLength = parseInt(root.dataset.maxLength || '6', 10) || 6;
      const pattern = root.dataset.pattern || '^\\d*$';
      const regex = new RegExp(pattern);
      // The stored pattern anchors a whole string ("^\d*$"); reuse it per character
      // so one bad keystroke no longer truncates everything typed after it.
      const allows = (ch) => regex.test(ch);

      const sanitize = (raw) =>
        String(raw || '').split('').filter(allows).join('').slice(0, maxLength);

      const caretIndex = () => {
        const pos = typeof input.selectionStart === 'number'
          ? input.selectionStart
          : input.value.length;
        return Math.max(0, Math.min(pos, maxLength));
      };

      // Sync input value to visual slots
      const syncSlots = () => {
        const value = input.value;
        const focused = document.activeElement === input;
        const selStart = focused ? caretIndex() : -1;
        const selEnd = focused
          ? Math.max(0, Math.min(
              typeof input.selectionEnd === 'number' ? input.selectionEnd : selStart,
              maxLength))
          : -1;
        const hasRange = focused && selEnd > selStart;
        // Caret sits past the last slot only when the code is full - clamp it back
        // so the final slot keeps the focus ring, like shadcn does.
        const activeIndex = focused ? Math.min(selStart, maxLength - 1) : -1;

        const slots = root.querySelectorAll(this.selectors.slot);
        slots.forEach((slot, i) => {
          const char = value[i] || '';
          const isActive = focused && (hasRange
            ? (i >= selStart && i < selEnd)
            : i === activeIndex);
          // Set character text (remove old caret first)
          const oldCaret = slot.querySelector('[data-otp-caret]');
          if (oldCaret) oldCaret.remove();
          slot.textContent = char;
          slot.dataset.filled = char ? 'true' : '';
          slot.dataset.active = isActive ? 'true' : '';
          // Blinking caret marks the insertion point (only on an empty slot).
          if (isActive && !hasRange && !char) {
            const caret = document.createElement('div');
            caret.setAttribute('data-otp-caret', '');
            caret.setAttribute('data-scope', 'input-otp');
            caret.setAttribute('data-part', 'caret');
            caret.setAttribute('data-slot', 'input-otp-caret');
            slot.appendChild(caret);
          }
        });

        // Expose the current code for form/JS consumers.
        root.dataset.value = value;
      };
      root._otpSync = syncSlots;

      // Handle input events
      input.addEventListener('input', () => {
        const before = input.value;
        const val = sanitize(before);
        if (val !== before) {
          const pos = Math.min(caretIndex(), val.length);
          input.value = val;
          try { input.setSelectionRange(pos, pos); } catch (_) {}
        }
        syncSlots();
      });

      input.addEventListener('focus', () => {
        root.dataset.focused = 'true';
        syncSlots();
      });

      input.addEventListener('blur', () => {
        delete root.dataset.focused;
        const slots = root.querySelectorAll(this.selectors.slot);
        slots.forEach(slot => {
          slot.dataset.active = '';
          const caret = slot.querySelector('[data-otp-caret]');
          if (caret) caret.remove();
        });
      });

      // Arrow keys / Home / End / Backspace move the caret natively; re-sync
      // afterwards so the active slot + ring follow it.
      const resync = () => {
        if (typeof requestAnimationFrame === 'function') requestAnimationFrame(syncSlots);
        else setTimeout(syncSlots, 0);
      };
      input.addEventListener('keydown', (e) => {
        if (e.key === 'ArrowLeft' || e.key === 'ArrowRight' || e.key === 'ArrowUp' ||
            e.key === 'ArrowDown' || e.key === 'Home' || e.key === 'End' ||
            e.key === 'Backspace' || e.key === 'Delete') {
          resync();
        }
      });
      input.addEventListener('keyup', syncSlots);
      input.addEventListener('select', syncSlots);
      input.addEventListener('mouseup', resync);

      // Click on slot focuses the input and puts the caret on that slot
      root.addEventListener('click', (e) => {
        const slot = e.target && e.target.closest
          ? e.target.closest(this.selectors.slot)
          : null;
        if (input.disabled) return;
        const idx = slot
          ? parseInt(slot.dataset.index || '0', 10)
          : input.value.length;
        input.focus();
        const pos = Math.min(idx, input.value.length);
        try { input.setSelectionRange(pos, pos); } catch (_) {}
        syncSlots();
      });

      // Handle paste - insert at the caret / over the selection, not blindly appended
      input.addEventListener('paste', (e) => {
        e.preventDefault();
        const cd = e.clipboardData || window.clipboardData;
        const pasted = cd ? cd.getData('text') : '';
        const value = input.value;
        const start = typeof input.selectionStart === 'number' ? input.selectionStart : value.length;
        const end = typeof input.selectionEnd === 'number' ? input.selectionEnd : start;
        const cleanPaste = String(pasted || '').split('').filter(allows).join('');
        const val = sanitize(value.slice(0, start) + cleanPaste + value.slice(end));
        input.value = val;
        const pos = Math.min(start + cleanPaste.length, val.length);
        try { input.setSelectionRange(pos, pos); } catch (_) {}
        syncSlots();
        // Let form/JS consumers observe the pasted code.
        input.dispatchEvent(new Event('change', { bubbles: true }));
      });

      // Initial sync (renders any server-provided `value` into the slots)
      input.value = sanitize(input.value);
      syncSlots();
      return true;
    },

    handleClick(target, e) {
      if (!target || typeof target.closest !== 'function') return false;
      const root = target.closest(this.selectors.root);
      if (!root) return false;
      // Lazy hydration: covers Turbo body swaps and dynamically inserted widgets.
      this.hydrate(root);
      const input = root.querySelector(this.selectors.input);
      if (input && !input.disabled) {
        input.focus();
        if (root._otpSync) root._otpSync();
      }
      return true;
    },

    handleKeydown(e) {
      return false;
    }
  };

  // `/proa.js` is a <head> script, so Turbo Drive swaps the <body> without ever
  // re-running it and DOMContentLoaded does not fire again. Bootstrap on every
  // signal that can deliver fresh markup.
  if (document.readyState !== 'loading') InputOTP.init();
  document.addEventListener('DOMContentLoaded', () => InputOTP.init());
  document.addEventListener('turbo:load', () => InputOTP.init());
  document.addEventListener('proa:load', () => InputOTP.init());
  document.addEventListener('turbo:render', () => InputOTP.init());
  document.addEventListener('proa:render', () => InputOTP.init());
  document.addEventListener('turbo:frame-load', () => InputOTP.init());

  // ============================================================
  // SONNER (TOAST) COMPONENT
  // Faithful port of emilkowalski/sonner
  // ============================================================
  const Sonner = (() => {
    let toastId = 0;
    const toasts = new Map(); // id -> { el, timer, height }
    const GAP = 14;
    const TOAST_WIDTH = 356;
    const VISIBLE_TOASTS_AMOUNT = 3;
    const SWIPE_THRESHOLD = 45;

    // Filled SVG icons matching sonner's assets.tsx (viewBox 0 0 20 20)
    const icons = {
      success: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" width="20" height="20"><path fill-rule="evenodd" d="M10 18a8 8 0 100-16 8 8 0 000 16zm3.857-9.809a.75.75 0 00-1.214-.882l-3.483 4.79-1.88-1.88a.75.75 0 10-1.06 1.061l2.5 2.5a.75.75 0 001.137-.089l4-5.5z" clip-rule="evenodd"/></svg>',
      error: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" width="20" height="20"><path fill-rule="evenodd" d="M18 10a8 8 0 11-16 0 8 8 0 0116 0zm-8-5a.75.75 0 01.75.75v4.5a.75.75 0 01-1.5 0v-4.5A.75.75 0 0110 5zm0 10a1 1 0 100-2 1 1 0 000 2z" clip-rule="evenodd"/></svg>',
      warning: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" width="20" height="20"><path fill-rule="evenodd" d="M9.401 3.003c1.155-2 4.043-2 5.197 0l7.355 12.748c1.154 2-.29 4.5-2.599 4.5H4.645c-2.309 0-3.752-2.5-2.598-4.5L9.4 3.003zM12 8.25a.75.75 0 01.75.75v3.75a.75.75 0 01-1.5 0V9a.75.75 0 01.75-.75zm0 8.25a.75.75 0 100-1.5.75.75 0 000 1.5z" clip-rule="evenodd"/></svg>',
      info: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor" width="20" height="20"><path fill-rule="evenodd" d="M18 10a8 8 0 11-16 0 8 8 0 0116 0zm-7-4a1 1 0 11-2 0 1 1 0 012 0zM9 9a.75.75 0 000 1.5h.253a.25.25 0 01.244.304l-.459 2.066A1.75 1.75 0 0010.747 15H11a.75.75 0 000-1.5h-.253a.25.25 0 01-.244-.304l.459-2.066A1.75 1.75 0 009.253 9H9z" clip-rule="evenodd"/></svg>',
    };

    function getToaster() {
      return document.querySelector('[data-sonner-toaster]');
    }

    function getConfig() {
      const t = getToaster();
      if (!t) return { duration: 4000, position: 'bottom-right', closeButton: true, richColors: false };
      return {
        duration: parseInt(t.dataset.duration || '4000', 10),
        position: t.dataset.position || 'bottom-right',
        closeButton: t.dataset.closeButton !== 'false',
        richColors: t.dataset.richColors === 'true',
        visibleToasts: parseInt(t.dataset.visibleToasts || '3', 10),
      };
    }

    function isTop() {
      return getConfig().position.startsWith('top');
    }

    // Recalculate stacking offsets for all visible toasts
    function updateLayout() {
      const toaster = getToaster();
      if (!toaster) return;

      const entries = Array.from(toasts.entries());
      // Most recent toast is "front" (index 0 visually)
      const sorted = entries.reverse();
      const maxVisible = getConfig().visibleToasts || VISIBLE_TOASTS_AMOUNT;
      let offset = 0;

      sorted.forEach(([id, entry], i) => {
        const el = entry.el;
        const h = entry.height || el.offsetHeight;
        entry.height = h;

        el.dataset.index = i;
        el.dataset.front = i === 0 ? 'true' : '';
        el.dataset.visible = i < maxVisible ? 'true' : 'false';
        el.style.setProperty('--index', i);
        el.style.setProperty('--toasts-before', i);
        el.style.setProperty('--z-index', sorted.length - i);
        el.style.setProperty('--offset', offset + 'px');
        el.style.setProperty('--initial-height', h + 'px');

        if (i === 0) {
          toaster.style.setProperty('--front-toast-height', h + 'px');
        }

        offset += h + GAP;
      });
    }

    function escapeHtml(str) {
      const d = document.createElement('div');
      d.textContent = str;
      return d.innerHTML;
    }

    function createToast(message, opts = {}) {
      const toaster = getToaster();
      if (!toaster) {
        console.warn('Sonner: No <Toaster> found. Add {Toaster::new()} to your layout.');
        return;
      }

      const config = getConfig();
      const id = ++toastId;
      const type = opts.type || 'default';
      const description = opts.description || '';
      const duration = opts.duration !== undefined ? opts.duration : config.duration;
      const action = opts.action || null;
      const showClose = config.closeButton;
      const top = isTop();

      // Build toast <li>
      const el = document.createElement('li');
      el.setAttribute('data-sonner-toast', '');
      el.setAttribute('data-toast-id', id);
      el.setAttribute('data-type', type);
      el.setAttribute('data-mounted', 'false');
      el.setAttribute('data-visible', 'true');
      el.setAttribute('data-styled', 'true');
      el.setAttribute('data-rich-colors', config.richColors ? 'true' : 'false');
      el.setAttribute('data-y-position', top ? 'top' : 'bottom');
      el.setAttribute('role', 'status');
      el.setAttribute('aria-live', 'polite');
      el.setAttribute('aria-atomic', 'true');
      el.setAttribute('tabindex', '0');

      // Build inner HTML
      let html = '';

      // Close button
      if (showClose && type !== 'loading') {
        html += '<button data-close-button aria-label="Close toast">';
        html += '<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>';
        html += '</button>';
      }

      // Icon
      const icon = icons[type];
      if (icon) {
        html += '<div data-icon="">' + icon + '</div>';
      }

      // Content
      html += '<div data-content="">';
      html += '<div data-title="">' + escapeHtml(message) + '</div>';
      if (description) {
        html += '<div data-description="">' + escapeHtml(description) + '</div>';
      }
      html += '</div>';

      // Action / cancel buttons
      if (action) {
        html += '<button data-button data-action="">' + escapeHtml(action.label) + '</button>';
      }

      el.innerHTML = html;

      // Event: action button
      if (action && action.onClick) {
        const btn = el.querySelector('[data-action]');
        if (btn) btn.addEventListener('click', () => { action.onClick(); dismiss(id); });
      }

      // Event: close button
      const closeBtn = el.querySelector('[data-close-button]');
      if (closeBtn) closeBtn.addEventListener('click', () => dismiss(id));

      // Event: pause on hover
      let timer = null;
      const startTimer = () => {
        if (duration > 0) {
          timer = setTimeout(() => dismiss(id), duration);
        }
      };
      el.addEventListener('mouseenter', () => { if (timer) { clearTimeout(timer); timer = null; } });
      el.addEventListener('mouseleave', startTimer);

      // Insert into toaster
      if (top) {
        toaster.prepend(el);
      } else {
        toaster.appendChild(el);
      }

      // Store
      toasts.set(id, { el, timer: null, height: 0 });

      // Measure height and trigger mount animation
      requestAnimationFrame(() => {
        const h = el.offsetHeight;
        toasts.get(id).height = h;
        el.dataset.mounted = 'true';
        updateLayout();
      });

      // Start auto-dismiss timer
      startTimer();
      if (timer) toasts.get(id).timer = timer;

      // Enforce max visible
      enforceMaxVisible();

      return id;
    }

    function dismiss(id) {
      const entry = toasts.get(id);
      if (!entry) return;
      if (entry.timer) clearTimeout(entry.timer);

      const el = entry.el;
      el.dataset.removed = 'true';

      // Wait for exit animation, then remove
      setTimeout(() => {
        el.remove();
        toasts.delete(id);
        updateLayout();
      }, 200);
    }

    function dismissAll() {
      for (const [id] of toasts) {
        dismiss(id);
      }
    }

    function enforceMaxVisible() {
      const max = getConfig().visibleToasts || VISIBLE_TOASTS_AMOUNT;
      const ids = Array.from(toasts.keys());
      while (ids.length > max + 2) { // keep a small buffer for animation
        dismiss(ids.shift());
      }
    }

    return {
      toast(message, opts) {
        return createToast(message, { ...opts, type: (opts && opts.type) || 'default' });
      },
      success(message, opts) { return createToast(message, { ...opts, type: 'success' }); },
      error(message, opts) { return createToast(message, { ...opts, type: 'error' }); },
      warning(message, opts) { return createToast(message, { ...opts, type: 'warning' }); },
      info(message, opts) { return createToast(message, { ...opts, type: 'info' }); },
      dismiss,
      dismissAll,
    };
  })();

  // ============================================================
  // DATA TABLE COMPONENT
  // ============================================================
  const DataTableHandler = {
    selectors: {
      root: '[data-data-table]',
      sortBtn: '[data-data-table-sort][data-sortable="true"]',
      pagination: '[data-data-table-pagination]',
      prevBtn: '[data-data-table-prev]',
      nextBtn: '[data-data-table-next]',
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        this.hydrate(root);
      });
    },

    /**
     * Idempotently prepare a single data table.
     *
     * This used to live inline in `init()`, which ran exactly once at script
     * evaluation time. Under Turbo Drive the `<body>` is swapped without
     * re-evaluating `/proa.js`, so every table reached by client-side navigation
     * kept `_dtRows`/`_dtSort` undefined and the first header click threw
     * `TypeError: Cannot read properties of undefined (reading 'column')` -
     * i.e. clicking a column header appeared to do nothing. Hydration is now
     * lazy + idempotent, so it works no matter how the table got into the DOM.
     */
    hydrate(root) {
      if (!root || root._dtHydrated) return root && root._dtHydrated;
      const tbody = root.querySelector('[data-table-body]');
      if (!tbody) return false;

      const rows = Array.from(tbody.querySelectorAll('[data-table-row]'));
      root._dtHydrated = true;
      root._dtRows = rows;
      // Pristine DOM order, so the third click can return to "unsorted".
      root._dtOriginal = rows.slice();
      root._dtSort = { column: null, direction: null };

      // Initialize pagination if present
      const pag = root.querySelector(this.selectors.pagination);
      if (pag) {
        const pageSize = parseInt(pag.dataset.pageSize) || 10;
        const totalRows = rows.length;
        const totalPages = Math.max(1, Math.ceil(totalRows / pageSize));
        pag.dataset.page = '1';
        pag.dataset.totalPages = String(totalPages);
        pag.dataset.totalRows = String(totalRows);
        root._dtPageSize = pageSize;
        root._dtPage = 1;
        this.renderPage(root);
      }
      return true;
    },

    getColumnIndex(btn) {
      // Find which column index this sort button is in
      const th = btn.closest('th, [data-table-head]');
      if (!th) return -1;
      const row = th.parentElement;
      if (!row) return -1;
      const cells = Array.from(row.children);
      return cells.indexOf(th);
    },

    getCellText(row, colIndex) {
      const cells = row.children;
      if (colIndex >= cells.length) return '';
      return (cells[colIndex].textContent || '').replace(/\s+/g, ' ').trim();
    },

    /**
     * Coerce a cell's text into something orderable.
     * Returns { kind: 'number'|'date'|'string', value }.
     * Numbers must not fall through to lexicographic ordering ("$9" < "$10").
     */
    parseCell(text) {
      if (text === '') return { kind: 'empty', value: '' };

      // Numeric: optional currency/sign/percent, thousands separators, decimals.
      // Accepts "$1,234.50", "-12%", "(1,200)" (accounting negative), "3.14".
      const numeric = text.replace(/[\s,$£€¥%]/g, '');
      const accounting = /^\((.*)\)$/.exec(numeric);
      const bare = accounting ? accounting[1] : numeric;
      if (bare !== '' && /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/.test(bare)) {
        const n = parseFloat(bare);
        if (!isNaN(n)) return { kind: 'number', value: accounting ? -n : n };
      }

      // Date-ish: ISO (2024-01-15 / 2024-01-15T09:00:00Z), slashed (01/15/2024)
      // and month-name forms ("Jan 15, 2024" / "15 January 2024"). The shapes are
      // deliberately narrow - Date.parse is lenient enough to "succeed" on things
      // like version strings, which would scramble an ordinary text column.
      const MONTH = /\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\b/i;
      const looksLikeDate =
        /^\d{4}-\d{2}(-\d{2})?([T ][\d:.+\-Zz]*)?$/.test(text) ||
        /^\d{1,2}\/\d{1,2}\/\d{2,4}$/.test(text) ||
        (MONTH.test(text) && /\b\d{4}\b/.test(text));
      if (looksLikeDate) {
        const t = Date.parse(text);
        if (!isNaN(t)) return { kind: 'date', value: t };
      }

      return { kind: 'string', value: text };
    },

    compareCells(aText, bText) {
      const a = this.parseCell(aText);
      const b = this.parseCell(bText);

      // Empty cells order last in ascending order; `sort()` additionally pins them
      // to the bottom in descending order.
      if (a.kind === 'empty' || b.kind === 'empty') {
        if (a.kind === b.kind) return 0;
        return a.kind === 'empty' ? 1 : -1;
      }

      if (a.kind === b.kind && (a.kind === 'number' || a.kind === 'date')) {
        return a.value < b.value ? -1 : a.value > b.value ? 1 : 0;
      }

      // Mixed types: numbers/dates before free text, otherwise natural string order.
      if (a.kind !== b.kind && a.kind !== 'string' && b.kind === 'string') return -1;
      if (a.kind !== b.kind && a.kind === 'string' && b.kind !== 'string') return 1;

      return String(a.value).localeCompare(String(b.value), undefined, {
        numeric: true,
        sensitivity: 'base',
      });
    },

    sort(root, colIndex, column) {
      if (!this.hydrate(root) && !root._dtSort) return;
      const state = root._dtSort;
      let direction;
      if (state.column === column) {
        // Cycle: asc → desc → none
        if (state.direction === 'asc') direction = 'desc';
        else if (state.direction === 'desc') direction = null;
        else direction = 'asc';
      } else {
        direction = 'asc';
      }

      state.column = direction ? column : null;
      state.direction = direction;

      // Update sort indicators on all buttons (and aria-sort on their header cells)
      root.querySelectorAll(this.selectors.sortBtn).forEach(btn => {
        btn.removeAttribute('data-sort-direction');
        const th = btn.closest('th, [data-table-head]');
        if (th) th.removeAttribute('aria-sort');
      });

      const activeBtn = root.querySelector(`[data-data-table-sort][data-column="${column}"]`);

      if (direction && activeBtn) {
        activeBtn.dataset.sortDirection = direction;
        const th = activeBtn.closest('th, [data-table-head]');
        if (th) th.setAttribute('aria-sort', direction === 'asc' ? 'ascending' : 'descending');
      }

      // Sort rows. Third click returns to the original (server-rendered) order.
      if (direction) {
        const sign = direction === 'asc' ? 1 : -1;
        // Decorate/sort/undecorate keeps the comparator stable for equal keys.
        const decorated = root._dtRows.map((row, i) => ({
          row,
          i,
          key: this.getCellText(row, colIndex),
        }));
        decorated.sort((a, b) => {
          // Blank cells stay at the bottom in both directions.
          if ((a.key === '') !== (b.key === '')) return a.key === '' ? 1 : -1;
          const cmp = this.compareCells(a.key, b.key);
          return cmp !== 0 ? cmp * sign : a.i - b.i;
        });
        root._dtRows = decorated.map(d => d.row);
      } else if (root._dtOriginal) {
        root._dtRows = root._dtOriginal.slice();
      }

      // Reset to page 1 after sort
      if (root._dtPage) root._dtPage = 1;
      this.renderPage(root);
    },

    renderPage(root) {
      const tbody = root.querySelector('[data-table-body]');
      if (!tbody) return;
      const rows = root._dtRows;
      const pag = root.querySelector(this.selectors.pagination);
      const pageSize = root._dtPageSize || rows.length || 1;
      const page = root._dtPage || 1;
      const totalRows = rows.length;
      const totalPages = Math.max(1, Math.ceil(totalRows / pageSize));

      // Remove all rows, re-append in order (sorted), show only current page
      const start = (page - 1) * pageSize;
      const end = Math.min(start + pageSize, totalRows);

      // Clear tbody
      while (tbody.firstChild) tbody.removeChild(tbody.firstChild);

      // Append visible rows
      for (let i = 0; i < rows.length; i++) {
        if (i >= start && i < end) {
          rows[i].style.display = '';
          tbody.appendChild(rows[i]);
        } else {
          rows[i].style.display = 'none';
          tbody.appendChild(rows[i]);
        }
      }

      // Update pagination UI
      if (pag) {
        pag.dataset.page = String(page);
        pag.dataset.totalPages = String(totalPages);

        // Update text
        const infoEl = pag.querySelector('.text-muted-foreground');
        if (infoEl) {
          const showStart = totalRows === 0 ? 0 : start + 1;
          const showEnd = end;
          infoEl.textContent = `Showing ${showStart}-${showEnd} of ${totalRows} rows`;
        }

        const pageEl = pag.querySelector('.font-medium');
        if (pageEl) {
          pageEl.textContent = `Page ${page} of ${totalPages}`;
        }

        // Update button states
        const prevBtn = pag.querySelector(this.selectors.prevBtn);
        const nextBtn = pag.querySelector(this.selectors.nextBtn);
        if (prevBtn) prevBtn.disabled = page <= 1;
        if (nextBtn) nextBtn.disabled = page >= totalPages;
      }
    },

    handleClick(target) {
      if (!target || typeof target.closest !== 'function') return false;

      // Sort button click
      const sortBtn = target.closest(this.selectors.sortBtn);
      if (sortBtn) {
        const root = sortBtn.closest(this.selectors.root);
        if (!root) return false;
        this.hydrate(root); // lazy: survives Turbo body swaps / async-inserted tables
        const colIndex = this.getColumnIndex(sortBtn);
        const column = sortBtn.dataset.column;
        if (colIndex >= 0) this.sort(root, colIndex, column);
        return true;
      }

      // Prev button
      const prevBtn = target.closest(this.selectors.prevBtn);
      if (prevBtn) {
        const root = prevBtn.closest(this.selectors.root);
        if (!root) return false;
        this.hydrate(root);
        if (!root._dtPage) return false;
        if (root._dtPage > 1) {
          root._dtPage--;
          this.renderPage(root);
        }
        return true;
      }

      // Next button
      const nextBtn = target.closest(this.selectors.nextBtn);
      if (nextBtn) {
        const root = nextBtn.closest(this.selectors.root);
        if (!root) return false;
        this.hydrate(root);
        if (!root._dtPage) return false;
        const totalPages = Math.max(1, Math.ceil(root._dtRows.length / (root._dtPageSize || 10)));
        if (root._dtPage < totalPages) {
          root._dtPage++;
          this.renderPage(root);
        }
        return true;
      }

      return false;
    },

    handleKeydown(e) {
      return false; // Sort buttons are regular buttons, handled by click
    },
  };

  // Hydrate on first evaluation and again on every Turbo navigation. `/proa.js`
  // lives in <head>, so Turbo Drive never re-evaluates it; without these
  // listeners only the very first server-rendered page ever got initialized.
  DataTableHandler.init();
  document.addEventListener('DOMContentLoaded', () => DataTableHandler.init());
  document.addEventListener('turbo:load', () => DataTableHandler.init());
  document.addEventListener('proa:load', () => DataTableHandler.init());
  document.addEventListener('turbo:render', () => DataTableHandler.init());
  document.addEventListener('proa:render', () => DataTableHandler.init());
  document.addEventListener('turbo:frame-load', () => DataTableHandler.init());

  // ============================================================
  // RESIZABLE PANELS
  // ============================================================

  const Resizable = {
    selectors: {
      group: '[data-slot="resizable-panel-group"]',
      panel: '[data-slot="resizable-panel"]',
      handle: '[data-slot="resizable-handle"]',
    },

    // Current drag session (shared - only one handle can be dragged at a time)
    drag: null,
    docBound: false,

    initAll() {
      document.querySelectorAll(this.selectors.group).forEach(g => this.init(g));
    },

    init(group) {
      const state = getState(group, { initialized: false });
      if (state.initialized) return;
      state.initialized = true;

      this.bindDocument();

      const handles = group.querySelectorAll(':scope > ' + this.selectors.handle);
      handles.forEach(handle => {
        this.initHandle(handle, group);
      });
    },

    // Document-level move/end listeners are attached exactly once so repeated
    // init() calls (Turbo navigations) never stack duplicate listeners.
    bindDocument() {
      if (this.docBound) return;
      this.docBound = true;
      document.addEventListener('mousemove', (e) => this.move(e));
      document.addEventListener('touchmove', (e) => this.move(e), { passive: true });
      document.addEventListener('mouseup', () => this.end());
      document.addEventListener('touchend', () => this.end());
      document.addEventListener('touchcancel', () => this.end());
    },

    pos(e, isVertical) {
      const point = (e.touches && e.touches.length) ? e.touches[0] : e;
      return isVertical ? point.clientY : point.clientX;
    },

    initHandle(handle, group) {
      // The group owns orientation and the preceding panel owns the current
      // separator value. Re-project both even when a repeated init finds an
      // already-bound handle (for example after server-driven DOM updates).
      this.syncHandle(handle, group);

      const handleState = getState(handle, { initialized: false });
      if (handleState.initialized) return;
      handleState.initialized = true;

      const isVertical = () => group.dataset.orientation === 'vertical';

      const start = (e) => {
        // Only the primary mouse button starts a drag
        if (e.type === 'mousedown' && typeof e.button === 'number' && e.button !== 0) return;

        const vertical = isVertical();
        const children = Array.from(group.children);
        const idx = children.indexOf(handle);
        const prevPanel = children[idx - 1];
        const nextPanel = children[idx + 1];
        if (!prevPanel || !nextPanel) return;

        e.preventDefault();

        const groupRect = group.getBoundingClientRect();
        const prevRect = prevPanel.getBoundingClientRect();
        const nextRect = nextPanel.getBoundingClientRect();

        this.drag = {
          handle,
          group,
          isVertical: vertical,
          startPos: this.pos(e, vertical),
          prevPanel,
          nextPanel,
          prevSize: vertical ? prevRect.height : prevRect.width,
          nextSize: vertical ? nextRect.height : nextRect.width,
          totalSize: vertical ? groupRect.height : groupRect.width,
        };

        handle.dataset.dragging = 'true';
        document.body.style.cursor = vertical ? 'row-resize' : 'col-resize';
        document.body.style.userSelect = 'none';
      };

      handle.addEventListener('mousedown', start);
      handle.addEventListener('touchstart', start, { passive: false });

      // Keyboard support
      handle.addEventListener('keydown', (e) => {
        const vertical = isVertical();
        const children = Array.from(group.children);
        const idx = children.indexOf(handle);
        const prev = children[idx - 1];
        const next = children[idx + 1];
        if (!prev || !next) return;

        const groupRect = group.getBoundingClientRect();
        const total = vertical ? groupRect.height : groupRect.width;
        const step = total * 0.01; // 1% per keypress

        let delta = 0;
        if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') delta = -step;
        if (e.key === 'ArrowRight' || e.key === 'ArrowDown') delta = step;
        if (e.key === 'Home') delta = -total;
        if (e.key === 'End') delta = total;

        if (delta === 0) return;
        e.preventDefault();

        const prevRect = prev.getBoundingClientRect();
        const nextRect = next.getBoundingClientRect();
        const pSize = vertical ? prevRect.height : prevRect.width;
        const nSize = vertical ? nextRect.height : nextRect.width;

        this.apply(prev, next, pSize + delta, nSize - delta, total);
      });
    },

    syncHandle(handle, group) {
      const children = Array.from(group.children);
      const idx = children.indexOf(handle);
      const prevPanel = children[idx - 1];
      const nextPanel = children[idx + 1];
      if (!prevPanel || !nextPanel) return;

      const orientation =
        group.dataset.orientation === 'vertical' ? 'vertical' : 'horizontal';
      handle.setAttribute('aria-orientation', orientation);

      const rawValue =
        prevPanel.dataset.panelSize || prevPanel.style.flexGrow || '50';
      const parsedValue = parseFloat(rawValue);
      const value = Number.isFinite(parsedValue)
        ? Math.min(100, Math.max(0, parsedValue))
        : 50;
      handle.setAttribute('aria-valuenow', String(Math.round(value)));

      const controls = [prevPanel.id, nextPanel.id].filter(Boolean);
      if (controls.length) {
        handle.setAttribute('aria-controls', controls.join(' '));
      } else {
        handle.removeAttribute('aria-controls');
      }
    },

    // Clamp to min/max, then write the resulting flex sizes back to the panels
    apply(prevPanel, nextPanel, rawPrev, rawNext, totalSize) {
      if (!totalSize) return;

      const minPrev = parseFloat(prevPanel.dataset.minSize || '0') / 100 * totalSize;
      const minNext = parseFloat(nextPanel.dataset.minSize || '0') / 100 * totalSize;
      const maxPrev = parseFloat(prevPanel.dataset.maxSize || '100') / 100 * totalSize;
      const maxNext = parseFloat(nextPanel.dataset.maxSize || '100') / 100 * totalSize;

      let newPrev = rawPrev;
      let newNext = rawNext;

      if (newPrev < minPrev) { newNext += (newPrev - minPrev); newPrev = minPrev; }
      if (newNext < minNext) { newPrev += (newNext - minNext); newNext = minNext; }
      if (newPrev > maxPrev) { newNext += (newPrev - maxPrev); newPrev = maxPrev; }
      if (newNext > maxNext) { newPrev += (newNext - maxNext); newNext = maxNext; }

      newPrev = Math.max(0, newPrev);
      newNext = Math.max(0, newNext);

      const prevPct = (newPrev / totalSize) * 100;
      const nextPct = (newNext / totalSize) * 100;

      prevPanel.style.flex = prevPct + ' 1 0%';
      nextPanel.style.flex = nextPct + ' 1 0%';
      prevPanel.dataset.panelSize = Math.round(prevPct);
      nextPanel.dataset.panelSize = Math.round(nextPct);

      const handle = prevPanel.nextElementSibling;
      if (
        handle &&
        handle.matches(this.selectors.handle) &&
        handle.nextElementSibling === nextPanel
      ) {
        this.syncHandle(handle, prevPanel.parentElement);
      }
    },

    move(e) {
      const d = this.drag;
      if (!d) return;
      const delta = this.pos(e, d.isVertical) - d.startPos;
      this.apply(d.prevPanel, d.nextPanel, d.prevSize + delta, d.nextSize - delta, d.totalSize);
    },

    end() {
      const d = this.drag;
      if (!d) return;
      this.drag = null;
      delete d.handle.dataset.dragging;
      document.body.style.cursor = '';
      document.body.style.userSelect = '';
    },

    handleClick(target, e) {
      // No click handling needed
    }
  };

  // Initialize all resizable panel groups. Re-run on Turbo navigations because
  // Turbo swaps <body> without re-evaluating this script.
  Resizable.initAll();
  document.addEventListener('DOMContentLoaded', () => Resizable.initAll());
  document.addEventListener('turbo:load', () => Resizable.initAll());
  document.addEventListener('proa:load', () => Resizable.initAll());
  document.addEventListener('turbo:render', () => Resizable.initAll());
  document.addEventListener('proa:render', () => Resizable.initAll());
  document.addEventListener('turbo:frame-load', () => Resizable.initAll());

  // ============================================================
  // SIDEBAR COMPONENT
  // ============================================================
  const SidebarHandler = {
    selectors: {
      provider: '[data-sidebar-provider]',
      trigger: '[data-sidebar-trigger]',
      rail: '[data-sidebar-rail]',
      sidebar: '[data-slot="sidebar"]',
      gap: '[data-slot="sidebar-gap"]',
    },

    // Drag-to-resize bookkeeping. `drag` is non-null only while a pointer is
    // down on a rail; `suppressClick` swallows the click that follows a real
    // drag so resizing never also toggles the sidebar.
    drag: null,
    suppressClick: false,

    // Pages may host several providers (docs demos); each can namespace its
    // persisted state with data-sidebar-key.
    storageKey(provider, kind) {
      const suffix = provider.dataset.sidebarKey;
      return suffix ? 'sidebar_' + kind + ':' + suffix : 'sidebar_' + kind;
    },

    init() {
      document.querySelectorAll(this.selectors.provider).forEach(provider => {
        let state =
          provider.dataset.state === 'collapsed' ? 'collapsed' : 'expanded';
        // Restore collapsed/expanded state from localStorage on page load
        try {
          const saved = localStorage.getItem(this.storageKey(provider, 'state'));
          if (saved !== null) {
            state = saved === 'true' ? 'expanded' : 'collapsed';
          }
        } catch(e) { /* localStorage unavailable */ }
        // The provider owns initial state. Sidebar children render a reusable
        // expanded baseline, so always project the canonical provider state
        // onto its owned sidebar and gap parts, even without persisted state.
        this.apply(provider, state);
        // Restore a previously dragged width
        try {
          const width = localStorage.getItem(this.storageKey(provider, 'width'));
          if (width) provider.style.setProperty('--sidebar-width', width);
        } catch(e) { /* localStorage unavailable */ }
      });

      // Drag-to-resize needs pointer events, which the delegated
      // click/keydown/change dispatcher does not cover.
      document.addEventListener('pointerdown', e => this.handlePointerDown(e), true);
    },

    // Push a state onto the provider and every sidebar/gap it owns.
    apply(provider, state) {
      provider.dataset.state = state;
      provider.querySelectorAll(this.selectors.sidebar).forEach(el => {
        if (el.closest(this.selectors.provider) !== provider) return;
        if (el.dataset.collapsibleMode === 'none') return;
        el.dataset.state = state;
        // Match shadcn: data-collapsible is only set to mode when collapsed
        const mode = el.dataset.collapsibleMode || '';
        el.dataset.collapsible = state === 'collapsed' ? mode : '';
      });
      provider.querySelectorAll(this.selectors.gap).forEach(el => {
        if (el.closest(this.selectors.provider) !== provider) return;
        el.dataset.state = state;
      });
    },

    toggle(provider) {
      const newState = provider.dataset.state === 'expanded' ? 'collapsed' : 'expanded';
      this.apply(provider, newState);
      // Persist to localStorage
      try {
        localStorage.setItem(
          this.storageKey(provider, 'state'),
          newState === 'expanded' ? 'true' : 'false'
        );
      } catch(e) { /* localStorage unavailable */ }
    },

    // Resolve a CSS length declared on the provider (e.g. `--sidebar-width-min`)
    // to pixels, falling back when the value is missing or not in px/rem.
    cssPx(provider, name, fallback) {
      const raw = getComputedStyle(provider).getPropertyValue(name).trim();
      if (!raw) return fallback;
      if (raw.endsWith('px')) return parseFloat(raw);
      if (raw.endsWith('rem')) {
        const root = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
        return parseFloat(raw) * root;
      }
      const n = parseFloat(raw);
      return isNaN(n) ? fallback : n;
    },

    handlePointerDown(e) {
      if (e.button !== 0) return;
      const target = e.target;
      if (!target || !target.closest) return;
      const rail = target.closest(this.selectors.rail);
      if (!rail) return;
      if (rail.dataset.sidebarResizable === 'false') return;
      const provider = rail.closest(this.selectors.provider);
      const sidebar = rail.closest(this.selectors.sidebar);
      if (!provider || !sidebar) return;
      // A collapsed sidebar has no width to drag - the rail is a toggle there.
      if (provider.dataset.state === 'collapsed') return;

      this.drag = {
        provider: provider,
        rail: rail,
        side: sidebar.dataset.side === 'right' ? 'right' : 'left',
        startX: e.clientX,
        startWidth: sidebar.getBoundingClientRect().width,
        min: this.cssPx(provider, '--sidebar-width-min', 176),
        max: this.cssPx(provider, '--sidebar-width-max', 480),
        moved: false,
        pointerId: e.pointerId,
      };
      this.onMove = ev => this.handlePointerMove(ev);
      this.onUp = ev => this.handlePointerUp(ev);
      document.addEventListener('pointermove', this.onMove, true);
      document.addEventListener('pointerup', this.onUp, true);
      document.addEventListener('pointercancel', this.onUp, true);
      try { rail.setPointerCapture(e.pointerId); } catch(err) { /* not capturable */ }
      e.preventDefault();
    },

    handlePointerMove(e) {
      const d = this.drag;
      if (!d) return;
      const delta = d.side === 'right' ? d.startX - e.clientX : e.clientX - d.startX;
      if (!d.moved) {
        if (Math.abs(delta) < 4) return; // still a click, not a drag
        d.moved = true;
        d.provider.dataset.sidebarResizing = '';
      }
      const width = Math.min(d.max, Math.max(d.min, d.startWidth + delta));
      d.provider.style.setProperty('--sidebar-width', width + 'px');
      e.preventDefault();
    },

    handlePointerUp() {
      const d = this.drag;
      if (!d) return;
      document.removeEventListener('pointermove', this.onMove, true);
      document.removeEventListener('pointerup', this.onUp, true);
      document.removeEventListener('pointercancel', this.onUp, true);
      try { d.rail.releasePointerCapture(d.pointerId); } catch(err) { /* not captured */ }
      if (d.moved) {
        delete d.provider.dataset.sidebarResizing;
        // Swallow the click this drag is about to produce.
        this.suppressClick = true;
        try {
          localStorage.setItem(
            this.storageKey(d.provider, 'width'),
            d.provider.style.getPropertyValue('--sidebar-width')
          );
        } catch(e) { /* localStorage unavailable */ }
      }
      this.drag = null;
    },

    handleClick(target, e) {
      const trigger = target.closest(this.selectors.trigger);
      const rail = target.closest(this.selectors.rail);
      if (trigger || rail) {
        if (this.suppressClick) {
          this.suppressClick = false;
          e.preventDefault();
          return true;
        }
        const provider = target.closest(this.selectors.provider);
        if (provider) {
          e.preventDefault();
          this.toggle(provider);
          return true;
        }
      }
      return false;
    },

    handleKeydown(e) {
      if ((e.metaKey || e.ctrlKey) && (e.key === 'b' || e.key === 'B')) {
        // Prefer the provider the user is inside; fall back to the first one.
        const active = document.activeElement;
        const provider =
          (active && active.closest && active.closest(this.selectors.provider)) ||
          document.querySelector(this.selectors.provider);
        if (provider) {
          e.preventDefault();
          this.toggle(provider);
          return true;
        }
      }
      return false;
    },
  };

  SidebarHandler.init();

  // ============================================================
  // CAROUSEL COMPONENT
  // ============================================================
  const Carousel = {
    selectors: {
      root: '[data-carousel]',
      content: '[data-carousel-content]',
      item: '[data-carousel-item]',
      previous: '[data-carousel-previous]',
      next: '[data-carousel-next]',
    },

    // The inner flex container is the first child of [data-carousel-content]
    getTrack(root) {
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      return content ? content.firstElementChild : null;
    },

    getItems(root) {
      const track = this.getTrack(root);
      if (!track) return [];
      return Array.from(track.querySelectorAll(':scope > ' + this.selectors.item));
    },

    isVertical(root) {
      return root.dataset.orientation === 'vertical';
    },

    // Compute how many full items are visible in the viewport at once
    visibleCount(root) {
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      const items = this.getItems(root);
      if (!content || items.length === 0) return 1;

      const vertical = this.isVertical(root);
      const viewportSize = vertical ? content.offsetHeight : content.offsetWidth;
      const itemSize = vertical ? items[0].offsetHeight : items[0].offsetWidth;

      if (itemSize === 0) return 1;
      return Math.max(1, Math.round(viewportSize / itemSize));
    },

    go(root, direction) {
      const state = getState(root, { index: 0 });
      const items = this.getItems(root);
      if (items.length === 0) return;

      const step = this.visibleCount(root);
      const maxIndex = Math.max(0, items.length - step);

      if (direction === 'next') {
        state.index = Math.min(state.index + step, maxIndex);
      } else {
        state.index = Math.max(state.index - step, 0);
      }

      this.applyTransform(root, state.index);
      this.updateButtons(root);
    },

    applyTransform(root, index) {
      const track = this.getTrack(root);
      const items = this.getItems(root);
      if (!track || items.length === 0) return;

      // Calculate offset based on actual item positions
      const vertical = this.isVertical(root);
      const targetItem = items[Math.min(index, items.length - 1)];
      const trackRect = track.getBoundingClientRect();
      const itemRect = targetItem.getBoundingClientRect();

      const offset = vertical
        ? itemRect.top - trackRect.top
        : itemRect.left - trackRect.left;

      track.style.transition = 'transform 300ms ease';
      track.style.transform = vertical
        ? `translate3d(0, ${-offset}px, 0)`
        : `translate3d(${-offset}px, 0, 0)`;
    },

    updateButtons(root) {
      const state = getState(root, { index: 0 });
      const items = this.getItems(root);
      const step = this.visibleCount(root);
      const maxIndex = Math.max(0, items.length - step);

      const prev = findOwnedPart(root, this.selectors.root, this.selectors.previous);
      const next = findOwnedPart(root, this.selectors.root, this.selectors.next);

      if (prev) prev.disabled = state.index <= 0;
      if (next) next.disabled = state.index >= maxIndex;
      this.updateAccessibility(root, state.index, step);
    },

    updateAccessibility(root, index, visibleCount) {
      const content = findOwnedPart(root, this.selectors.root, this.selectors.content);
      const prev = findOwnedPart(root, this.selectors.root, this.selectors.previous);
      const next = findOwnedPart(root, this.selectors.root, this.selectors.next);
      const items = this.getItems(root);
      const id = ensureContractId(root, 'data-carousel-id', 'carousel');

      if (content && !content.id) content.id = `${id}--viewport`;
      if (prev && !prev.id) prev.id = `${id}--previous`;
      if (next && !next.id) next.id = `${id}--next`;
      if (content) {
        if (prev) prev.setAttribute('aria-controls', content.id);
        if (next) next.setAttribute('aria-controls', content.id);
      }

      items.forEach((item, itemIndex) => {
        if (!item.id) item.id = `${id}--item-${itemIndex + 1}`;
        const inView = itemIndex >= index && itemIndex < index + visibleCount;
        item.dataset.inView = inView ? 'true' : 'false';
        item.setAttribute('aria-hidden', inView ? 'false' : 'true');
        item.setAttribute('aria-label', `${itemIndex + 1} of ${items.length}`);
      });
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        getState(root, { index: 0 });
        requestAnimationFrame(() => this.updateButtons(root));
      });
    },

    handleClick(target, e) {
      const prev = target.closest(this.selectors.previous);
      if (prev) {
        const root = prev.closest(this.selectors.root);
        if (root) {
          e.preventDefault();
          this.go(root, 'prev');
          return true;
        }
      }

      const next = target.closest(this.selectors.next);
      if (next) {
        const root = next.closest(this.selectors.root);
        if (root) {
          e.preventDefault();
          this.go(root, 'next');
          return true;
        }
      }

      return false;
    },

    handleKeydown(e) {
      const root = e.target.closest(this.selectors.root);
      if (!root) return false;

      const vertical = this.isVertical(root);

      if ((!vertical && e.key === 'ArrowLeft') || (vertical && e.key === 'ArrowUp')) {
        e.preventDefault();
        this.go(root, 'prev');
        return true;
      }
      if ((!vertical && e.key === 'ArrowRight') || (vertical && e.key === 'ArrowDown')) {
        e.preventDefault();
        this.go(root, 'next');
        return true;
      }

      return false;
    },
  };

  initializeOnReady(() => Carousel.init());

  // ============================================================
  // CALENDAR COMPONENT
  // ============================================================
  const Calendar = {
    MONTH_NAMES: [
      'January','February','March','April','May','June',
      'July','August','September','October','November','December'
    ],
    WEEKDAY_NAMES: [
      'Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'
    ],
    WEEKDAY_HEADERS: ['Mo','Tu','We','Th','Fr','Sa','Su'],

    isManagedByReact(root) {
      return !!root && root.hasAttribute('data-react-managed-calendar');
    },

    // Only Calendar renderers that explicitly opt in are signal-managed. A
    // plain compound CalendarRoot may legitimately live inside another rsjs
    // island and still relies on this delegated runtime for selection.
    isManagedByRsjs(root) {
      return !!root && root.hasAttribute('data-proa-ui-managed-calendar');
    },

    formatDate(year, month, day) {
      return `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
    },

    formatAriaDate(year, month, day) {
      const weekday = new Date(Date.UTC(year, month - 1, day)).getUTCDay();
      return `${this.WEEKDAY_NAMES[weekday]}, ${this.MONTH_NAMES[month - 1]} ${day}, ${year}`;
    },

    // Navigation owns the visible numeric label for the built-in text-only
    // parts. Custom child markup is preserved unless the author provides a
    // dedicated mutable label descendant.
    updateNavigatedLabel(element, labelSelector, value) {
      const label = element.querySelector(labelSelector);
      if (label) {
        label.textContent = value;
      } else if (element.childElementCount === 0) {
        element.textContent = value;
      }
    },

    updateDayDateMetadata(btn, year, month, day, date, outside, todayDate, usesAriaLabel) {
      if (usesAriaLabel) {
        btn.setAttribute('aria-label', this.formatAriaDate(year, month, day));
      }

      if (!outside && todayDate !== '' && date === todayDate) {
        btn.setAttribute('data-today', 'true');
        btn.setAttribute('aria-current', 'date');
      } else {
        btn.removeAttribute('data-today');
        btn.removeAttribute('aria-current');
      }
    },

    daysInMonth(year, month) {
      return new Date(year, month, 0).getDate();
    },

    // 0=Mon..6=Sun
    dayOfWeek(year, month, day) {
      const d = new Date(year, month - 1, day).getDay(); // 0=Sun..6=Sat
      return (d + 6) % 7;
    },

    clearDaySelectionState(btn) {
      for (const name of this.DAY_SELECTION_ATTRS) {
        btn.removeAttribute(name);
      }
      btn.setAttribute('aria-pressed', 'false');
    },

    setDaySelectionState(btn, state) {
      this.clearDaySelectionState(btn);
      btn.setAttribute('data-state', state);
      if (state === 'selected') {
        btn.setAttribute('data-selected', 'true');
      } else {
        btn.setAttribute(`data-${state}`, 'true');
      }
      btn.setAttribute('aria-pressed', 'true');
    },

    selectDay(btn) {
      const root = btn.closest('[data-calendar]');
      if (!root) return;
      if (this.isManagedByReact(root)) return;
      if (this.isManagedByRsjs(root)) return;

      if (root.dataset.mode === 'range') {
        this.selectRange(root, btn);
        return;
      }

      // Single mode: clear every representation an SSR CalendarDay may have
      // emitted, then write the canonical selected state to the new day.
      this.clearRange(root);
      this.setDaySelectionState(btn, 'selected');
    },

    selectRange(root, btn) {
      const state = getState(root, { rangeStart: null, rangeEnd: null });
      const day = parseInt(btn.getAttribute('data-calendar-day'), 10);
      this.syncRangeStateFromDom(root, state);

      if (state.rangeStart === null || state.rangeEnd !== null) {
        // Start new range
        this.clearRange(root);
        state.rangeStart = day;
        state.rangeEnd = null;
        this.setDaySelectionState(btn, 'selected');
      } else {
        // Complete the range
        let start = state.rangeStart;
        let end = day;
        if (end < start) { const tmp = start; start = end; end = tmp; }
        state.rangeStart = start;
        state.rangeEnd = end;
        this.applyRange(root, start, end);
      }
    },

    syncRangeStateFromDom(root, state) {
      const startBtn = root.querySelector('[data-range-start]:not([data-range-start="false"])');
      const endBtn = root.querySelector('[data-range-end]:not([data-range-end="false"])');
      const selectedBtn = root.querySelector('[data-state="selected"], [data-selected="true"]');

      if (startBtn) {
        state.rangeStart = parseInt(startBtn.getAttribute('data-calendar-day'), 10);
        state.rangeEnd = endBtn
          ? parseInt(endBtn.getAttribute('data-calendar-day'), 10)
          : null;
      } else if (selectedBtn && selectedBtn.getAttribute('data-calendar-day') !== '') {
        state.rangeStart = parseInt(selectedBtn.getAttribute('data-calendar-day'), 10);
        state.rangeEnd = null;
      }
    },

    clearRange(root) {
      if (this.isManagedByRsjs(root)) return;
      root.querySelectorAll('[data-calendar-day]').forEach(btn => {
        this.clearDaySelectionState(btn);
      });
    },

    applyRange(root, start, end) {
      if (this.isManagedByRsjs(root)) return;
      const grid = root.querySelector('[data-calendar-grid]');
      if (!grid) return;
      this.clearRange(root);
      grid.querySelectorAll('[data-calendar-day]:not([data-outside])').forEach(btn => {
        const d = parseInt(btn.getAttribute('data-calendar-day'), 10);

        if (d === start && start === end) {
          this.setDaySelectionState(btn, 'selected');
        } else if (d === start) {
          this.setDaySelectionState(btn, 'range-start');
        } else if (d === end) {
          this.setDaySelectionState(btn, 'range-end');
        } else if (d > start && d < end) {
          this.setDaySelectionState(btn, 'in-range');
        }
      });
    },

    resetDelegatedRangeState(root) {
      if (this.isManagedByRsjs(root)) return;
      const state = getState(root, { rangeStart: null, rangeEnd: null });
      state.rangeStart = null;
      state.rangeEnd = null;
    },

    syncRsjsView(root, year, month) {
      if (!this.isManagedByRsjs(root)) return;
      const control = root.querySelector('[data-calendar-rsjs-view-sync]');
      if (!control) return;

      const viewYm = year * 100 + month;
      control.dispatchEvent(new MouseEvent('click', {
        bubbles: true,
        detail: viewYm,
      }));
    },

    canNavigateGrid(root) {
      if (!root || !root.hasAttribute('data-calendar-compound')) return true;
      const grid = root.querySelector('[data-calendar-grid]');
      if (grid && grid.children.length === this.CELL_COUNT) {
        let allDays = true;
        for (const child of grid.children) {
          if (!child.matches('[data-calendar-day]')) {
            allDays = false;
            break;
          }
        }
        if (allDays) return true;
      }
      console.warn(
        'Proa Calendar: compound month navigation requires exactly 42 direct CalendarDay children.'
      );
      return false;
    },

    navigate(root, delta) {
      if (!this.canNavigateGrid(root)) return;
      let month = parseInt(root.dataset.month, 10);
      let year = parseInt(root.dataset.year, 10);
      month += delta;
      if (month < 1) { month = 12; year--; }
      if (month > 12) { month = 1; year++; }
      root.dataset.month = month;
      root.dataset.year = year;
      this.rebuildGrid(root, year, month);
    },

    CELL_COUNT: 42,
    // Every DOM representation of CalendarDay selection. These are cleared
    // together for non-rsjs calendars so compound-part SSR state cannot remain
    // stale after a browser selection or month change.
    DAY_SELECTION_ATTRS: [
      'data-state',
      'data-selected',
      'data-range-start',
      'data-range-end',
      'data-in-range',
      'aria-selected',
    ],

    // Attributes that can correspond to state-specific classes in legacy
    // variable-length grids. False-valued rsjs attrs are not active states.
    DAY_VISUAL_STATE_ATTRS: [
      'data-state',
      'data-selected',
      'data-range-start',
      'data-range-end',
      'data-in-range',
      'data-today',
      'data-outside',
    ],

    hasVisualDayState(btn) {
      if (btn.disabled) return true;
      return this.DAY_VISUAL_STATE_ATTRS.some(name => {
        const value = btn.getAttribute(name);
        return value !== null && value !== 'false';
      });
    },

    mostFrequentDayClass(dayButtons, neutralOnly) {
      const counts = new Map();
      let bestClass = null;
      let bestCount = 0;

      for (const btn of dayButtons) {
        if (neutralOnly && this.hasVisualDayState(btn)) continue;

        const className = btn.getAttribute('class') || '';
        const count = (counts.get(className) || 0) + 1;
        counts.set(className, count);
        if (
          count > bestCount ||
          (count === bestCount && (bestClass === null || className.length < bestClass.length))
        ) {
          bestClass = className;
          bestCount = count;
        }
      }

      return bestClass;
    },

    staticDayClass(grid) {
      const dayButtons = grid.querySelectorAll('[data-calendar-day]');
      const neutralClass = this.mostFrequentDayClass(dayButtons, true);
      return neutralClass !== null
        ? neutralClass
        : (this.mostFrequentDayClass(dayButtons, false) || '');
    },

    // Grid geometry for a month, shared by both rebuild paths.
    gridLayout(root, year, month) {
      const dim = this.daysInMonth(year, month);
      const mondayFirstDow = this.dayOfWeek(year, month, 1);
      const firstDow = root.dataset.weekStart === 'sunday'
        ? (mondayFirstDow + 1) % 7
        : mondayFirstDow;
      const prevMonth = month === 1 ? 12 : month - 1;
      const prevYear = month === 1 ? year - 1 : year;
      return {
        dim,
        firstDow,
        prevMonth,
        prevYear,
        prevDim: this.daysInMonth(prevYear, prevMonth),
        nextMonth: month === 12 ? 1 : month + 1,
        nextYear: month === 12 ? year + 1 : year,
      };
    },

    // Which (year, month, day) a fixed grid slot shows for the given month.
    cellAt(layout, year, month, idx) {
      if (idx < layout.firstDow) {
        return {
          year: layout.prevYear,
          month: layout.prevMonth,
          day: layout.prevDim - layout.firstDow + idx + 1,
          outside: true,
        };
      }
      if (idx < layout.firstDow + layout.dim) {
        return { year, month, day: idx - layout.firstDow + 1, outside: false };
      }
      return {
        year: layout.nextYear,
        month: layout.nextMonth,
        day: idx - layout.firstDow - layout.dim + 1,
        outside: true,
      };
    },

    /**
     * The `data-date` of the cell the server marked as "today", or '' when the
     * calendar has no today ring. Captured before the first month change so
     * navigating away and back restores it.
     */
    hydrationToday(grid) {
      if (grid.dataset.calendarTodayDate === undefined) {
        const btn = grid.querySelector(
          '[data-calendar-day][data-today]:not([data-today="false"])'
        );
        grid.dataset.calendarTodayDate = btn ? (btn.getAttribute('data-date') || '') : '';
      }
      return grid.dataset.calendarTodayDate;
    },

    /**
     * The earliest selectable `data-date`, or '' when the calendar has no
     * `disabled_before`. Derived from the hydration-time grid: a min date only
     * exists if some in-month cell shipped disabled, otherwise every month
     * would look fully disabled after navigating backwards.
     */
    hydrationMinDate(grid) {
      if (grid.dataset.calendarMinDate === undefined) {
        const cells = Array.from(grid.querySelectorAll('[data-calendar-day]:not([data-outside])'));
        const hasDisabled = cells.some(btn => btn.disabled);
        const firstEnabled = cells.find(btn => !btn.disabled);
        grid.dataset.calendarMinDate = hasDisabled && firstEnabled
          ? (firstEnabled.getAttribute('data-date') || '')
          : '';
      }
      return grid.dataset.calendarMinDate;
    },

    /**
     * Month navigation for a fixed six-week grid: update the existing cells
     * instead of replacing them.
     *
     * Node identity matters. rsjs binds its reactive attributes to the exact
     * button elements present at hydration time, so blowing the grid away with
     * `innerHTML = ''` would leave the island updating detached nodes and the
     * new month permanently inert. Mutating in place keeps every binding live.
     */
    updateCellsInPlace(root, grid, year, month) {
      const layout = this.gridLayout(root, year, month);
      const rsjs = this.isManagedByRsjs(root);
      // Read before the loop mutates anything: on the first month change these
      // still describe the server-rendered grid.
      const todayDate = this.hydrationToday(grid);
      const minDate = this.hydrationMinDate(grid);
      const cells = grid.children;
      for (let idx = 0; idx < cells.length; idx++) {
        const btn = cells[idx];
        const cell = this.cellAt(layout, year, month, idx);
        const date = this.formatDate(cell.year, cell.month, cell.day);
        // ISO dates compare correctly as strings.
        const beforeMin = !cell.outside && minDate !== '' && date < minDate;
        this.updateNavigatedLabel(
          btn,
          '[data-calendar-day-label]',
          String(cell.day),
        );
        btn.setAttribute('data-date', date);
        btn.disabled = cell.outside || beforeMin;
        if (cell.outside) {
          btn.setAttribute('data-outside', 'true');
          btn.setAttribute('data-calendar-day', '');
        } else {
          btn.removeAttribute('data-outside');
          btn.setAttribute('data-calendar-day', String(cell.day));
        }
        this.updateDayDateMetadata(
          btn,
          cell.year,
          cell.month,
          cell.day,
          date,
          cell.outside,
          todayDate,
          btn.hasAttribute('aria-label'),
        );
        // A non-island calendar keeps its selection in proa.js state, which is
        // day-of-month only and therefore meaningless in another month; clear
        // what it rendered. An island's selection is a full date, so its own
        // bindings repaint these correctly and must not be stomped here.
        if (!rsjs) {
          this.clearDaySelectionState(btn);
        }
      }
    },

    rebuildGrid(root, year, month) {
      // Update heading
      const heading = root.querySelector('[data-calendar-heading]');
      if (heading) {
        this.updateNavigatedLabel(
          heading,
          '[data-calendar-heading-label]',
          this.MONTH_NAMES[month - 1] + ' ' + year,
        );
      }

      const grid = root.querySelector('[data-calendar-grid]');
      if (!grid) return;

      // Delegated range state contains day-of-month values, so it cannot be
      // carried into another month. rsjs calendars keep full YYYYMMDD values
      // in their own signals and are intentionally left alone here.
      this.resetDelegatedRangeState(root);

      if (grid.children.length === this.CELL_COUNT) {
        this.updateCellsInPlace(root, grid, year, month);
        return;
      }

      // This legacy variable-length-grid fallback must create fresh nodes.
      // Recover the base recipe class from the modal neutral day rather than
      // copying a possibly selected/outside/disabled first cell. Visual state
      // still comes exclusively from the attributes assigned below.
      const staticDayClass = this.staticDayClass(grid);
      const todayDate = this.hydrationToday(grid);
      const usesAriaLabel = !!grid.querySelector('[data-calendar-day][aria-label]');
      const rsjs = this.isManagedByRsjs(root);
      grid.innerHTML = '';

      const dim = this.daysInMonth(year, month);
      const mondayFirstDow = this.dayOfWeek(year, month, 1);
      const firstDow = root.dataset.weekStart === 'sunday'
        ? (mondayFirstDow + 1) % 7
        : mondayFirstDow;

      // Previous month
      const prevMonth = month === 1 ? 12 : month - 1;
      const prevYear = month === 1 ? year - 1 : year;
      const prevDim = this.daysInMonth(prevYear, prevMonth);

      // Leading outside days
      for (let i = 0; i < firstDow; i++) {
        const d = prevDim - firstDow + i + 1;
        const date = this.formatDate(prevYear, prevMonth, d);
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.setAttribute('data-slot', 'calendar-day');
        btn.setAttribute('data-calendar-day', '');
        btn.setAttribute('data-date', date);
        btn.setAttribute('data-outside', 'true');
        btn.disabled = true;
        btn.className = staticDayClass;
        btn.textContent = d;
        this.updateDayDateMetadata(
          btn, prevYear, prevMonth, d, date, true, todayDate, usesAriaLabel
        );
        if (!rsjs) btn.setAttribute('aria-pressed', 'false');
        grid.appendChild(btn);
      }

      // Current month days
      for (let d = 1; d <= dim; d++) {
        const date = this.formatDate(year, month, d);
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.setAttribute('data-slot', 'calendar-day');
        btn.setAttribute('data-calendar-day', d);
        btn.setAttribute('data-date', date);
        btn.className = staticDayClass;
        btn.textContent = d;
        this.updateDayDateMetadata(
          btn, year, month, d, date, false, todayDate, usesAriaLabel
        );
        if (!rsjs) btn.setAttribute('aria-pressed', 'false');
        grid.appendChild(btn);
      }

      // Trailing outside days
      const total = firstDow + dim;
      const rows = total > 35 ? 42 : 35;
      const trailing = rows - total;
      const nextMonth = month === 12 ? 1 : month + 1;
      const nextYear = month === 12 ? year + 1 : year;
      for (let d = 1; d <= trailing; d++) {
        const date = this.formatDate(nextYear, nextMonth, d);
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.setAttribute('data-slot', 'calendar-day');
        btn.setAttribute('data-calendar-day', '');
        btn.setAttribute('data-date', date);
        btn.setAttribute('data-outside', 'true');
        btn.disabled = true;
        btn.className = staticDayClass;
        btn.textContent = d;
        this.updateDayDateMetadata(
          btn, nextYear, nextMonth, d, date, true, todayDate, usesAriaLabel
        );
        if (!rsjs) btn.setAttribute('aria-pressed', 'false');
        grid.appendChild(btn);
      }

    },

    navigateToDropdownValues(root) {
      const monthSelect = root.querySelector('[data-calendar-month-select]');
      const yearSelect = root.querySelector('[data-calendar-year-select]');
      if (!monthSelect || !yearSelect) return;
      if (!this.canNavigateGrid(root)) {
        monthSelect.value = root.dataset.month;
        yearSelect.value = root.dataset.year;
        return;
      }
      const month = parseInt(monthSelect.value, 10);
      const year = parseInt(yearSelect.value, 10);
      root.dataset.month = month;
      root.dataset.year = year;
      this.rebuildGrid(root, year, month);
      this.syncRsjsView(root, year, month);
    },

    handleChange(target) {
      if (target.matches('[data-calendar-month-select], [data-calendar-year-select]')) {
        const root = target.closest('[data-calendar]');
        if (this.isManagedByReact(root)) return false;
        if (root) this.navigateToDropdownValues(root);
        return true;
      }
      return false;
    },

    handleClick(target, e) {
      // Nav buttons
      const prev = target.closest('[data-calendar-prev]');
      if (prev) {
        const root = prev.closest('[data-calendar]');
        if (this.isManagedByReact(root)) return false;
        if (root) this.navigate(root, -1);
        return true;
      }
      const next = target.closest('[data-calendar-next]');
      if (next) {
        const root = next.closest('[data-calendar]');
        if (this.isManagedByReact(root)) return false;
        if (root) this.navigate(root, 1);
        return true;
      }

      // Day selection
      const dayBtn = target.closest('[data-calendar-day]');
      if (dayBtn && !dayBtn.disabled && dayBtn.getAttribute('data-calendar-day') !== '') {
        const root = dayBtn.closest('[data-calendar]');
        if (this.isManagedByReact(root)) return false;
        if (this.isManagedByRsjs(root)) return false;
        this.selectDay(dayBtn);
        return true;
      }

      return false;
    },

    handleKeydown(e) {
      const target = e.target;
      if (!target || !target.closest) return false;

      const dayBtn = target.closest('[data-calendar-day]');
      if (!dayBtn) return false;

      const root = dayBtn.closest('[data-calendar]');
      if (!root) return false;
      if (this.isManagedByReact(root)) return false;

      const grid = root.querySelector('[data-calendar-grid]');
      if (!grid) return false;

      const days = Array.from(grid.querySelectorAll('[data-calendar-day]:not([data-outside])'));
      const idx = days.indexOf(dayBtn);
      if (idx < 0) return false;

      let nextIdx = idx;
      if (e.key === 'ArrowRight') nextIdx = idx + 1;
      else if (e.key === 'ArrowLeft') nextIdx = idx - 1;
      else if (e.key === 'ArrowDown') nextIdx = idx + 7;
      else if (e.key === 'ArrowUp') nextIdx = idx - 7;
      else if (e.key === 'Enter' || e.key === ' ') {
        // RSJS-driven calendars get selection from the island's click
        // handler; let the browser's native button activation fire it.
        if (this.isManagedByRsjs(root)) return false;
        e.preventDefault();
        this.selectDay(dayBtn);
        return true;
      }
      else return false;

      e.preventDefault();
      if (nextIdx >= 0 && nextIdx < days.length) {
        days[nextIdx].focus();
      }
      return true;
    },
  };

  // ============================================================
  // TREE VIEW COMPONENT
  // ============================================================
  const TreeViewHandler = {
    selectors: {
      root: '[data-tree-view]',
      tree: '[data-tree-view-tree]',
      node: '[data-tree-node]',
      branch: '[data-part="branch"]',
      branchControl: '[data-part="branch"][data-tree-node]',
      branchControlPart: '[data-part="branch-control"]',
      branchContent: '[data-part="branch-content"]',
    },

    ownedNodes(root) {
      return Array.from(root.querySelectorAll(this.selectors.node))
        .filter(node => node.closest(this.selectors.root) === root);
    },

    ownedTree(root) {
      for (const tree of root.querySelectorAll(this.selectors.tree)) {
        if (tree.closest(this.selectors.root) === root) return tree;
      }
      return null;
    },

    init() {
      document.querySelectorAll(this.selectors.root).forEach(root => {
        const baseId = ensureContractId(root, 'data-tree-view-id', 'tree-view');
        const tree = this.ownedTree(root);
        if (!tree) return;

        const label = Array.from(root.querySelectorAll(
          '[data-scope="tree-view"][data-part="label"]'
        ))
          .find(part => part.closest(this.selectors.root) === root);
        if (!tree.id) tree.id = `${baseId}--tree`;
        if (label) {
          if (!label.id) label.id = `${baseId}--label`;
          if (!tree.hasAttribute('aria-label')) {
            tree.setAttribute('aria-labelledby', label.id);
          }
        } else if (!tree.hasAttribute('aria-label')) {
          tree.setAttribute('aria-label', 'Tree view');
        }

        const nodes = this.ownedNodes(root);
        nodes.forEach((node, index) => {
          if (!node.id) node.id = `${baseId}--node-${index}`;
          node.tabIndex = -1;
          const branch = node.matches(this.selectors.branchControl) ? node : null;
          if (branch) {
            const content = Array.from(branch.children)
              .find(child => child.matches?.(this.selectors.branchContent));
            if (content) {
              if (!content.id) content.id = `${node.id}--content`;
              node.setAttribute('aria-controls', content.id);
              const open = node.dataset.state === 'open'
                || branch.dataset.state === 'open';
              this.setBranchOpen(root, node, open, false);
            }
          }
        });

        let active = nodes.find(node => node.dataset.focus === 'true'
          && this.isVisible(root, node)
          && !this.isDisabled(node));
        if (!active && tree.getAttribute('aria-activedescendant')) {
          const activeId = tree.getAttribute('aria-activedescendant');
          active = nodes.find(node => node.id === activeId
            && this.isVisible(root, node)
            && !this.isDisabled(node));
        }
        if (!active) {
          active = this.visibleEnabledNodes(root)[0] || null;
        }
        this.setActive(root, active, false);
        this.updateSelectionSummary(root);
      });
    },

    activeRoot() {
      const active = document.activeElement;
      return active?.closest?.(this.selectors.root) || null;
    },

    isDisabled(node) {
      return node.getAttribute('aria-disabled') === 'true'
        || node.dataset.disabled === 'true';
    },

    isVisible(root, node) {
      if (!node || node.closest(this.selectors.root) !== root) return false;
      let ancestor = node.parentElement;
      while (ancestor && ancestor !== root) {
        if (ancestor.matches?.(this.selectors.branchContent)
          && (ancestor.hidden || ancestor.dataset.state === 'closed')) {
          return false;
        }
        ancestor = ancestor.parentElement;
      }
      return true;
    },

    visibleEnabledNodes(root) {
      return this.ownedNodes(root)
        .filter(node => this.isVisible(root, node) && !this.isDisabled(node));
    },

    activeNode(root) {
      const tree = this.ownedTree(root);
      if (!tree) return null;
      const id = tree.getAttribute('aria-activedescendant');
      const nodes = this.ownedNodes(root);
      return nodes.find(node => node.id === id)
        || nodes.find(node => node.dataset.focus === 'true')
        || this.visibleEnabledNodes(root)[0]
        || null;
    },

    setActive(root, node, scroll = true) {
      const tree = this.ownedTree(root);
      if (!tree) return;
      this.ownedNodes(root).forEach(candidate => {
        const token = candidate === node ? 'true' : 'false';
        candidate.dataset.focus = token;
        const control = this.branchControlPart(candidate);
        if (control) control.dataset.focus = token;
      });
      if (!node) {
        tree.removeAttribute('aria-activedescendant');
        return;
      }
      tree.setAttribute('aria-activedescendant', node.id);
      if (scroll && document.activeElement === tree) {
        node.scrollIntoView?.({ block: 'nearest' });
      }
    },

    nodeByValue(root, value) {
      return this.ownedNodes(root)
        .find(node => node.dataset.value === value) || null;
    },

    branchControlPart(node) {
      if (!node?.matches?.(this.selectors.branchControl)) return null;
      return Array.from(node.children)
        .find(child => child.matches?.(this.selectors.branchControlPart)) || null;
    },

    branchContent(node) {
      const branch = node?.closest?.(this.selectors.branch);
      if (!branch) return null;
      return Array.from(branch.children)
        .find(child => child.matches?.(this.selectors.branchContent)) || null;
    },

    setBranchOpen(root, node, open, preserveActive = true) {
      if (!node?.matches?.(this.selectors.branchControl) || this.isDisabled(node)) {
        return false;
      }
      const branch = node.closest(this.selectors.branch);
      const content = this.branchContent(node);
      if (!branch || !content) return false;
      const state = open ? 'open' : 'closed';
      branch.dataset.state = state;
      node.dataset.state = state;
      node.setAttribute('aria-expanded', open ? 'true' : 'false');
      const control = this.branchControlPart(node);
      if (control) control.dataset.state = state;
      content.dataset.state = state;
      content.hidden = !open;
      for (const part of branch.querySelectorAll(
        '[data-part="branch-trigger"], [data-part="branch-indicator"], [data-part="branch-text"]'
      )) {
        if (part.closest(this.selectors.branch) === branch) {
          part.dataset.state = state;
        }
      }
      if (!open && preserveActive) {
        const active = this.activeNode(root);
        if (active && content.contains(active)) this.setActive(root, node);
      }
      return true;
    },

    toggleBranch(root, node) {
      return this.setBranchOpen(root, node, node.dataset.state !== 'open');
    },

    setSelected(node, selected) {
      const token = selected ? 'true' : 'false';
      node.dataset.selected = token;
      node.dataset.selectionState = selected ? 'selected' : 'unselected';
      node.setAttribute('aria-selected', token);
      const branch = node.closest(this.selectors.branch);
      if (branch && node.matches(this.selectors.branchControl)) {
        branch.dataset.selected = token;
        branch.dataset.selectionState = selected ? 'selected' : 'unselected';
        const control = this.branchControlPart(node);
        if (control) {
          control.dataset.selected = token;
          control.dataset.selectionState = selected ? 'selected' : 'unselected';
        }
      }
      for (const part of node.querySelectorAll(
        '[data-part="branch-text"], [data-part="item-text"], [data-part="item-indicator"]'
      )) {
        if (part.closest(this.selectors.node) === node) {
          part.dataset.selected = token;
        }
      }
    },

    selectNode(root, node, fromClick = false) {
      if (!node || this.isDisabled(node)
        || root.dataset.disabled === 'true') return false;
      const nodes = this.ownedNodes(root);
      if (root.dataset.selectionMode === 'multiple') {
        this.setSelected(node, node.getAttribute('aria-selected') !== 'true');
      } else {
        nodes.forEach(candidate => this.setSelected(candidate, candidate === node));
      }
      this.setActive(root, node);
      if (fromClick
        && root.dataset.expandOnClick !== 'false'
        && node.matches(this.selectors.branchControl)) {
        this.toggleBranch(root, node);
      }
      this.updateSelectionSummary(root);
      return true;
    },

    updateSelectionSummary(root) {
      const selected = this.ownedNodes(root)
        .filter(node => node.getAttribute('aria-selected') === 'true');
      root.dataset.selectedCount = String(selected.length);
      if (root.dataset.selectionMode === 'single') {
        if (selected[0]) root.dataset.value = selected[0].dataset.value || '';
        else delete root.dataset.value;
      }
    },

    move(root, offset, toggleSelection = false) {
      const visible = this.visibleEnabledNodes(root);
      if (!visible.length) return false;
      const current = this.activeNode(root);
      const currentIndex = visible.indexOf(current);
      const nextIndex = Math.max(
        0,
        Math.min(visible.length - 1, currentIndex + offset)
      );
      const next = visible[nextIndex];
      this.setActive(root, next);
      if (toggleSelection && root.dataset.selectionMode === 'multiple') {
        this.setSelected(next, next.getAttribute('aria-selected') !== 'true');
        this.updateSelectionSummary(root);
      }
      return true;
    },

    expandOrChild(root) {
      const node = this.activeNode(root);
      if (!node?.matches?.(this.selectors.branchControl)) return false;
      if (node.dataset.state !== 'open') {
        return this.setBranchOpen(root, node, true);
      }
      const visible = this.visibleEnabledNodes(root);
      const index = visible.indexOf(node);
      const child = visible[index + 1];
      if (child
        && Number(child.dataset.depth) === Number(node.dataset.depth) + 1) {
        this.setActive(root, child);
      }
      return true;
    },

    collapseOrParent(root) {
      const node = this.activeNode(root);
      if (!node) return false;
      if (node.matches(this.selectors.branchControl)
        && node.dataset.state === 'open') {
        return this.setBranchOpen(root, node, false);
      }
      const parentContent = node.parentElement?.closest?.(this.selectors.branchContent);
      const parentBranch = parentContent?.parentElement;
      const parentNode = parentBranch
        ? Array.from(parentBranch.children)
          .find(child => child.matches?.(this.selectors.branchControl))
        : null;
      if (parentNode) this.setActive(root, parentNode);
      return true;
    },

    moveBoundary(root, last) {
      const visible = this.visibleEnabledNodes(root);
      const node = last ? visible[visible.length - 1] : visible[0];
      if (node) this.setActive(root, node);
      return !!node;
    },

    expandSiblings(root) {
      const active = this.activeNode(root);
      if (!active) return false;
      const depth = active.dataset.depth;
      const parentContent = active.parentElement?.closest?.(this.selectors.branchContent);
      for (const node of this.ownedNodes(root)) {
        if (!node.matches(this.selectors.branchControl)
          || node.dataset.depth !== depth
          || node.parentElement?.closest?.(this.selectors.branchContent) !== parentContent) {
          continue;
        }
        this.setBranchOpen(root, node, true, false);
      }
      return true;
    },

    selectAll(root) {
      if (root.dataset.selectionMode !== 'multiple'
        || root.dataset.disabled === 'true') return false;
      const nodes = this.ownedNodes(root).filter(node => !this.isDisabled(node));
      nodes.forEach(node => this.setSelected(node, true));
      this.updateSelectionSummary(root);
      return nodes.length > 0;
    },

    typeahead(root, key) {
      if (typeof key !== 'string'
        || key.length !== 1
        || /\s/.test(key)) return false;
      const state = getState(root, { typeahead: '', typeaheadTimer: null });
      if (state.typeaheadTimer) clearTimeout(state.typeaheadTimer);
      state.typeahead += key.toLocaleLowerCase();
      state.typeaheadTimer = setTimeout(() => {
        state.typeahead = '';
        state.typeaheadTimer = null;
      }, 500);

      const visible = this.visibleEnabledNodes(root);
      const active = this.activeNode(root);
      const start = Math.max(0, visible.indexOf(active) + 1);
      for (let offset = 0; offset < visible.length; offset += 1) {
        const node = visible[(start + offset) % visible.length];
        const text = node.querySelector(
          '[data-part="branch-text"], [data-part="item-text"]'
        )?.textContent?.trim().toLocaleLowerCase() || '';
        if (text.startsWith(state.typeahead)) {
          this.setActive(root, node);
          return true;
        }
      }
      return false;
    },

    selectActive(root) {
      return this.selectNode(root, this.activeNode(root), false);
    },

    handleClick(target, event) {
      const action = target.closest?.('[data-tree-action]');
      if (!action) return false;
      const root = action.closest(this.selectors.root);
      if (!root || root.hasAttribute('data-proa-ui-managed-tree-view')) return false;
      const tree = this.ownedTree(root);
      const node = action.closest(this.selectors.node);
      if (!tree || !node) return false;
      tree.focus();
      event.preventDefault();
      if (action.dataset.treeAction === 'toggle') {
        this.toggleBranch(root, node);
      } else {
        this.selectNode(root, node, true);
      }
      return true;
    },

    handleKeydown(event) {
      const tree = event.target?.closest?.(this.selectors.tree);
      if (!tree) return false;
      const root = tree.closest(this.selectors.root);
      if (!root || root.hasAttribute('data-proa-ui-managed-tree-view')) return false;
      return this.handleKey(root, event.key, event);
    },

    handleKey(root, key, event = null) {
      if (root.dataset.disabled === 'true') return false;
      let handled = true;
      if (key === 'ArrowDown') this.move(root, 1, !!event?.shiftKey);
      else if (key === 'ArrowUp') this.move(root, -1, !!event?.shiftKey);
      else if (key === 'ArrowRight') this.expandOrChild(root);
      else if (key === 'ArrowLeft') this.collapseOrParent(root);
      else if (key === 'Home') this.moveBoundary(root, false);
      else if (key === 'End') this.moveBoundary(root, true);
      else if (key === 'Enter' || key === ' ') this.selectActive(root);
      else if (key === '*') this.expandSiblings(root);
      else if ((event?.metaKey || event?.ctrlKey)
        && key.toLocaleLowerCase() === 'a') this.selectAll(root);
      else handled = this.typeahead(root, key);
      if (handled) event?.preventDefault();
      return handled;
    },

    handleCustom(name, detail) {
      const root = this.activeRoot();
      if (!root || !root.hasAttribute('data-proa-ui-managed-tree-view')) return;
      if (name === 'proa:tree-toggle') {
        this.toggleBranch(root, this.nodeByValue(root, detail));
      } else if (name === 'proa:tree-select') {
        this.selectNode(root, this.nodeByValue(root, detail), true);
      } else if (name === 'proa:tree-next') {
        this.move(root, 1);
      } else if (name === 'proa:tree-previous') {
        this.move(root, -1);
      } else if (name === 'proa:tree-shift-next') {
        this.move(root, 1, true);
      } else if (name === 'proa:tree-shift-previous') {
        this.move(root, -1, true);
      } else if (name === 'proa:tree-expand-or-child') {
        this.expandOrChild(root);
      } else if (name === 'proa:tree-collapse-or-parent') {
        this.collapseOrParent(root);
      } else if (name === 'proa:tree-first') {
        this.moveBoundary(root, false);
      } else if (name === 'proa:tree-last') {
        this.moveBoundary(root, true);
      } else if (name === 'proa:tree-select-active') {
        this.selectActive(root);
      } else if (name === 'proa:tree-expand-siblings') {
        this.expandSiblings(root);
      } else if (name === 'proa:tree-select-all') {
        this.selectAll(root);
      } else if (name === 'proa:tree-typeahead') {
        this.typeahead(root, detail);
      }
    },
  };

  initializeOnReady(() => TreeViewHandler.init());

  for (const eventName of [
    'proa:tree-toggle',
    'proa:tree-select',
    'proa:tree-next',
    'proa:tree-previous',
    'proa:tree-shift-next',
    'proa:tree-shift-previous',
    'proa:tree-expand-or-child',
    'proa:tree-collapse-or-parent',
    'proa:tree-first',
    'proa:tree-last',
    'proa:tree-select-active',
    'proa:tree-expand-siblings',
    'proa:tree-select-all',
    'proa:tree-typeahead',
  ]) {
    document.addEventListener(eventName, event => {
      TreeViewHandler.handleCustom(eventName, event.detail);
    });
  }

  // ============================================================
  // CONTROLLED LISTBOX FOCUS BRIDGE
  // ============================================================
  // RSJS owns the controlled value and roving tabindex. Its current loop
  // contract cannot hold a node ref for each repeated option, so this bridge
  // performs only the matching DOM focus call after an Arrow/Home/End key.
  const ControlledListboxFocus = {
    selectors: {
      root: '[data-controlled-listbox]',
      option: '[data-scope="listbox"][data-part="item"]',
    },

    handleKeydown(event) {
      const attribute = {
        ArrowDown: 'data-next-value',
        ArrowUp: 'data-previous-value',
        Home: 'data-first-value',
        End: 'data-last-value',
      }[event.key];
      if (!attribute) return false;

      const option = event.target?.closest?.(this.selectors.option);
      const root = option?.closest?.(this.selectors.root);
      if (!option || !root || option.disabled) return false;

      const value = option.getAttribute(attribute);
      if (!value) return false;
      const target = Array.from(root.querySelectorAll(this.selectors.option))
        .find(candidate => candidate.closest(this.selectors.root) === root
          && candidate.dataset.value === value
          && !candidate.disabled);
      if (!target) return false;

      target.focus();
      return false;
    },
  };

  // ============================================================
  // CODE COPY HELPER
  // ============================================================
  // CodeBlock renders its copy trigger on the server, and catalog install
  // rows can opt into the same behavior with `data-copy-text`. Keep this as a
  // delegated enhancement so newly rendered Turbo content works without an
  // initializer or per-button listeners.
  const CodeCopyHandler = {
    feedbackDuration: 1600,
    feedback: new WeakMap(),
    activeButtons: new Set(),

    buttonFor(target) {
      const element = target?.nodeType === 1 ? target : target?.parentElement;
      return element?.closest?.('[data-code-copy]') || null;
    },

    textFor(button) {
      if (button.hasAttribute('data-copy-text')) {
        return button.getAttribute('data-copy-text') || '';
      }

      const selector = button.getAttribute('data-copy-target');
      if (selector) {
        try {
          return document.querySelector(selector)?.textContent ?? null;
        } catch (_) {
          return null;
        }
      }

      const block = button.closest('[data-code-block]');
      return block?.querySelector('pre code')?.textContent ?? null;
    },

    legacyWrite(text) {
      return new Promise((resolve, reject) => {
        if (!document.body || typeof document.execCommand !== 'function') {
          reject(new Error('clipboard unavailable'));
          return;
        }

        const active = document.activeElement;
        const textarea = document.createElement('textarea');
        textarea.value = text;
        textarea.setAttribute('readonly', '');
        textarea.setAttribute('aria-hidden', 'true');
        textarea.setAttribute('tabindex', '-1');
        textarea.style.position = 'fixed';
        textarea.style.top = '-1000px';
        textarea.style.left = '-1000px';
        document.body.appendChild(textarea);
        textarea.select();
        textarea.setSelectionRange(0, textarea.value.length);

        try {
          if (document.execCommand('copy')) resolve();
          else reject(new Error('copy failed'));
        } catch (error) {
          reject(error);
        } finally {
          textarea.remove();
          active?.focus?.({ preventScroll: true });
        }
      });
    },

    write(text) {
      if (
        window.navigator &&
        navigator.clipboard &&
        typeof navigator.clipboard.writeText === 'function' &&
        window.isSecureContext !== false
      ) {
        try {
          return Promise.resolve(navigator.clipboard.writeText(text))
            .catch(() => this.legacyWrite(text));
        } catch (_) {
          return this.legacyWrite(text);
        }
      }
      return this.legacyWrite(text);
    },

    remember(button) {
      const label = button.querySelector('[data-copy-label]') || button;
      const state = {
        label,
        labelHtml: label.innerHTML,
        ariaLabel: button.getAttribute('aria-label'),
        title: button.getAttribute('title'),
        ariaLive: button.getAttribute('aria-live'),
        copyState: button.getAttribute('data-copy-state'),
        timer: null,
      };
      this.feedback.set(button, state);
      this.activeButtons.add(button);
      return state;
    },

    restoreAttribute(element, name, value) {
      if (value == null) element.removeAttribute(name);
      else element.setAttribute(name, value);
    },

    reset(button) {
      const state = this.feedback.get(button);
      if (!state) return;
      if (state.timer) clearTimeout(state.timer);
      state.label.innerHTML = state.labelHtml;
      this.restoreAttribute(button, 'aria-label', state.ariaLabel);
      this.restoreAttribute(button, 'title', state.title);
      this.restoreAttribute(button, 'aria-live', state.ariaLive);
      this.restoreAttribute(button, 'data-copy-state', state.copyState);
      this.feedback.delete(button);
      this.activeButtons.delete(button);
    },

    resetAll() {
      Array.from(this.activeButtons).forEach(button => this.reset(button));
    },

    showFeedback(button, kind) {
      this.reset(button);
      const state = this.remember(button);
      const succeeded = kind === 'success';
      const visibleLabel = succeeded ? 'Copied' : 'Copy failed';
      const accessibleLabel = succeeded ? 'Copied to clipboard' : 'Unable to copy';

      button.setAttribute('data-copy-state', kind);
      button.setAttribute('aria-label', accessibleLabel);
      button.setAttribute('title', accessibleLabel);
      button.setAttribute('aria-live', 'polite');
      state.label.textContent = visibleLabel;
      state.timer = setTimeout(() => this.reset(button), this.feedbackDuration);
    },

    copy(button) {
      const text = this.textFor(button);
      if (text == null) {
        this.showFeedback(button, 'error');
        return;
      }
      this.write(text)
        .then(() => this.showFeedback(button, 'success'))
        .catch(() => this.showFeedback(button, 'error'));
    },

    handleClick(target, event) {
      const button = this.buttonFor(target);
      if (!button) return false;
      event.preventDefault();
      if (button.disabled || button.getAttribute('aria-disabled') === 'true') {
        return true;
      }
      this.copy(button);
      return true;
    },
  };

  // Turbo reuses the document and may reconcile the head more than once. The
  // global guard keeps exactly one delegated listener alive, while delegation
  // itself makes every subsequently rendered copy trigger work immediately.
  if (!window.__proaCodeCopyBound) {
    window.__proaCodeCopyBound = true;
    document.addEventListener('click', event => {
      CodeCopyHandler.handleClick(event.target, event);
    });
    document.addEventListener('proa:before-render', () => CodeCopyHandler.resetAll());
    document.addEventListener('turbo:before-cache', () => {
      CodeCopyHandler.resetAll();
    });
  }

  // ============================================================
  // TAGS INPUT COMPONENT
  // ============================================================
  const TagsInput = {
    rootFor(target) {
      const root = target.closest?.('[data-tags-input]');
      // RSJS-controlled instances own their callbacks and DOM independently.
      return root && !root.hasAttribute('data-controlled-tags-input') ? root : null;
    },

    parts(root, part) {
      return Array.from(root.querySelectorAll(`[data-slot="tags-input-${part}"]`))
        .filter(element => element.closest('[data-tags-input]') === root);
    },

    actionsDisabled(root) {
      return root.dataset.disabled === 'true' || root.dataset.readonly === 'true';
    },

    removable(item) {
      return item.dataset.disabled !== 'true' &&
        !item.querySelector('[data-slot="tags-input-item-delete-trigger"]')?.disabled;
    },

    removeItem(root, item) {
      if (!item || item.closest('[data-tags-input]') !== root || this.actionsDisabled(root) || !this.removable(item)) return false;
      // The static renderer submits values through separate repeated inputs.
      // Remove one matching value, including when labels and values differ.
      const hidden = this.parts(root, 'hidden-input').find(input => input.value === item.dataset.value);
      hidden?.remove();
      item.remove();
      return true;
    },

    commit(root, input) {
      if (this.actionsDisabled(root) || input.disabled || input.readOnly) return false;
      const value = input.value.trim();
      const duplicate = this.parts(root, 'item').some(item =>
        item.dataset.value === value || item.querySelector('[data-slot="tags-input-item-text"]')?.textContent === value);
      if (!value || duplicate) {
        input.value = '';
        input.dispatchEvent(new Event('input', { bubbles: true }));
        return false;
      }
      const template = findOwnedPart(root, '[data-tags-input]', '[data-tags-input-item-template]');
      if (!template) return false;
      const fragment = template.content.cloneNode(true);
      const item = fragment.querySelector('[data-slot="tags-input-item"]');
      const hidden = fragment.querySelector('[data-slot="tags-input-hidden-input"]');
      item.dataset.value = value;
      item.dataset.state = 'selected';
      item.querySelector('[data-slot="tags-input-item-text"]').textContent = value;
      item.querySelector('[data-slot="tags-input-item-delete-trigger"]').setAttribute('aria-label', `Remove ${value}`);
      item.querySelector('[data-slot="tags-input-item-input"]').value = value;
      hidden.value = value;
      const name = root.getAttribute('data-tags-input-field');
      if (name !== null) hidden.name = name;
      input.before(item);
      template.before(hidden);
      input.value = '';
      input.dispatchEvent(new Event('input', { bubbles: true }));
      this.sync(root);
      return true;
    },

    handleKeydown(event) {
      const target = event.target;
      const root = this.rootFor(target);
      if (!root || this.actionsDisabled(root) || event.isComposing || event.keyCode === 229) return false;
      if (target.matches('[data-slot="tags-input-input"]')) {
        if (target.disabled || target.readOnly) return false;
        if (event.key === 'Enter' || event.key === ',') {
          event.preventDefault();
          this.commit(root, target);
          return true;
        }
        if (event.key === 'Backspace' && target.value === '') {
          const item = this.parts(root, 'item').at(-1);
          if (this.removeItem(root, item)) {
            event.preventDefault();
            this.sync(root);
            return true;
          }
        }
      }
      const button = target.closest?.('[data-slot="tags-input-item-delete-trigger"]');
      if (button && (event.key === 'Delete' || event.key === 'Backspace')) {
        if (button.disabled || button.getAttribute('aria-disabled') === 'true') return false;
        if (this.removeItem(root, button.closest('[data-slot="tags-input-item"]'))) {
          event.preventDefault();
          this.sync(root);
          return true;
        }
      }
      return false;
    },

    sync(root) {
      const items = this.parts(root, 'item');
      root.dataset.count = String(items.length);
      root.dataset.empty = String(items.length === 0);
      const clear = this.parts(root, 'clear-trigger')[0];
      if (clear) {
        clear.hidden = items.length === 0;
        clear.disabled = this.actionsDisabled(root) || !items.some(item => this.removable(item));
        clear.setAttribute('aria-disabled', String(clear.disabled));
      }
      const status = this.parts(root, 'status')[0];
      if (status) status.textContent = `${items.length} ${items.length === 1 ? 'tag' : 'tags'} selected`;
      const input = this.parts(root, 'input')[0];
      if (input) {
        input.required = root.dataset.required === 'true' && items.length === 0;
        // A draft cannot satisfy a required collection with no committed tags.
        input.pattern = input.required ? '\\b\\B' : '.*';
        input.focus();
      }
      root.dispatchEvent(new Event('change', { bubbles: true }));
    },

    handleClick(target, event) {
      const button = target.closest?.('[data-slot="tags-input-item-delete-trigger"], [data-slot="tags-input-clear-trigger"]');
      if (!button) return false;
      const root = this.rootFor(button);
      if (!root) return false;
      event.preventDefault();
      if (this.actionsDisabled(root) || button.disabled || button.getAttribute('aria-disabled') === 'true') return true;
      let changed = false;
      if (button.dataset.slot === 'tags-input-clear-trigger') {
        this.parts(root, 'item').forEach(item => {
          if (this.removeItem(root, item)) changed = true;
        });
      } else {
        changed = this.removeItem(root, button.closest('[data-slot="tags-input-item"]'));
      }
      if (changed) this.sync(root);
      return true;
    },
  };

  // ============================================================
  // GLOBAL EVENT DELEGATION
  // ============================================================

  // Single click handler for all components
  document.addEventListener('click', (e) => {
    const target = e.target;

    // Try each component's click handler
    if (Dialog.handleClick(target, e)) return;
    if (Drawer.handleClick(target, e)) return;
    if (Popover.handleClick(target, e)) return;
    if (Accordion.handleClick(target, e)) return;
    if (Collapsible.handleClick(target, e)) return;
    if (TagsInput.handleClick(target, e)) return;
    if (DropdownMenu.handleClick(target, e)) return;
    if (Menubar.handleClick(target, e)) return;
    if (Tabs.handleClick(target, e)) return;
    if (Toggle.handleClick(target, e)) return;
    if (ThemeToggle.handleClick(target)) return;
    if (Switch.handleClick(target, e)) return;
    if (InputOTP.handleClick(target, e)) return;
    if (DataTableHandler.handleClick(target, e)) return;
    if (SidebarHandler.handleClick(target, e)) return;
    if (Carousel.handleClick(target, e)) return;
    if (Calendar.handleClick(target, e)) return;
    if (TreeViewHandler.handleClick(target, e)) return;
  });

  // Single keydown handler for all components
  document.addEventListener('keydown', (e) => {
    // A tooltip is the innermost dismissible surface, including inside a
    // browser-owned popover. Prevent its Escape from dismissing the parent.
    if (Tooltip.handleKeydown(e)) return;
    if (TagsInput.handleKeydown(e)) return;
    // Menus handle keys within their own panel before its parent overlay.
    if (DropdownMenu.handleKeydown(e)) return;
    if (noJsPopoverHandlesEscape(e)) return;
    ControlledListboxFocus.handleKeydown(e);
    // Try each component's keydown handler
    if (Dialog.handleKeydown(e)) return;
    if (Drawer.handleKeydown(e)) return;
    if (Popover.handleKeydown(e)) return;
    if (Accordion.handleKeydown(e)) return;
    if (Collapsible.handleKeydown(e)) return;
    if (Menubar.handleKeydown(e)) return;
    if (Tabs.handleKeydown(e)) return;
    if (Toggle.handleKeydown(e)) return;
    if (Switch.handleKeydown(e)) return;
    if (SidebarHandler.handleKeydown(e)) return;
    if (Carousel.handleKeydown(e)) return;
    if (Calendar.handleKeydown(e)) return;
    if (TreeViewHandler.handleKeydown(e)) return;
  });

  // Change handler for select-based components (calendar dropdowns)
  document.addEventListener('change', (e) => {
    const target = e.target;
    if (Calendar.handleChange(target)) return;
  });

  // Export for manual control if needed
  window.Proa = {
    Link: LinkNavigation,
    Navigation,
    Avatar,
    Dialog,
    Drawer,
    DropdownMenu,
    InputOTP,
    TagsInput,
    Menubar,
    Popover,
    Resizable,
    Sonner,
    Switch,
    Tooltip,
    Accordion,
    Collapsible,
    DataTable: DataTableHandler,
    Tabs,
    ThemeToggle,
    Toggle,
    Sidebar: SidebarHandler,
    Calendar,
    Carousel,
    ControlledListboxFocus,
    TreeView: TreeViewHandler,
  };

})();
