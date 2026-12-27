/* Behavior of Knightsaber's own parts. Proa's script handles Proa's parts. */
(() => {
  'use strict';

  const part = (root, scope, name) =>
    root.querySelector(`[data-scope="${scope}"][data-part="${name}"]`);
  const roots = (scope) => document.querySelectorAll(`[data-scope="${scope}"][data-part="root"]`);

  // Folder search ---------------------------------------------------------------------------

  const SHOWN = 50;
  const IS_PATTERN = /[*?[\]{}]/;

  function folderSearch(root) {
    const [control, chips, input, popup, list, empty, status] = [
      'control', 'chips', 'input', 'popup', 'list', 'empty', 'status',
    ].map((name) => part(root, 'folder-search', name));
    const suggestions = root.querySelector('datalist');
    // Read each time, because a page can load them later.
    const known = () => [...suggestions.options].map((option) => option.value);
    const template = root.querySelector('template');
    let active = 0;

    if (input.role === 'combobox') return;
    input.removeAttribute('list');
    // From here on only the chips are sent.
    input.removeAttribute('name');
    input.setAttribute('role', 'combobox');
    input.setAttribute('aria-autocomplete', 'list');
    input.setAttribute('aria-controls', list.id);
    input.setAttribute('aria-expanded', 'false');
    if (input.disabled) return;

    const picked = () => [...chips.querySelectorAll('input')].map((chip) => chip.value);
    const isOpen = () => !popup.hidden;

    function close() {
      popup.hidden = true;
      input.setAttribute('aria-expanded', 'false');
      input.removeAttribute('aria-activedescendant');
    }

    function matches() {
      const typed = input.value.trim();
      const taken = picked();
      const folders = known();
      const free = folders.filter((folder) => !taken.includes(folder));
      const found = free.filter((folder) => folder.toLowerCase().includes(typed.toLowerCase()));
      // Without a list of folders, for example when GitHub did not answer, any text will do.
      const usable = typed && (IS_PATTERN.test(typed) || !folders.length) && !taken.includes(typed);
      if (usable && !found.includes(typed)) found.unshift(typed);
      return found.slice(0, SHOWN);
    }

    function draw() {
      const found = matches();
      active = Math.max(0, Math.min(active, found.length - 1));
      list.replaceChildren(
        ...found.map((folder, index) => {
          const option = document.createElement('li');
          option.id = `${list.id}-${index}`;
          option.dataset.scope = 'folder-search';
          option.dataset.part = 'option';
          option.setAttribute('role', 'option');
          option.setAttribute('aria-selected', String(index === active));
          option.textContent = folder;
          return option;
        }),
      );
      empty.hidden = found.length > 0;
      popup.hidden = false;
      const box = control.getBoundingClientRect();
      const below = window.innerHeight - box.bottom;
      popup.dataset.side = below < popup.offsetHeight + 8 && box.top > below ? 'top' : 'bottom';
      input.setAttribute('aria-expanded', 'true');
      if (found.length) {
        input.setAttribute('aria-activedescendant', `${list.id}-${active}`);
        list.children[active].scrollIntoView({ block: 'nearest' });
      } else {
        input.removeAttribute('aria-activedescendant');
        status.textContent = empty.textContent;
      }
    }

    function changed(message) {
      status.textContent = message;
      input.setCustomValidity('');
      root.dispatchEvent(new Event('change', { bubbles: true }));
    }

    function add(pattern) {
      const chip = template.content.firstElementChild.cloneNode(true);
      part(chip, 'folder-search', 'chip-text').textContent = pattern;
      chip.querySelector('input').value = pattern;
      part(chip, 'folder-search', 'chip-remove').setAttribute('aria-label', `Remove ${pattern}`);
      chips.append(chip);
      input.value = '';
      active = 0;
      changed(`${pattern} added`);
      draw();
    }

    function remove(chip) {
      const pattern = chip.querySelector('input').value;
      chip.remove();
      changed(`${pattern} removed`);
      if (isOpen()) draw();
    }

    input.addEventListener('click', draw);
    input.addEventListener('input', () => {
      active = 0;
      input.setCustomValidity(
        input.value.trim() ? `Pick a ${root.dataset.noun} from the list, or clear this text.` : '',
      );
      draw();
    });
    input.addEventListener('blur', close);
    input.addEventListener('keydown', (event) => {
      // Enter also ends the entry of Chinese, Japanese and Korean text.
      if (event.isComposing) return;
      const options = list.children;
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        if (isOpen() && options.length) {
          const step = event.key === 'ArrowDown' ? 1 : -1;
          active = (active + step + options.length) % options.length;
        }
        draw();
      } else if (event.key === 'Enter') {
        event.preventDefault();
        if (isOpen() && options[active]) add(options[active].textContent);
      } else if (event.key === 'Escape' && isOpen()) {
        // Closes only the list, not a dialog around it.
        event.stopPropagation();
        close();
      } else if (event.key === 'Backspace' && !input.value && chips.lastElementChild) {
        remove(chips.lastElementChild);
      }
    });
    // Keeps the focus in the input while an option is clicked.
    popup.addEventListener('mousedown', (event) => event.preventDefault());
    list.addEventListener('click', (event) => {
      const option = event.target.closest('[role="option"]');
      if (option) add(option.textContent);
    });
    control.addEventListener('click', (event) => {
      const button = event.target.closest('button');
      if (button) remove(button.closest('[data-part="chip"]'));
      if (event.target !== input) input.focus();
    });
  }

  // Combobox --------------------------------------------------------------------------------

  // Puts a field to search in front of a dropdown, which stays in the form and holds the choice.
  function combobox(root) {
    const select = root.querySelector('select');
    const template = root.querySelector('template');
    // An older browser keeps the dropdown.
    if (!template || !HTMLElement.prototype.showPopover) return;
    root.append(template.content);
    template.remove();
    const [control, input, popup, list, empty, status] = [
      'control', 'input', 'popup', 'list', 'empty', 'status',
    ].map((name) => part(root, 'combobox', name));
    const isWanted = select.autofocus || document.activeElement === select;
    // The label points to the field from here on.
    input.id = select.id;
    select.removeAttribute('id');
    list.setAttribute('aria-label', input.ariaLabel ?? input.labels[0]?.textContent.trim() ?? '');
    select.autofocus = false;
    select.hidden = true;
    let shown = [];
    let active = 0;
    let isOpen = false;
    let watching;

    // Selected text makes way for what is typed next.
    const rest = () => {
      input.value = select.selectedOptions[0]?.textContent.trim() ?? '';
      if (document.activeElement === input) input.select();
    };

    // The list lies above everything, so that no dialog cuts it off.
    function place() {
      const box = control.getBoundingClientRect();
      const below = window.innerHeight - box.bottom;
      popup.style.width = `${box.width}px`;
      popup.style.left = `${box.left}px`;
      const isAbove = below < popup.offsetHeight + 8 && box.top > below;
      popup.style.top = `${isAbove ? box.top - popup.offsetHeight - 4 : box.bottom + 4}px`;
    }

    function close() {
      if (!isOpen) return;
      isOpen = false;
      watching.abort();
      popup.hidePopover();
      input.setAttribute('aria-expanded', 'false');
      input.removeAttribute('aria-activedescendant');
    }

    function mark() {
      [...list.children].forEach((row, index) => {
        row.setAttribute('aria-selected', String(index === active));
      });
      if (!shown.length) {
        input.removeAttribute('aria-activedescendant');
        return;
      }
      input.setAttribute('aria-activedescendant', list.children[active].id);
      list.children[active].scrollIntoView({ block: 'nearest' });
    }

    function cell(tag, name, text) {
      const element = document.createElement(tag);
      element.dataset.scope = 'combobox';
      element.dataset.part = name;
      element.textContent = text;
      return element;
    }

    // Everything is there until something is typed.
    function draw(typed = '') {
      const words = typed.toLowerCase().split(/\s+/).filter(Boolean);
      shown = [...select.options].filter((option) => {
        const text = `${option.textContent} ${option.value}`.toLowerCase();
        return words.every((word) => text.includes(word));
      });
      active = Math.max(0, shown.findIndex((option) => option.selected));
      list.replaceChildren(
        ...shown.map((option, index) => {
          const row = cell('li', 'option', option.dataset.label);
          row.id = `${list.id}-${index}`;
          row.setAttribute('role', 'option');
          row.toggleAttribute('data-chosen', option.selected);
          if (option.dataset.note) row.append(' ', cell('span', 'note', option.dataset.note));
          return row;
        }),
      );
      empty.hidden = shown.length > 0;
      status.textContent = shown.length ? '' : empty.textContent;
      if (!isOpen) {
        isOpen = true;
        popup.showPopover();
        input.setAttribute('aria-expanded', 'true');
        watching = new AbortController();
        const { signal } = watching;
        window.addEventListener('resize', place, { signal });
        window.addEventListener('scroll', place, { signal, capture: true, passive: true });
      }
      place();
      mark();
    }

    function pick(option) {
      const isNew = !option.selected;
      select.value = option.value;
      rest();
      close();
      if (isNew) select.dispatchEvent(new Event('change', { bubbles: true }));
    }

    input.addEventListener('focus', () => input.select());
    input.addEventListener('input', () => draw(input.value));
    input.addEventListener('blur', () => {
      close();
      rest();
    });
    input.addEventListener('keydown', (event) => {
      // Enter also ends the entry of Chinese, Japanese and Korean text.
      if (event.isComposing) return;
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        if (!isOpen) {
          draw();
        } else if (shown.length) {
          const step = event.key === 'ArrowDown' ? 1 : -1;
          active = (active + step + shown.length) % shown.length;
          mark();
        }
      } else if (event.key === 'Enter') {
        event.preventDefault();
        if (!isOpen) draw();
        else if (shown[active]) pick(shown[active]);
      } else if (event.key === 'Escape' && isOpen) {
        // Closes only the list, not a dialog around it.
        event.stopPropagation();
        close();
        rest();
      }
    });
    // The press that opens the list would otherwise unselect the text after the click.
    control.addEventListener('mousedown', (event) => {
      if (!isOpen) event.preventDefault();
    });
    control.addEventListener('click', () => {
      input.focus();
      if (isOpen) return;
      rest();
      draw();
    });
    // Keeps the focus in the input while an option is clicked.
    popup.addEventListener('mousedown', (event) => event.preventDefault());
    list.addEventListener('click', (event) => {
      const row = event.target.closest('[role="option"]');
      if (row) pick(shown[[...list.children].indexOf(row)]);
    });
    rest();
    if (isWanted) input.focus({ preventScroll: true });
  }

  // Number field ----------------------------------------------------------------------------

  // Listens on the document, because a page can replace its fields.
  function step(input, by) {
    const min = Number(input.min || 0);
    const max = Number(input.max || Infinity);
    const value = Math.min(max, Math.max(min, Number(input.value) + by));
    // Only money has cents.
    input.value = input.step === 'any' ? value.toFixed(2) : String(Math.round(value));
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('change', { bubbles: true }));
  }

  document.addEventListener('click', (event) => {
    const button = event.target.closest('[data-scope="number-field"] [data-step]');
    if (!button) return;
    const root = button.closest('[data-scope="number-field"][data-part="root"]');
    step(part(root, 'number-field', 'input'), Number(button.dataset.step));
  });
  document.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    if (!event.target.matches('[data-scope="number-field"][data-part="input"]')) return;
    event.preventDefault();
    step(event.target, event.key === 'ArrowUp' ? 1 : -1);
  });

  // Prompt editor ---------------------------------------------------------------------------

  function promptEditor(root) {
    const text = root.querySelector('textarea');
    const view = part(root, 'prompt-editor', 'view');
    const modes = part(root, 'prompt-editor', 'modes');
    let request = new AbortController();

    async function preview() {
      const { signal } = request;
      view.setAttribute('aria-busy', 'true');
      try {
        const answer = await fetch(root.dataset.previewUrl, {
          method: 'POST',
          body: new URLSearchParams({ text: text.value }),
          signal,
        });
        if (!answer.ok) throw new Error(`status ${answer.status}`);
        const html = await answer.text();
        if (signal.aborted) return;
        // Safe: the server escapes all HTML in the text and drops links and images.
        view.innerHTML = html;
        if (!view.childElementCount) view.textContent = 'Nothing to preview yet.';
      } catch {
        if (signal.aborted) return;
        view.textContent = 'The preview did not load. Select Preview to try again.';
      }
      view.removeAttribute('aria-busy');
    }

    modes.addEventListener('click', (event) => {
      const button = event.target.closest('[data-mode]');
      if (!button) return;
      const showPreview = button.dataset.mode === 'preview';
      for (const mode of modes.children) {
        mode.setAttribute('aria-pressed', String(mode === button));
      }
      request.abort();
      request = new AbortController();
      if (showPreview && !text.hidden) view.style.minHeight = `${text.offsetHeight}px`;
      text.hidden = showPreview;
      view.hidden = !showPreview;
      if (showPreview) preview();
    });
    // The browser cannot point at a hidden field that it wants filled in.
    text.addEventListener('invalid', () => modes.querySelector('[data-mode="write"]').click());
  }

  // Message after saving --------------------------------------------------------------------

  // The server writes the message into the page. With a script it becomes a toast.
  function flash(message) {
    const show = window.Proa?.Sonner?.[message.dataset.flash];
    if (!show) return;
    show(message.textContent.trim());
    message.remove();
  }

  function enhance() {
    roots('folder-search').forEach(folderSearch);
    roots('combobox').forEach(combobox);
  }
  enhance();
  // A page can take over the content of another one without being loaded again.
  document.addEventListener('contentchange', enhance);
  roots('prompt-editor').forEach(promptEditor);
  document.querySelectorAll('[data-flash]').forEach(flash);
})();
