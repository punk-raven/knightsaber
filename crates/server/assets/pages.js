// The behavior of the pages. Every form also works without it.
(() => {
  'use strict';

  const NOTE_MS = 4000;
  const TYPING_MS = 250;
  const STEPPING_MS = 500;
  const FOCUSABLE = 'a, button, input:not([type=hidden]), select, summary';

  // What a page tells only once. Otherwise a reload would tell it again.
  const ONCE = ['done', 'refused', 'conflict'];
  function clean(url) {
    const address = new URL(url, location.href);
    for (const once of ONCE) address.searchParams.delete(once);
    return address;
  }

  let hiding;
  function settle() {
    clearTimeout(hiding);
    const note = document.querySelector('.pb-note');
    if (note) hiding = setTimeout(() => note.remove(), NOTE_MS);
  }

  if (ONCE.some((once) => new URL(location.href).searchParams.has(once))) {
    history.replaceState(null, '', clean(location.href));
  }
  settle();

  // A question that came with the page is the first thing the keyboard reaches.
  if (document.activeElement === document.body) {
    document.querySelector('[role=dialog]')?.querySelector(FOCUSABLE)?.focus();
  }

  // Forms that stay on the page ---------------------------------------------------------------

  const action = (element) => element.closest('form')?.getAttribute('action');
  // Where a switch goes next changes with every press, so it does not tell which one it is.
  const facts = (element) => {
    if (element.role === 'switch') return ['aria-label'];
    return element.name === 'switch' ? ['name'] : ['aria-label', 'name', 'value'];
  };
  const same = (element, other) =>
    element.tagName === other.tagName &&
    (other.id
      ? element.id === other.id
      : action(element) === action(other) &&
        facts(other).every((name) => element.getAttribute(name) === other.getAttribute(name)));

  // What opened the dialog that is shown, to go back to it.
  let opener = null;

  // Takes over the content of another page, and keeps the focus, the position and what is open.
  // Only some parts of it when the others may hold text that is not saved yet.
  function show(html, onlyParts) {
    const page = new DOMParser().parseFromString(html, 'text/html');
    const [main, next] = [document, page].map((each) => each.querySelector('.pb-main'));
    if (!main || !next) return false;
    const columns = ['list', 'detail'].map((id) => [id, document.getElementById(id)?.scrollTop]);
    const focused = document.activeElement;
    const open = [...main.querySelectorAll('details[open][id]')].map(({ id }) => id);
    const top = window.scrollY;
    const hadDialog = Boolean(main.querySelector('[role=dialog]'));
    if (!hadDialog) opener = focused;
    if (onlyParts) {
      for (const part of main.querySelectorAll('[data-swap]')) {
        const changed = page.getElementById(part.id);
        if (changed) part.replaceChildren(...changed.childNodes);
      }
      main.querySelector('.pb-note')?.remove();
      main.append(...next.querySelectorAll('.pb-note'));
    } else {
      main.replaceChildren(...next.childNodes);
    }
    document.querySelector('.pb-mode')?.replaceWith(page.querySelector('.pb-mode'));
    const [starts, changed] = [document, page].map((each) => each.querySelector('.pb-starts'));
    if (starts && changed) {
      const isOpen = starts.querySelector('details')?.open;
      starts.replaceWith(changed);
      if (isOpen) changed.querySelector('details')?.setAttribute('open', '');
    }
    document.dispatchEvent(new Event('contentchange'));
    for (const id of open) {
      const fold = document.getElementById(id);
      if (fold) fold.open = true;
    }
    window.scrollTo({ top, behavior: 'instant' });
    for (const [id, offset] of columns) document.getElementById(id)?.scrollTo(0, offset ?? 0);
    const wanted = main.querySelector('[autofocus]');
    const dialog = main.querySelector('[role=dialog]');
    const known = hadDialog && !dialog ? opener : focused;
    const before =
      known && known !== document.body
        ? [...(dialog ?? main).querySelectorAll(FOCUSABLE)].find((each) => same(each, known))
        : null;
    // The field of a dialog may have the focus already.
    if (!dialog?.contains(document.activeElement)) {
      const target = wanted ?? before ?? dialog?.querySelector(FOCUSABLE);
      target?.focus({ preventScroll: true });
    }
    settle();
    return true;
  }

  function tell(text, isError) {
    document.querySelector('.pb-note')?.remove();
    const note = document.createElement('p');
    note.className = isError ? 'pb-note is-error' : 'pb-note';
    note.setAttribute('role', isError ? 'alert' : 'status');
    note.textContent = text;
    document.querySelector('.pb-main, .ob-main').append(note);
    settle();
  }
  const complain = (text) => tell(text, true);

  async function copy(text) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // Only pages with https have a clipboard.
      const field = document.createElement('textarea');
      field.value = text;
      field.className = 'pb-sr';
      document.body.append(field);
      field.select();
      const isCopied = document.execCommand('copy');
      field.remove();
      if (!isCopied) {
        throw new Error('the browser refused');
      }
    }
  }
  document.addEventListener('click', (event) => {
    const button = event.target.closest('button[data-copy]');
    if (!button) return;
    // Pages with toasts of their own use them.
    const toasts = document.querySelector('[data-sonner-toaster]') && window.Proa?.Sonner;
    const refused = 'The browser did not allow copying';
    copy(button.dataset.copy).then(
      () => (toasts ? toasts.success('Copied') : tell('Copied')),
      () => (toasts ? toasts.error(refused) : complain(refused)),
    );
    button.focus();
  });

  // One at a time and in order. Only the answer to the last one is shown, so that it never undoes
  // what someone has changed since.
  let sending = Promise.resolve();
  let newest = 0;
  let waiting = null;

  function send(url, options, onlyParts) {
    newest += 1;
    const number = newest;
    sending = sending.then(async () => {
      try {
        const response = await fetch(url, options);
        if (response.status === 409) {
          complain(await response.text());
          return;
        }
        // Every other answer is a page, also one that says what is wrong.
        if (!response.ok && response.status !== 422) {
          throw new Error(`the server answered ${response.status}`);
        }
        const html = await response.text();
        if (number !== newest || waiting) return;
        if (!show(html, onlyParts)) {
          // The session has ended.
          location.assign(response.url);
          return;
        }
        if (response.redirected || !options?.method) {
          const address = clean(response.url);
          // The page may have been opened at one of its parts.
          address.hash ||= location.hash;
          history.replaceState(null, '', address);
        }
      } catch {
        complain('Not saved. Try again.');
      }
    });
    return sending;
  }

  function submit(form, submitter, options) {
    const body = new URLSearchParams(new FormData(form));
    if (submitter?.name) body.set(submitter.name, submitter.value);
    const onlyParts = form.dataset.inplace === 'parts';
    return send(form.action, { method: 'POST', body, ...options }, onlyParts);
  }

  // Sends what was changed last at once.
  function flush(options) {
    if (!waiting) return;
    const { form, timer } = waiting;
    clearTimeout(timer);
    waiting = null;
    submit(form, null, options);
  }

  document.addEventListener('submit', (event) => {
    const { target: form, submitter } = event;
    if (!form.matches('[data-inplace]')) return;
    event.preventDefault();
    if (waiting && waiting.form !== form) flush();
    if (waiting) clearTimeout(waiting.timer);
    waiting = null;
    if (form.ariaBusy === 'true') return;
    // A test of a key can take some seconds.
    form.ariaBusy = 'true';
    submit(form, submitter).finally(() => {
      form.ariaBusy = null;
    });
  });

  document.addEventListener('change', (event) => {
    const form = event.target.closest('[data-inplace="change"]');
    if (!form || !form.reportValidity()) return;
    if (waiting?.form === form) clearTimeout(waiting.timer);
    else flush();
    const delay = event.target.type === 'number' ? STEPPING_MS : 0;
    waiting = { form, timer: setTimeout(flush, delay) };
  });
  window.addEventListener('pagehide', () => {
    if (!waiting) return;
    const { form, timer } = waiting;
    clearTimeout(timer);
    waiting = null;
    // The page is gone before its turn would come.
    fetch(form.action, {
      method: 'POST',
      body: new URLSearchParams(new FormData(form)),
      keepalive: true,
    });
  });

  document.addEventListener('click', (event) => {
    const link = event.target.closest('a[data-inplace], div[data-inplace] a');
    if (!link || event.metaKey || event.ctrlKey || event.shiftKey) return;
    event.preventDefault();
    send(link.href);
  });

  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    document.querySelector('[role=dialog] [data-close] a')?.click();
  });

  // Menus --------------------------------------------------------------------------------------

  const openMenu = () => document.querySelector('[data-menu][open]');
  document.addEventListener('click', (event) => {
    const menu = openMenu();
    if (menu && !menu.contains(event.target)) menu.open = false;
  });
  // What is chosen can be further down in the list.
  document.addEventListener('toggle', ({ target }) => {
    if (!target.matches('[data-menu][open]')) return;
    target.querySelector('[aria-current]')?.scrollIntoView({ block: 'nearest' });
  }, true);
  document.addEventListener('focusin', (event) => {
    const menu = openMenu();
    if (menu && !menu.contains(event.target)) menu.open = false;
  });
  document.addEventListener('keydown', (event) => {
    const menu = openMenu();
    if (!menu || !menu.contains(document.activeElement)) return;
    if (event.key === 'Escape') {
      menu.open = false;
      menu.querySelector('summary').focus();
      event.preventDefault();
      return;
    }
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step) return;
    const stops = [...menu.querySelectorAll('summary, input:not([type=hidden]), a, button')];
    const shown = stops.filter((stop) => stop.checkVisibility());
    const next = shown.indexOf(document.activeElement) + step;
    shown[Math.max(0, Math.min(next, shown.length - 1))].focus();
    event.preventDefault();
  });
  document.addEventListener('input', (event) => {
    if (event.target.id !== 'find-repo') return;
    const wanted = event.target.value.trim().toLowerCase();
    const list = event.target.closest('[data-menu]').querySelector('.hm-list');
    let found = 0;
    for (const group of list.querySelectorAll('section')) {
      const name = group.ariaLabel.toLowerCase();
      const links = [...group.querySelectorAll('a')];
      for (const link of links) {
        link.hidden = !`${name}/${link.textContent.trim().toLowerCase()}`.includes(wanted);
      }
      const shown = links.filter((link) => !link.hidden).length;
      group.hidden = Boolean(wanted) && !shown;
      found += shown;
    }
    list.querySelector('[data-none]').textContent = found ? '' : 'No repository with this name';
  });

  // Lists next to what was chosen from them ----------------------------------------------------

  // Each entry is a page of its own, and on the next page the list stands where it stood.
  const lists = [...document.querySelectorAll('[data-list]')].map((list) => ({
    list,
    key: `list-${list.dataset.list}`,
  }));
  for (const { list, key } of lists) {
    list.scrollTop = sessionStorage.getItem(key) ?? 0;
    const isPhone = getComputedStyle(list).overflowY !== 'auto';
    const current = list.querySelector('[data-current]');
    if (!isPhone) current?.scrollIntoView({ block: 'nearest' });
    // There the rows can stand next to each other, wider than the screen.
    const row = current?.parentElement;
    if (isPhone && row) {
      row.scrollLeft = current.offsetLeft - row.offsetLeft - (row.clientWidth - current.offsetWidth) / 2;
    }
  }
  window.addEventListener('pagehide', () => {
    for (const { list, key } of lists) sessionStorage.setItem(key, list.scrollTop);
  });

  // Goes there as soon as something else is chosen.
  document.addEventListener('change', (event) => {
    event.target.closest('form[data-auto]')?.requestSubmit();
  });

  // Lists that follow what is typed -------------------------------------------------------------

  let typing;
  let asked = 0;

  async function filter(form, submitter) {
    asked += 1;
    const number = asked;
    const query = new URLSearchParams(new FormData(form));
    const pressed = submitter ?? form.querySelector('[name=only][aria-pressed=true]');
    if (pressed?.name) query.set(pressed.name, pressed.value);
    for (const [name, value] of [...query]) {
      if (!value || (name === 'only' && value === 'all')) query.delete(name);
    }
    const url = new URL(form.action);
    url.search = query;
    try {
      const response = await fetch(url);
      if (!response.ok) throw new Error(`the server answered ${response.status}`);
      const page = new DOMParser().parseFromString(await response.text(), 'text/html');
      if (number !== asked) return;
      const list = page.getElementById(form.dataset.filter);
      if (!list) {
        location.assign(response.url);
        return;
      }
      document.getElementById(form.dataset.filter).replaceWith(list);
      form.querySelectorAll('[name=only]').forEach((button) => {
        button.ariaPressed = String(button.value === (query.get('only') ?? 'all'));
      });
      history.replaceState(null, '', url);
    } catch {
      complain('The list did not load. Try again.');
    }
  }

  document.addEventListener('input', (event) => {
    const form = event.target.closest('[data-filter]');
    if (form) {
      clearTimeout(typing);
      typing = setTimeout(() => filter(form), TYPING_MS);
    } else if (event.target.id === 'pick-filter') {
      const wanted = event.target.value.trim().toLowerCase();
      for (const row of document.querySelectorAll('.pb-picks > label')) {
        row.hidden = !row.textContent.toLowerCase().includes(wanted);
      }
    } else if (event.target.matches('.pb-picks input')) {
      const chosen = document.querySelectorAll('.pb-picks input:checked').length;
      document.getElementById('chosen-count').textContent = `${chosen} chosen`;
    } else if (event.target.matches('[data-scope=prompt-editor] textarea')) {
      const warning = event.target.form.querySelector('[data-unless]');
      const text = event.target.value.toLowerCase().replace(/\s+/g, ' ');
      warning.hidden = warning.dataset.unless.split('|').some((phrase) => text.includes(phrase));
    }
  });
  document.addEventListener('submit', (event) => {
    if (!event.target.matches('[data-filter]')) return;
    event.preventDefault();
    clearTimeout(typing);
    filter(event.target, event.submitter);
  });

  // Prompts -------------------------------------------------------------------------------------

  const content = (form) => new URLSearchParams(new FormData(form)).toString();
  for (const form of document.querySelectorAll('[data-guard]')) {
    const saved = form.dataset.guard === 'saved' ? content(form) : null;
    let isLeaving = false;
    form.addEventListener('submit', () => {
      isLeaving = true;
    });
    window.addEventListener('pageshow', () => {
      isLeaving = false;
    });
    window.addEventListener('beforeunload', (event) => {
      if (!isLeaving && content(form) !== saved) event.preventDefault();
    });
  }

  // The folders to pick from are those of the picked repositories.
  for (const field of document.querySelectorAll('[data-folders]')) {
    const form = field.closest('form');
    const input = field.querySelector('[role=combobox]');
    let request = new AbortController();
    const load = async () => {
      request.abort();
      request = new AbortController();
      const { signal } = request;
      const url = new URL(field.dataset.folders, location.href);
      for (const repo of new FormData(form).getAll('repos')) url.searchParams.append('repo', repo);
      try {
        const response = await fetch(url, { signal });
        if (!response.ok) return;
        const folders = await response.json();
        if (signal.aborted) return;
        field.querySelector('datalist').replaceChildren(
          ...folders.map((folder) => new Option(folder, folder)),
        );
        // Shows them in a list that is open already.
        if (input?.ariaExpanded === 'true') input.dispatchEvent(new Event('input'));
      } catch {
        // Any pattern can still be typed.
      }
    };
    form.addEventListener('change', (event) => {
      if (event.target.dataset.noun === 'repository' || event.target.name === 'repos') load();
    });
    load();
  }

  // Marks ---------------------------------------------------------------------------------------

  // Saves marks in place, so that the page keeps its position, focus and open details.
  async function saveMark(form, pressed) {
    const error = form.querySelector('[role=status]');
    const body = new URLSearchParams(new FormData(form));
    body.set('mark', pressed.value);
    try {
      // Some pages name a smaller answer than the page itself.
      const response = await fetch(form.dataset.mark || form.action, { method: 'POST', body });
      if (response.status === 409) {
        error.textContent = await response.text();
        return;
      }
      if (!response.ok) {
        throw new Error(`the server answered ${response.status}`);
      }
      const page = new DOMParser().parseFromString(await response.text(), 'text/html');
      const saved = page.getElementById(form.id);
      if (!saved) {
        // The session has ended.
        location.assign(response.url);
        return;
      }
      const buttons = saved.querySelectorAll('button');
      form.querySelectorAll('button').forEach((button, index) => {
        button.value = buttons[index].value;
        button.ariaPressed = buttons[index].ariaPressed;
      });
      for (const part of page.querySelectorAll('[data-live]')) {
        document.getElementById(part.id)?.replaceChildren(...part.childNodes);
      }
      error.textContent = '';
    } catch {
      error.textContent = 'Not saved. Try again.';
    }
  }

  // One at a time, so that the totals of an earlier answer never replace those of a later one.
  let saving = Promise.resolve();
  document.addEventListener('submit', (event) => {
    if (!event.target.matches('[data-mark]')) {
      return;
    }
    event.preventDefault();
    const { target, submitter } = event;
    saving = saving.then(() => saveMark(target, submitter));
  });

  // Recordings get controls in our look. Without this script the browser shows its own.
  const clock = (seconds) => {
    const whole = Math.floor(seconds || 0);
    return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
  };
  for (const player of document.querySelectorAll('[data-player]')) {
    const video = player.querySelector('video');
    const bar = document.createElement('div');
    bar.className = 'pb-player-bar';
    const play = document.createElement('button');
    play.type = 'button';
    const position = document.createElement('input');
    Object.assign(position, { type: 'range', min: 0, max: 1, step: 'any', value: 0 });
    position.ariaLabel = 'Position in the recording';
    const time = document.createElement('span');
    bar.append(play, position, time);
    const show = () => {
      // A recording may not say how long it is until it has been read to its end.
      const length = Number.isFinite(video.duration) ? video.duration : 0;
      position.max = length || 1;
      position.value = video.currentTime;
      time.textContent = `${clock(video.currentTime)} / ${clock(length)}`;
      play.toggleAttribute('data-playing', !video.paused);
      play.ariaLabel = video.paused ? 'Play' : 'Pause';
    };
    const toggle = () => (video.paused ? video.play().catch(show) : video.pause());
    play.addEventListener('click', toggle);
    video.addEventListener('click', toggle);
    position.addEventListener('input', () => { video.currentTime = position.value; });
    for (const change of ['loadedmetadata', 'durationchange', 'timeupdate', 'play', 'pause', 'ended']) {
      video.addEventListener(change, show);
    }
    video.controls = false;
    player.append(bar);
    show();
  }
})();
