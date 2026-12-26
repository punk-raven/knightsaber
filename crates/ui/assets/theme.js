/* The light or dark look. Follows the system until someone picks the other one. */
(() => {
  'use strict';

  const KEY = 'knightsaber-theme';
  const system = matchMedia('(prefers-color-scheme: dark)');
  const systemLook = () => (system.matches ? 'dark' : 'light');

  // A browser may refuse storage. The choice then lasts for one page.
  function chosen() {
    try {
      const look = localStorage.getItem(KEY);
      return look === 'light' || look === 'dark' ? look : null;
    } catch {
      return null;
    }
  }
  function choose(look) {
    try {
      // Picking the look of the system means following it again.
      if (look === systemLook()) localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, look);
    } catch {}
  }

  const root = document.documentElement;
  const show = () => {
    root.dataset.theme = chosen() ?? systemLook();
  };

  show();
  system.addEventListener('change', show);
  addEventListener('storage', show);
  document.addEventListener('click', (event) => {
    if (!event.target.closest('.pb-theme')) return;
    const look = root.dataset.theme === 'dark' ? 'light' : 'dark';
    choose(look);
    root.dataset.theme = look;
  });
})();
