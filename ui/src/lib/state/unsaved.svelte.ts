// Input that has not been saved yet must not disappear because someone clicked elsewhere.
import { router } from './router.svelte';
import { dialogs } from './ui.svelte';

export const discard = (): Promise<boolean> =>
  dialogs.confirm({ title: 'Discard your changes?', text: 'What you entered has not been saved.', confirm: 'Discard', cancel: 'Keep editing', danger: true });

/** Forms with unsaved input. There can be several on a page. */
const unsaved = new Set<symbol>();

/** For the script of a form: while `dirty` says so, nobody leaves the page without being asked. */
export function holdWhile(dirty: () => boolean): void {
  $effect(() => {
    if (!dirty()) return;
    const id = Symbol();
    unsaved.add(id);
    router.hold = discard;
    return () => { unsaved.delete(id); if (unsaved.size === 0) router.hold = null; };
  });
}
/** Before something with forms in it is closed on the same page. */
export const mayClose = async (): Promise<boolean> => unsaved.size === 0 || discard();
