// Recipients on their way from one field to another. Pointer events, not the drag and drop of the
// browser: that one is switched off in webviews where the shell takes care of files dropped on them.
import { language, t } from '$lib/i18n/i18n.svelte';
import type { Address } from '$lib/ipc/client';
import type { Field, OpenDraft } from '$lib/state/draft.svelte';
import { addRecipients, sameAddress } from '$lib/util/recipients';

export const FIELDS: readonly Field[] = ['to', 'cc', 'bcc'];
export const fieldName: Record<Field, string> = { get to() { return t('compose.to'); }, get cc() { return t('compose.cc'); }, get bcc() { return t('compose.bcc'); } };
export interface Drag { items: readonly Address[]; x: number; y: number; over: { field: Field; at: number } | null }

export class Mover {
  drag = $state.raw<Drag | null>(null);
  #entry: () => OpenDraft;
  constructor(entry: () => OpenDraft) { this.#entry = entry; }

  /** Takes them out of the field they are in and puts them into another, or elsewhere in the same. */
  move(items: readonly Address[], from: Field, to: Field, at?: number): void {
    const { draft } = this.#entry();
    const taken = (a: Address) => items.some((i) => sameAddress(i.email, a.email));
    const rest = draft[from].filter((a) => !taken(a));
    // The place was counted with the ones that are now gone.
    const place = at === undefined ? undefined : to === from ? at - draft[from].slice(0, at).filter(taken).length : at;
    if (from === to) this.#entry().change({ [from]: addRecipients(rest, items, place) });
    else this.#entry().change({ [from]: rest, [to]: addRecipients(draft[to], items, place) });
  }

  /** Follows the pointer from a press on a recipient to its release. Without some distance it stays a click. */
  start(e: PointerEvent, from: Field, items: () => readonly Address[], released: () => void): void {
    const { clientX, clientY } = e;
    const move = (m: PointerEvent) => {
      if (!this.drag && Math.hypot(m.clientX - clientX, m.clientY - clientY) < 6) return;
      this.drag = { items: this.drag?.items ?? items(), x: m.clientX, y: m.clientY, over: this.#over(m.clientX, m.clientY) };
    };
    const end = (drop: boolean) => () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', cancel);
      window.removeEventListener('keydown', key, true);
      const { drag } = this;
      this.drag = null;
      if (drop && drag?.over) this.move(drag.items, from, drag.over.field, drag.over.at);
      released();
    };
    const up = end(true);
    const cancel = end(false);
    const key = (k: KeyboardEvent) => { if (k.key === 'Escape' && this.drag) { k.preventDefault(); k.stopPropagation(); cancel(); } };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', cancel);
    window.addEventListener('keydown', key, true);
  }
  #over(x: number, y: number): Drag['over'] {
    const box = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-recipients]');
    if (!box || box.dataset.recipients?.split(' ')[0] !== String(this.#entry().key)) return null;
    const chips = [...box.querySelectorAll('[data-chip]')];
    const at = chips.findIndex((c) => { const r = c.getBoundingClientRect(); return y < r.top || (y <= r.bottom && x < r.left + r.width / 2 !== language.rtl); });
    return { field: box.dataset.recipients.split(' ')[1] as Field, at: at < 0 ? this.#entry().draft[box.dataset.recipients.split(' ')[1] as Field].length : at };
  }
}
