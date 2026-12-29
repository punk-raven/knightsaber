/**
 * Proa UI - Hydration Runtime
 *
 * Changed for knightsaber: only the toasts are left, because the panel uses nothing else.
 */

(function() {
  'use strict';

  // ============================================================
  // SONNER (TOAST) COMPONENT
  // Faithful port of emilkowalski/sonner
  // ============================================================
  const Sonner = (() => {
    let toastId = 0;
    const toasts = new Map(); // id -> { el, timer, height }
    const GAP = 14;
    const VISIBLE_TOASTS_AMOUNT = 3;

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

  // Export for manual control if needed
  window.Proa = { Sonner };
})();
