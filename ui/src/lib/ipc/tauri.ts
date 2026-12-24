import { invoke } from '@tauri-apps/api/core';
import type { AppEvent } from './api.gen';
import { untilShown, type Closing, type Transport } from './client';

/** What the shell sends besides the events of the engine. See `docs/ARCHITECTURE.md`. */
interface Messages {
  engine: AppEvent;
  closing: null;
  leaving: null;
  'copy-link': { href: string };
  'files-dropped': { paths: string[]; x: number; y: number };
}

export function tauri(): Transport {
  // Set as long as mail is shown. While the app is locked there is nothing to save or to copy.
  let closing: Closing = async () => {};
  let leaving = (): void => {};
  let resolve = (_href: string): string | null => null;
  let dropped = (_paths: string[], _x: number, _y: number): void => {};
  let mail = untilShown(() => {});

  // Keys wait at the window until the page is done with the one before, and a busy computer is behind with them. Whoever
  // closes the window right after typing has pressed them all.
  let pressed = -Infinity;
  addEventListener('keydown', () => { pressed = performance.now(); }, true);
  async function typed(): Promise<void> {
    const end = performance.now() + 700;
    while (performance.now() < Math.min(pressed + 150, end)) await new Promise((r) => setTimeout(r, 30));
  }

  async function close(): Promise<void> {
    await typed();
    const answer = await closing(() => void invoke('window_stay')).catch(() => true);
    if (answer !== false) void invoke('window_close');
  }
  const receivers: { [K in keyof Messages]: (message: Messages[K]) => void } = {
    engine: (e) => mail.pass(e),
    closing: () => void close(),
    leaving: () => leaving(),
    'copy-link': ({ href }) => {
      const text = resolve(href);
      if (text) void invoke('copy_text', { text });
    },
    'files-dropped': ({ paths, x, y }) => dropped(paths, x, y),
  };

  // The interface has menus of its own. In text fields and on selected text the shell offers the usual
  // entries; messages are frames, whose events do not get here.
  addEventListener('contextmenu', (e) => {
    const field = e.target instanceof Element && e.target.closest('input, textarea, [contenteditable]');
    if (!field && document.getSelection()?.isCollapsed !== false) e.preventDefault();
  });

  return {
    call: (method, params) => invoke('rpc', { method, params: JSON.stringify(params) }),
    async listen(handler) {
      mail = untilShown(handler);
      // The shell calls this instead of using events of Tauri, which would need rights for the page.
      Object.defineProperty(window, '__postrider', {
        value: <K extends keyof Messages>(name: K, json: string) => receivers[name](JSON.parse(json) as Messages[K]),
      });
    },
    shell: {
      pickFiles: (options) => invoke('pick_files', { ...options }),
      pickFolder: (title) => invoke('pick_folder', { title }),
      pickSave: (options) => invoke('pick_save', { ...options }),
      onFileDrop: (handler) => (dropped = handler),
      onClosing(handler) {
        closing = handler;
        mail.shown();
      },
      onLeaving: (handler) => (leaving = handler),
      onCopyLink: (handler) => (resolve = handler),
      setBadge: (count) => void invoke('set_badge', { count }),
      active: () => void invoke('user_active'),
      zoom: (percent) => invoke('zoom', { percent }),
      renew: () => void invoke('window_renew').catch(() => location.reload()),
    },
  };
}
