// The behavior of the pages of reviews and logs. Every page can also be read without it.
(() => {
  'use strict';

  const parse = (html) => new DOMParser().parseFromString(html, 'text/html');

  async function read(url, signal) {
    const response = await fetch(url, { signal });
    if (response.redirected && new URL(response.url).pathname === '/sign-in') {
      location.assign(response.url);
      throw new Error('the session has ended');
    }
    if (!response.ok) {
      throw new Error(`the server answered ${response.status}`);
    }
    return parse(await response.text());
  }

  // Filters apply at once, and typing in the search field goes on while the list changes.
  const filters = document.querySelector('[data-filters]');
  if (filters) {
    let timer;
    let running;
    const swappable = () => document.querySelectorAll('[data-swap]');
    const apply = async () => {
      const values = new URLSearchParams(new FormData(filters));
      for (const [name, value] of [...values]) {
        if (!value) {
          values.delete(name, value);
        }
      }
      const url = `${filters.getAttribute('action')}?${values}`;
      running?.abort();
      const request = (running = new AbortController());
      swappable().forEach((part) => part.setAttribute('aria-busy', 'true'));
      try {
        const page = await read(url, request.signal);
        for (const part of swappable()) {
          const next = page.getElementById(part.id);
          if (next) {
            part.replaceWith(next);
          }
        }
        history.replaceState(null, '', url);
      } catch {
        if (!request.signal.aborted) {
          location.assign(url);
        }
      }
    };
    filters.addEventListener('input', (event) => {
      clearTimeout(timer);
      timer = setTimeout(apply, event.target.matches('select') ? 0 : 250);
    });
    filters.addEventListener('submit', (event) => {
      event.preventDefault();
      clearTimeout(timer);
      apply();
    });
  }

  // Counting all marks takes a while, so they load when their box is opened for the first time.
  const marks = document.querySelector('#marks');
  if (marks) {
    let isLoading = false;
    const load = async () => {
      const totals = marks.querySelector('#mark-totals');
      const link = totals.querySelector('a');
      if (!marks.open || !link || isLoading) {
        return;
      }
      isLoading = true;
      totals.setAttribute('aria-busy', 'true');
      try {
        const page = await read(link.href);
        totals.replaceWith(page.getElementById('mark-totals'));
      } catch {
        // The link stays, and opening the box again tries again.
        totals.removeAttribute('aria-busy');
      } finally {
        isLoading = false;
      }
    };
    marks.addEventListener('toggle', load);
    // It may have been opened before this ran.
    load();
  }

  // Shows another step of a run without moving the page. Only the last one that was picked counts.
  let picking;
  document.addEventListener('click', async (event) => {
    const step = event.target.closest('[data-pick]');
    if (!step || event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) {
      return;
    }
    event.preventDefault();
    picking?.abort();
    const request = (picking = new AbortController());
    try {
      const page = await read(step.href, request.signal);
      document.getElementById('trace').replaceWith(page.getElementById('trace'));
      history.replaceState(null, '', step.href);
      document.getElementById(step.id)?.focus({ preventScroll: true });
    } catch {
      if (!request.signal.aborted) {
        location.assign(step.href);
      }
    }
  });

  // Shows an answer that was tried as soon as it is there. What someone types stays.
  const TRY_MS = 1500;
  async function showTried() {
    const waiting = document.querySelectorAll('.rv-tried[data-waiting]');
    if (!waiting.length) {
      return;
    }
    try {
      const page = await read(location.pathname + location.search);
      for (const part of waiting) {
        const next = page.getElementById(part.id);
        if (next && !next.matches('[data-waiting]')) {
          part.replaceChildren(...next.childNodes);
          part.removeAttribute('data-waiting');
        }
      }
    } catch {
      // The next look may work.
    }
    setTimeout(showTried, TRY_MS);
  }
  setTimeout(showTried, TRY_MS);

  // On a narrow screen, the open tab may be outside of the row.
  const tab = document.querySelector('.rv-tabs [aria-current]');
  if (tab) {
    const row = tab.parentElement;
    row.scrollLeft = tab.offsetLeft - row.offsetLeft - (row.clientWidth - tab.offsetWidth) / 2;
  }

  const changes = document.querySelector('[data-changes]');
  if (!changes) {
    return;
  }

  // The browser needs the height of what it has not drawn yet, or the page would jump.
  const LINE = 21;
  const files = [...changes.querySelectorAll('.rv-file')];
  const foldOf = (file) => file.querySelector('.rv-file-head > .rv-fold');
  const headHeight = files[0]?.querySelector('.rv-file-head').offsetHeight ?? 0;
  function reserve(file) {
    const lines = foldOf(file).checked ? 0 : Math.max(2, Number(file.dataset.rows)) * LINE;
    file.style.containIntrinsicBlockSize = `auto ${headHeight + lines}px`;
  }
  files.forEach(reserve);

  // Loads the lines that did not come with the page when they are about to be seen.
  const PARALLEL = 4;
  const waiting = new Set();
  const loading = new Map();
  function loadNext() {
    for (const part of waiting) {
      if (loading.size >= PARALLEL) {
        return;
      }
      waiting.delete(part);
      loading.set(part, loadPart(part));
    }
  }
  async function loadPart(part) {
    const link = part.querySelector('a');
    try {
      const page = await read(part.dataset.part);
      const lines = page.querySelector('tbody');
      if (!lines) {
        throw new Error('there are no lines');
      }
      part.replaceWith(lines);
    } catch {
      nearby.unobserve(part);
      part.removeAttribute('data-part');
      link.textContent = 'These lines could not be loaded. Click to try again.';
    } finally {
      loading.delete(part);
      loadNext();
    }
  }
  const nearby = new IntersectionObserver(
    (entries) => {
      for (const { target, isIntersecting } of entries) {
        if (isIntersecting && !loading.has(target)) {
          waiting.add(target);
        } else if (!isIntersecting) {
          waiting.delete(target);
        }
      }
      loadNext();
    },
    { rootMargin: '1500px 0px' },
  );
  for (const part of changes.querySelectorAll('[data-part][data-rows]')) {
    part.querySelector('td').style.height = `${Number(part.dataset.rows) * LINE}px`;
    nearby.observe(part);
  }

  changes.addEventListener('click', async (event) => {
    const link = event.target.closest('[data-lines]');
    if (!link || event.metaKey || event.ctrlKey || event.shiftKey) {
      return;
    }
    event.preventDefault();
    const row = link.closest('tr');
    link.textContent = 'Loading...';
    try {
      const page = await read(link.dataset.lines);
      const rows = [...page.querySelectorAll('tr')];
      row.replaceWith(...rows);
    } catch {
      link.textContent = 'These lines could not be loaded. Click to try again.';
    }
  });

  // Remembers in this browser which files were looked at, until they change.
  const KEY = `viewed-${changes.dataset.changes}`;
  const nameOf = (file) => `${file.dataset.path}:${file.dataset.version}`;
  let viewed = new Set();
  try {
    viewed = new Set(JSON.parse(localStorage.getItem(KEY)) ?? []);
  } catch {
    // Without storage, it lasts until the page is closed.
  }
  const tree = changes.querySelector('.rv-tree');
  const links = new Map();
  for (const link of tree.querySelectorAll('a')) {
    links.set(link.hash.slice(1), link);
  }
  const bar = changes.querySelector('.rv-bar');
  const barHeight = () => bar.offsetHeight;

  function fold(file, isFolded) {
    foldOf(file).checked = isFolded;
    reserve(file);
    // Its head was held in view and would now be gone.
    if (isFolded && file.getBoundingClientRect().top < barHeight()) {
      file.scrollIntoView({ behavior: 'instant' });
    }
  }
  function show(file) {
    const isViewed = viewed.has(nameOf(file));
    file.querySelector('[name=viewed]').checked = isViewed;
    const link = links.get(file.id);
    link.classList.toggle('is-viewed', isViewed);
    link.querySelector('.rv-seen').hidden = !isViewed;
  }
  function count() {
    const done = files.filter((file) => viewed.has(nameOf(file))).length;
    const share = files.length ? Math.floor((done / files.length) * 100) : 0;
    for (const text of changes.querySelectorAll('[data-viewed]')) {
      text.textContent = `${done} of ${files.length} viewed`;
    }
    changes.querySelector('#viewed-share').textContent = `${share}%`;
    changes.querySelector('.rv-line i').style.width = `${share}%`;
  }
  for (const file of files) {
    if (viewed.has(nameOf(file))) {
      foldOf(file).checked = true;
      reserve(file);
      show(file);
    }
  }
  count();
  changes.addEventListener('change', (event) => {
    const file = event.target.closest('.rv-file');
    if (event.target.name === 'viewed') {
      viewed[event.target.checked ? 'add' : 'delete'](nameOf(file));
      try {
        localStorage.setItem(KEY, JSON.stringify([...viewed]));
      } catch {
        // As above.
      }
      show(file);
      count();
      fold(file, event.target.checked);
    } else if (file && event.target === foldOf(file)) {
      fold(file, event.target.checked);
    }
  });

  // Files on the way get their real height only when they are drawn, which moves the target.
  let hold;
  function scrollTo(target, block) {
    hold?.abort();
    const request = (hold = new AbortController());
    for (const kind of ['wheel', 'touchstart', 'pointerdown', 'keydown']) {
      addEventListener(kind, () => request.abort(), { signal: request.signal, passive: true });
    }
    const end = performance.now() + 1000;
    const settle = () => {
      if (request.signal.aborted) {
        return;
      }
      target.scrollIntoView({ block, behavior: 'instant' });
      if (performance.now() < end) {
        requestAnimationFrame(settle);
      } else {
        request.abort();
      }
    };
    settle();
  }

  // Marks the file in view in the tree.
  let marked;
  let picked;
  function mark(file) {
    if (file === marked) {
      return;
    }
    links.get(marked?.id)?.removeAttribute('aria-current');
    marked = file;
    const link = links.get(file?.id);
    if (!link) {
      return;
    }
    link.setAttribute('aria-current', 'true');
    // Only the tree moves. The page stays where it is.
    const folder = link.checkVisibility() ? link : link.closest('details:not([open])');
    const row = (folder?.querySelector(':scope > summary') ?? link).getBoundingClientRect();
    const box = tree.getBoundingClientRect();
    if (row.height > 0 && (row.top < box.top + 30 || row.bottom > box.bottom - 30)) {
      tree.scrollTop += row.top - box.top - (box.height - row.height) / 2;
    }
  }
  function fileInView() {
    const line = barHeight() + 60;
    let [low, high] = [0, files.length];
    while (low < high) {
      const middle = (low + high) >> 1;
      if (files[middle].getBoundingClientRect().top <= line) {
        low = middle + 1;
      } else {
        high = middle;
      }
    }
    return files[Math.max(0, low - 1)];
  }
  let isAsked = false;
  function follow() {
    if (isAsked) {
      return;
    }
    isAsked = true;
    requestAnimationFrame(() => {
      isAsked = false;
      // The last files may be too short to ever reach the top, so a chosen one stays marked.
      if (picked && (!hold.signal.aborted || Math.abs(scrollY - picked.at) < 4)) {
        picked.at = scrollY;
        return;
      }
      picked = undefined;
      mark(fileInView());
    });
  }
  function goTo(file, target = file, block = 'start') {
    if (foldOf(file).checked) {
      fold(file, false);
    }
    scrollTo(target, block);
    picked = { at: scrollY };
    mark(file);
    target.focus({ preventScroll: true });
  }
  addEventListener('scroll', follow, { passive: true });
  addEventListener('resize', follow, { passive: true });
  mark(fileInView());

  tree.addEventListener('click', (event) => {
    const link = event.target.closest('a');
    const file = link && document.getElementById(link.hash.slice(1));
    if (file && !event.metaKey && !event.ctrlKey && !event.shiftKey) {
      event.preventDefault();
      history.replaceState(null, '', link.hash);
      goTo(file);
    }
  });

  // Hides the tree, also on the next page.
  const TREE_KEY = 'knightsaber-file-list';
  const toggle = changes.querySelector('.rv-side-toggle');
  function showTree(isShown) {
    changes.dataset.tree = isShown ? 'shown' : 'hidden';
    toggle.ariaExpanded = isShown;
  }
  try {
    showTree(localStorage.getItem(TREE_KEY) !== 'hidden');
  } catch {
    // Without storage, it is there again on the next page.
  }
  toggle.addEventListener('click', () => {
    const isShown = changes.dataset.tree === 'hidden';
    const file = fileInView();
    const top = file?.getBoundingClientRect().top;
    showTree(isShown);
    // Split lines wrap differently now, which moves everything below them.
    if (file) {
      scrollBy({ top: file.getBoundingClientRect().top - top, behavior: 'instant' });
    }
    try {
      localStorage.setItem(TREE_KEY, isShown ? 'shown' : 'hidden');
    } catch {
      // As above.
    }
  });

  // Filters the tree by the whole path and opens the folders of what it finds.
  const find = changes.querySelector('#find-file');
  const folders = [...tree.querySelectorAll('details')].reverse();
  let wasOpen;
  function filter() {
    const text = find.value.trim().toLowerCase();
    if (text && !wasOpen) {
      wasOpen = new Map(folders.map((folder) => [folder, folder.open]));
    }
    let matches = 0;
    for (const link of links.values()) {
      const isMatch = link.title.toLowerCase().includes(text);
      link.parentElement.hidden = !isMatch;
      matches += isMatch;
    }
    // The inner folders come first.
    for (const folder of folders) {
      const hasMatch = folder.querySelector(':scope > ul > li:not([hidden])') !== null;
      folder.parentElement.hidden = !hasMatch;
      folder.open = text ? hasMatch : (wasOpen?.get(folder) ?? folder.open);
    }
    if (!text) {
      wasOpen = undefined;
    }
    tree.querySelector('.rv-no-match').textContent = matches > 0 ? '' : 'No file matches.';
  }
  find.addEventListener('input', filter);
  find.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      find.value = '';
      filter();
    }
  });
  if (find.value) {
    filter();
  }

  const jumps = [...changes.querySelectorAll('[data-jump]')];
  let current = -1;
  function jump(index) {
    const link = jumps[index];
    const card = document.getElementById(link.dataset.jump);
    if (!card) {
      // It is in a part that did not come with the page.
      location.assign(link.href);
      return;
    }
    current = index;
    changes.querySelector('.rv-card.is-current')?.classList.remove('is-current');
    card.classList.add('is-current');
    const file = card.closest('.rv-file');
    if (file) {
      goTo(file, card, 'center');
    } else {
      scrollTo(card, 'center');
      card.focus({ preventScroll: true });
    }
  }
  const step = (by) => {
    if (jumps.length > 0) {
      jump(current < 0 && by < 0 ? jumps.length - 1 : (current + by + jumps.length) % jumps.length);
    }
  };
  changes.addEventListener('click', (event) => {
    const button = event.target.closest('[data-step]');
    if (button) {
      step(Number(button.dataset.step));
    }
  });
  document.addEventListener('keydown', (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey || event.target.closest('input, select, textarea')) {
      return;
    }
    if (event.key === 'j') {
      step(1);
    } else if (event.key === 'k') {
      step(-1);
    }
  });

  // The address may name a finding or a file, and what is folded or not drawn yet moved it.
  const named = location.hash.slice(1);
  const finding = jumps.findIndex((link) => link.dataset.jump === named);
  if (finding >= 0 && document.getElementById(named)) {
    jump(finding);
  } else if (links.has(named)) {
    goTo(document.getElementById(named));
  }
})();
