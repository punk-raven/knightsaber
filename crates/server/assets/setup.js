// Makes the setup quicker. Every page also works without it.
(() => {
  'use strict';

  const TYPING_MS = 600;

  // The address of this server is tried out while it is typed -----------------------------------

  const create = document.querySelector('[data-create]');
  if (create) {
    const field = create.querySelector('[data-address]');
    const input = field.querySelector('input');
    const text = document.getElementById('address-state');
    const checked = create.elements.checked;
    let typing;
    let asked = 0;

    const show = (state, message, address) => {
      field.dataset.state = state;
      text.textContent = state === 'works' ? '' : message;
      // The server does not try again what has just been tried.
      checked.value = address;
      input.removeAttribute('aria-invalid');
    };

    const check = async () => {
      asked += 1;
      const number = asked;
      if (!input.value.trim()) return;
      try {
        const body = new URLSearchParams({ address: input.value });
        const response = await fetch('/setup/github/address', { method: 'POST', body });
        if (!response.ok) return;
        const answer = await response.json();
        // What is wrong with an address is only said once somebody has sent it.
        if (number === asked && answer.state !== 'bad') show(answer.state, answer.text, answer.address);
      } catch {
        // The form tries it as well.
      }
    };

    input.addEventListener('input', () => {
      asked += 1;
      clearTimeout(typing);
      show('unknown', '', '');
      typing = setTimeout(check, TYPING_MS);
    });
    if (field.dataset.state === 'unknown') check();

    // Whoever names an account means it.
    const names = { organization: create.elements.organization, me: create.elements.user };
    for (const [owner, name] of Object.entries(names)) {
      name.addEventListener('input', () => {
        document.getElementById(`owner-${owner}`).checked = true;
      });
    }

    // The preview of the App has the name that GitHub will get.
    const shown = create.querySelector('[data-app-name]');
    const showName = () => {
      const ending = names[create.elements.owner.value].value.trim() || '...';
      shown.textContent = `${shown.dataset.appName}-${ending}`.slice(0, shown.dataset.max);
    };
    create.addEventListener('input', showName);
    showName();
  }

  // On to GitHub --------------------------------------------------------------------------------

  document.querySelector('[data-send]')?.submit();

  // Forms whose answer takes a while ------------------------------------------------------------

  document.addEventListener('submit', (event) => {
    const form = event.target;
    if (!form.matches('[data-busy], [data-create]')) return;
    if (form.ariaBusy === 'true') event.preventDefault();
    form.ariaBusy = 'true';
  });
  window.addEventListener('pageshow', () => {
    for (const form of document.querySelectorAll('form[aria-busy]')) form.ariaBusy = null;
  });

  // The link for the owner ----------------------------------------------------------------------

  for (const place of document.querySelectorAll('span[data-copy]')) {
    if (!navigator.clipboard) break;
    place.hidden = false;
    const button = place.querySelector('button');
    const label = button.textContent;
    button.addEventListener('click', async () => {
      const text = document.getElementById(place.dataset.copy).textContent;
      try {
        await navigator.clipboard.writeText(text);
        button.textContent = 'Link copied';
      } catch {
        button.textContent = 'Select the link and copy it';
      }
      setTimeout(() => {
        button.textContent = label;
      }, 3000);
    });
  }
})();
