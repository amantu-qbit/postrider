// Development and tests: the real engine behind `apps/bridge`, which serves this page as well. The
// cookie it sets with the page is the key to everything else.
import type { AppEvent } from './api.gen';
import { untilShown, type Transport } from './client';

export function bridge(): Transport {
  /** For tests, which have no dialogs, no desktop and no other window. */
  const stage = {
    /** What the next file dialogs return, as if the user had chosen it. */
    picks: [] as string[][],
    badge: 0,
    /** Does what closing the window does, and resolves with whether it is closed then. */
    close: async (): Promise<boolean> => true,
    /** What the shell does when the screen is locked. */
    leave: (): void => {},
    drop: async (_paths: string[], _x: number, _y: number): Promise<void> => {},
    copyLink: (_href: string): string | null => null,
  };
  Object.assign(window, { bridge: stage });

  async function post(path: string, body: unknown): Promise<unknown> {
    const r = await fetch(path, { method: 'POST', body: JSON.stringify(body) });
    const answer: unknown = await r.json();
    if (!r.ok) throw answer;
    return answer;
  }
  async function pick(): Promise<string[]> {
    const paths = stage.picks.shift() ?? [];
    await post('/test/allow', { paths });
    return paths;
  }
  let mail = untilShown(() => {});

  return {
    call: (method, params) => post(`/rpc/${method}`, params),
    listen(handler) {
      mail = untilShown(handler);
      return new Promise((resolve, reject) => {
        const ws = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/events`);
        ws.onopen = () => resolve();
        ws.onerror = () => reject(new Error('The development bridge is not running'));
        ws.onmessage = (m) => mail.pass(JSON.parse(String(m.data)) as AppEvent);
      });
    },
    shell: {
      pickFiles: pick,
      pickFolder: async () => (await pick())[0] ?? null,
      pickSave: async () => (await pick())[0] ?? null,
      onFileDrop(handler) {
        stage.drop = async (paths, x, y) => {
          await post('/test/allow', { paths });
          handler(paths, x, y);
        };
      },
      onClosing(handler) {
        stage.close = () =>
          new Promise((closed) => {
            const late = setTimeout(() => closed(true), 1500);
            const stay = () => clearTimeout(late);
            void handler(stay).then((answer) => closed(answer !== false), () => closed(true));
          });
        mail.shown();
      },
      onLeaving: (handler) => (stage.leave = handler),
      onCopyLink: (handler) => (stage.copyLink = handler),
      setBadge: (count) => (stage.badge = count),
      active: () => void post('/shell/active', {}),
    },
  };
}
