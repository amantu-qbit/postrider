import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ActionReq, Message, ThreadDetail, ThreadRow } from '$lib/ipc/client';
import { act, describeFailure, dragged, everythingIn, inInbox, mailboxName, removal } from './actions.svelte';
import { app } from './app.svelte';
import { conversation } from './conversation.svelte';
import { list } from './list.svelte';
import type { Command } from './commands';
import { match } from './keys';
import { cancel } from './outbox';
import { INBOX, router } from './router.svelte';
import { dialogs, selection, toasts } from './ui.svelte';
import { forgetAll, undoLast } from './undo';

const undone = vi.hoisted(() => [] as unknown[]);
const engine = vi.hoisted(() => ({
  rows: [] as object[], applied: [] as unknown[], count: 1, refused: new Set<number>(),
  /** If it is there, no action is answered until what it leaves here is called. */
  held: null as (() => void)[] | null,
  /** The next action fails with this. */
  failure: null as object | null,
  /** The next action does a part of it, and then this happens. */
  stop: null as object | null,
}));
vi.mock('$lib/ipc/client', async (original) => ({
  ...(await original<object>()),
  rpc: async (method: string, params: { action_id?: number; draft_id?: number; outbox_id?: number }) => {
    const no = (id: number | undefined) => { if (id !== undefined && engine.refused.has(id)) throw { kind: 'network', message: 'There is no connection.' }; };
    switch (method) {
      case 'actions.undo': undone.push(params.action_id); return {};
      case 'threads.list': return { total: engine.rows.length, unread: 0, coverage: 'complete', up_to: 1, query_error: null, items: engine.rows };
      case 'drafts.discard': no(params.draft_id); return { undo: 100 + params.draft_id! };
      case 'outbox.cancel': no(params.outbox_id); return {};
      case 'actions.apply':
        engine.applied.push(params);
        {
          const token = 54 + engine.applied.length;
          const { failure } = engine;
          engine.failure = null;
          if (engine.held) await new Promise<void>((done) => engine.held!.push(done));
          if (failure) throw failure;
          const error = engine.stop;
          engine.stop = null;
          return { undo: engine.count > 0 ? token : null, count: engine.count, error };
        }
      default: return {};
    }
  },
}));

describe('doing something to mail', () => {
  const said = () => toasts.items.map((t) => t.text);
  const applied = () => engine.applied as ActionReq[];
  const drafts = { type: 'role', role: 'drafts', account_id: null, category: null } as const;
  const show = async (rows: Partial<ThreadRow>[], view: typeof INBOX | typeof drafts = INBOX) => {
    engine.rows = rows;
    router.openView(view);
    list.clear();
    list.open(view);
    await vi.waitFor(() => expect(list.loaded).toBe(true));
  };
  beforeEach(async () => {
    Object.assign(engine, { applied: [], count: 1, held: null, failure: null });
    engine.refused.clear();
    undone.length = 0;
    toasts.clear();
    selection.clear();
    conversation.detail = null;
    conversation.unseen = new Map();
    app.settings = { ...app.settings, after_archive: 'older', reading_pane: 'off' };
    forgetAll();
    await show([{ id: 1 }, { id: 2 }, { id: 3 }, { id: 4 }]);
  });

  it('works from the sidebar, whatever is on the screen', async () => {
    router.settings('general');
    await act({ type: 'mark_read' }, everythingIn(INBOX));
    await show([], drafts);
    await act({ type: 'mark_read' }, everythingIn(INBOX));
    expect(applied()).toHaveLength(2);
    expect(said()).toContain('Conversation marked as read');
  });

  it('leaves the user alone who has gone elsewhere meanwhile', async () => {
    router.openThread(2);
    engine.held = [];
    const done = act({ type: 'archive' });
    router.openThread(4);
    engine.held[0]!();
    await done;
    expect(router.thread).toBe(4);
  });

  it('goes on to the next one, but not to one that is leaving as well', async () => {
    router.openThread(2);
    await act({ type: 'archive' }, { type: 'threads', ids: [2, 3], view: INBOX });
    expect(router.thread).toBe(4);
  });

  it('is done with a conversation that was filed, wherever it was opened', async () => {
    const all = { type: 'all', account_id: null } as const;
    await show([{ id: 1 }, { id: 2 }, { id: 3 }], all as never);
    router.openThread(2);
    await act({ type: 'archive' });
    expect(router.thread).toBe(3);
    // These change something about it, and it stays.
    for (const type of ['star', 'important', 'mark_read', 'move_to_inbox'] as const) await act({ type });
    expect(router.thread).toBe(3);
    await act({ type: 'mark_unread' });
    expect(router.thread).toBe(null);
  });

  it('says so if it has stopped halfway, and keeps the selection for another try', async () => {
    selection.set([1, 2, 3]);
    engine.count = 2;
    engine.stop = { kind: 'storage', message: 'The disk is full' };
    await act({ type: 'archive' });
    expect(said()).toEqual(['2 conversations archived', 'Not all of them were changed. The disk is full']);
    expect(selection.ids.size).toBe(3);
    // What was done can be taken back all the same.
    undoLast();
    await vi.waitFor(() => expect(undone).toHaveLength(1));
  });

  it('puts mail into another tab, and offers the same for what its senders write later', async () => {
    const target = { type: 'threads', ids: [2, 3], view: { ...INBOX, category: 'primary' } } as const;
    selection.set(target.ids);
    engine.count = 2;
    await act({ type: 'set_category', category: 'promotions', always: false }, { ...target, ids: [...target.ids] });
    expect(selection.any).toBe(false);
    const { text, action, also } = toasts.items.at(-1)!;
    expect([text, action?.label, also?.label]).toEqual(['2 conversations moved to Promotions', 'Undo', 'Always for these senders']);
    also!.run();
    await vi.waitFor(() => expect(said()).toContain('Mail from these senders goes to Promotions from now on'));
    expect(applied().at(-1)).toEqual({ target, action: { type: 'set_category', category: 'promotions', always: true } });
    // That was the answer, and it is not asked again.
    expect(toasts.items.at(-1)!.also).toBeUndefined();
  });

  it('goes the way that was asked for, whatever the setting says', async () => {
    app.settings = { ...app.settings, after_archive: 'list' };
    router.openThread(2);
    await act({ type: 'archive' }, undefined, { go: 1 });
    expect(router.thread).toBe(3);
    await act({ type: 'archive' }, undefined, { go: -1 });
    expect(router.thread).toBe(2);
  });

  it('says nothing was done if nothing was, and still knows what can be undone', async () => {
    await act({ type: 'archive' }, { type: 'threads', ids: [1], view: INBOX });
    engine.count = 0;
    await act({ type: 'archive' }, { type: 'threads', ids: [2], view: INBOX });
    expect(said()).toEqual(['Nothing has changed']);
    undoLast();
    expect(undone).toEqual([55]);
  });

  it('says what was taken back, also if it said nothing when it was done', async () => {
    await act({ type: 'star' }, { type: 'threads', ids: [1], view: INBOX });
    expect(said()).toEqual([]);
    undoLast();
    await vi.waitFor(() => expect(said()).toEqual(['Undone: Star added']));
  });

  it('does something once if the key was pressed twice', async () => {
    engine.held = [];
    const first = act({ type: 'trash' }, { type: 'threads', ids: [1], view: INBOX });
    const second = act({ type: 'trash' }, { type: 'threads', ids: [1], view: INBOX });
    engine.held[0]!();
    await Promise.all([first, second]);
    expect(applied()).toHaveLength(1);
    engine.held = null;
    await act({ type: 'trash' }, { type: 'threads', ids: [1], view: INBOX });
    expect(applied()).toHaveLength(2);
  });

  it('is taken back as soon as it is done if the key was pressed before, and nothing moves on', async () => {
    const other = act({ type: 'archive' }, { type: 'threads', ids: [4], view: INBOX });
    await other;
    toasts.clear();
    router.openThread(2);
    selection.set([1, 2]);
    engine.held = [];
    const done = act({ type: 'archive' }, { type: 'threads', ids: [2], view: INBOX });
    undoLast();
    undoLast();
    expect(undone).toEqual([]);
    engine.held[0]!();
    await done;
    expect(undone).toEqual([56]);
    expect(router.thread).toBe(2);
    expect([...selection.ids]).toEqual([1, 2]);
    // Only that is said, and not that it was archived before.
    await vi.waitFor(() => expect(said()).toEqual(['Undone: Conversation archived']));
    // From now on the key is about what was done before.
    undoLast();
    expect(undone).toEqual([56, 55]);
  });

  it.each([[0, 1], [1, 0]])('takes back the later of two, whichever is answered first', async (...order) => {
    engine.held = [];
    const show = vi.spyOn(toasts, 'show');
    const both = [act({ type: 'snooze', until: 1 }, { type: 'threads', ids: [1], view: INBOX }), act({ type: 'archive' }, { type: 'threads', ids: [2], view: INBOX })];
    undoLast();
    for (const i of order) { engine.held[i]!(); await both[i]; }
    expect(undone).toEqual([56]);
    // That is what was done last, so it is what the note says in the end.
    await vi.waitFor(() => expect(show.mock.calls.map(([text]) => text)).toContain('Undone: Conversation archived'));
    expect(show.mock.calls.at(-1)?.[0]).toBe('Undone: Conversation archived');
    show.mockRestore();
  });

  it('shows the failure of an action that was to be taken back, and undoes nothing', async () => {
    await act({ type: 'archive' }, { type: 'threads', ids: [1], view: INBOX });
    toasts.clear();
    engine.failure = { kind: 'network', message: 'There is no connection.' };
    const done = act({ type: 'trash' }, { type: 'threads', ids: [2], view: INBOX });
    undoLast();
    await done;
    expect(said()).toEqual(['There is no connection.']);
    expect(undone).toEqual([]);
  });

  it('means the last word: done, taken back, and done after all', async () => {
    const archive = () => act({ type: 'archive' }, { type: 'threads', ids: [1], view: INBOX });
    const done = archive();
    undoLast();
    await archive();
    await done;
    expect(applied()).toHaveLength(1);
    expect(undone).toEqual([]);
    expect(said()).toEqual(['Conversation archived']);
  });

  it('brings drafts back that were on their way out when the key was pressed', async () => {
    await show([{ id: 1, draft_id: 11 }, { id: 2, draft_id: 12 }], drafts);
    selection.set([1, 2]);
    const done = act({ type: 'trash' });
    undoLast();
    await done;
    expect(undone).toEqual([111, 112]);
    await vi.waitFor(() => expect(said()).toEqual(['Undone: 2 drafts discarded']));
  });

  it('keeps what was discarded undoable if some of it could not be', async () => {
    await show([{ id: 1, draft_id: 11 }, { id: 2, draft_id: 12 }, { id: 3, draft_id: 13 }], drafts);
    engine.refused.add(12);
    selection.set([1, 2, 3]);
    await act({ type: 'trash' });
    expect(said()).toEqual(['There is no connection.', '2 drafts discarded']);
    expect([...selection.ids]).toEqual([2]);
    undoLast();
    expect(undone).toEqual([111, 113]);
  });

  it('stops every message that can still be stopped', async () => {
    engine.refused.add(21);
    await cancel([21, 22, 23]);
    expect(said()).toEqual(['There is no connection.', 'Not sent. 2 messages are in Drafts']);
  });

  it('closes a conversation when its only message is deleted, and calls it a message', async () => {
    router.openThread(2);
    conversation.detail = { id: 2, messages: [{ id: 20 } as Message] } as ThreadDetail;
    await act({ type: 'trash' }, { type: 'messages', ids: [20] });
    expect(router.thread).toBe(3);
    expect(said()).toEqual(['Message moved to Trash']);
  });

  it('leaves alone what has come into the open conversation and nobody has seen yet', async () => {
    const letters = (...ids: number[]) => ({ id: 2, messages: ids.map((id) => ({ id, outgoing: id === 26 })) }) as unknown as ThreadDetail;
    router.openThread(2);
    conversation.detail = letters(20, 21, 25, 26);
    conversation.unseen = new Map([[25, 'below']]);
    await act({ type: 'archive' });
    expect(applied()).toEqual([{ action: { type: 'archive' }, target: { type: 'open', id: 2, view: INBOX, up_to: 24 } }]);
    expect(said()).toEqual(['Conversation archived. The new message stays where it is']);
    expect(router.thread).toBe(3);
    toasts.clear();
    undoLast();
    await vi.waitFor(() => expect(said()).toEqual(['Undone: Conversation archived']));

    // Everything that is there was on the screen. What has come meanwhile, and is not known here yet, is not meant either.
    conversation.unseen = new Map();
    router.openThread(2);
    await act({ type: 'star' });
    expect(applied().at(-1)!.target).toMatchObject({ type: 'open', up_to: 26 });
    // Who does not want to hear of it any more does not want to hear of that.
    conversation.unseen = new Map([[25, 'below']]);
    await act({ type: 'mute' });
    expect(applied().at(-1)!.target).toEqual({ type: 'threads', ids: [2], view: INBOX });
  });

  it('names what lies in Trash if the list does not say that it does', async () => {
    const [trash, label] = [{ id: 8, account_id: 1, kind: 'folder', role: 'trash' }, { id: 5, account_id: 1, kind: 'label', role: null }];
    app.mailboxes = [trash, label] as never;
    const gone = (id: number) => ({ id, mailbox_ids: [8, 5], outbox: null }) as unknown as Message;
    const key = (name: string) => void (match(name, '') as Command | undefined)?.run();
    const ask = async (query: string) => {
      const view = { type: 'search', query, account_id: null } as const;
      await show([{ id: 1 }, { id: 2 }], view as never);
      router.openThread(2);
      conversation.detail = { id: 2, messages: [gone(20), gone(21)] } as ThreadDetail;
      key('#');
      const { title } = dialogs.current!;
      dialogs.current?.resolve('');
      await vi.waitFor(() => expect(engine.applied).toHaveLength(1));
      return [title, engine.applied.pop()];
    };
    const action = { type: 'delete_forever' };
    expect(await ask('ship in:anywhere')).toEqual(['Delete 2 messages forever?', { action, target: { type: 'messages', ids: [20, 21] } }]);
    expect(await ask('ship in:trash')).toEqual(['Delete this conversation forever?', { action, target: { type: 'open', id: 2, view: { type: 'search', query: 'ship in:trash', account_id: null }, up_to: 21 } }]);
    // Some of it is still somewhere else, so that goes to the trash.
    conversation.detail = { id: 2, messages: [gone(20), { ...gone(21), mailbox_ids: [5] }] } as ThreadDetail;
    router.openThread(2);
    key('#');
    await vi.waitFor(() => expect(engine.applied).toMatchObject([{ action: { type: 'trash' } }]));
  });

  it('asks about messages when it deletes messages', async () => {
    const asked = act({ type: 'delete_forever' }, { type: 'messages', ids: [20, 21] });
    expect(dialogs.current?.title).toBe('Delete 2 messages forever?');
    dialogs.current?.resolve(null);
    await asked;
    expect(applied()).toHaveLength(0);
  });
});

describe('taking something out of the view it is in', () => {
  const box = (id: number, kind: 'label' | 'folder', role: string | null = null) => ({ id, account_id: 1, kind, role, name: `box ${id}`, parent_id: null, hidden: false, selectable: true });
  const account = (multi_mailbox: boolean) => ({ id: 1, enabled: true, caps: { multi_mailbox } });
  beforeEach(() => { app.mailboxes = [box(1, 'folder', 'inbox'), box(5, 'label'), box(6, 'folder')] as never; });

  it('depends on the view, and on whether mail can be in several places', () => {
    app.accounts = [account(false)] as never;
    const place = (role: string) => ({ type: 'role', role, account_id: null, category: null }) as never;
    expect(removal(INBOX)).toEqual({ type: 'archive' });
    expect(removal({ type: 'starred', account_id: null })).toEqual({ type: 'unstar' });
    expect(removal({ type: 'snoozed', account_id: null })).toEqual({ type: 'unsnooze' });
    expect(removal(place('trash'))).toEqual({ type: 'move_to_inbox' });
    expect(removal(place('important'))).toEqual({ type: 'not_important' });
    expect(removal({ type: 'mailbox', mailbox_id: 5 })).toEqual({ type: 'remove_label', mailbox_id: 5 });
    expect(removal({ type: 'mailbox', mailbox_id: 6 })).toEqual({ type: 'archive' });
    expect(removal({ type: 'search', query: 'x in:trash', account_id: null })).toEqual({ type: 'move_to_inbox' });
    app.accounts = [account(true)] as never;
    expect(removal({ type: 'mailbox', mailbox_id: 6 })).toEqual({ type: 'remove_label', mailbox_id: 6 });
    for (const v of [place('sent'), place('junk'), { type: 'all', account_id: null } as never, { type: 'search', query: 'x', account_id: null } as never]) expect(removal(v)).toBe(null);
  });

  it('knows from a row whether there is something to archive', () => {
    const row = (...label_ids: number[]) => ({ label_ids }) as unknown as ThreadRow;
    const search = { type: 'search', query: 'x', account_id: null } as never;
    expect([inInbox(row(), INBOX), inInbox(row(5), search), inInbox(row(5, 1), search)]).toEqual([true, false, true]);
  });
});

describe('dragging', () => {
  /** What the browser hands from the row to the place under the pointer. */
  const pointer = () => {
    const kinds: string[] = [];
    return { effectAllowed: '', setData: (kind: string) => kinds.push(kind), types: kinds } as unknown as DataTransfer;
  };
  it('offers only what is possible: mail stays in its account', () => {
    const data = pointer();
    const e = { dataTransfer: data } as DragEvent;
    expect(dragged.over(e)).toBe(false);
    dragged.start(data, { type: 'threads', ids: [1, 2], view: INBOX }, [7, 7]);
    expect([dragged.over(e), dragged.over(e, 7), dragged.over(e, 8)]).toEqual([true, true, false]);
    dragged.start(data, { type: 'threads', ids: [1, 3], view: INBOX }, [7, 8]);
    expect([dragged.over(e), dragged.over(e, 7), dragged.over(e, 8)]).toEqual([true, false, false]);
    // Nothing is known of what is not loaded. Then the engine says so.
    dragged.start(data, everythingIn(INBOX), []);
    expect(dragged.over(e, 8)).toBe(true);
  });
});

describe('what the server has refused', () => {
  const gone = { kind: 'not_found', message: 'It does not exist on the server any more' } as const;
  const name = (id: number) => (id === 1 ? 'Lunch' : null);
  it('is said with the name of the mailbox, if there is one', () => {
    expect(describeFailure({ type: 'move', mailbox_id: 1 }, 1, gone, name)).toBe('Could not move a conversation to Lunch. It does not exist on the server any more');
    expect(describeFailure({ type: 'add_label', mailbox_id: 1 }, 1, gone, name)).toBe('Could not add the label Lunch. It does not exist on the server any more');
  });
  it('is about the folder as it was called, although it is gone by now', () => {
    app.mailboxes = [{ id: 3, account_id: 1, kind: 'folder', role: null, name: 'Short lived' }] as never;
    expect(mailboxName(3)).toBe('Short lived');
    app.mailboxes = [];
    expect(describeFailure({ type: 'move', mailbox_id: 3 }, 1, gone, mailboxName)).toBe('Could not move a conversation to Short lived. It does not exist on the server any more');
    expect(mailboxName(4)).toBe(null);
  });
  it('makes sense without one, because another device has deleted it', () => {
    expect(describeFailure({ type: 'move', mailbox_id: 2 }, 3, gone, name)).toBe('Could not move 3 conversations to a folder. It does not exist on the server any more');
    expect(describeFailure({ type: 'add_label', mailbox_id: 2 }, 1, gone, name)).toBe('Could not add the label. It does not exist on the server any more');
  });
});
