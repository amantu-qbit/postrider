import { commands, type Command } from '$lib/state/commands';
import { showKeys } from '$lib/state/keys';
import { expect, test } from 'vitest';
import { find } from './find';

const show = (k: string) => showKeys(k, false);
const ids = (list: Command[]) => list.map((c) => c.id);
const search = (text: string) => { const { byKey, others } = find(commands, text, show); return { byKey: ids(byKey), others: ids(others) }; };

test('nothing typed shows everything', () => {
  expect(search('  ')).toEqual({ byKey: [], others: ids(commands) });
});
test('by name, from the start of its words', () => {
  expect(search('mark re').others).toEqual(['mark_read']);
  expect(search('arch').others).toEqual(['send_archive', 'archive', 'archive_older', 'archive_newer']);
  expect(search('mark unread').others).toEqual(['mark_unread']);
  expect(search('xyz')).toEqual({ byKey: [], others: [] });
});
test('by group', () => {
  expect(search('selecting').others).toHaveLength(commands.filter((c) => c.group === 'Selecting').length);
});
test('a key finds its command first, however it is written', () => {
  expect(search('e').byKey).toEqual(['archive']);
  expect(search('E').byKey).toEqual(['archive']);
  expect(search('#').byKey).toEqual(['trash']);
  expect(search('g i').byKey).toEqual(['go_inbox']);
  expect(search('G then I').byKey).toEqual(['go_inbox']);
  // Inside a message it is something else than everywhere else.
  expect(search('ctrl+k').byKey).toEqual(['link', 'palette']);
  expect(search('Mod+k').byKey).toEqual(['link', 'palette']);
});
test('no command appears twice', () => {
  const { byKey, others } = search('e');
  expect(others.filter((id) => byKey.includes(id))).toEqual([]);
});
test('by the name of a key', () => {
  expect(search('ctrl').others).toEqual(expect.arrayContaining(['undo', 'select_all', 'search', 'palette', 'settings']));
  expect(search('arrow').others).toEqual(['calendar_next', 'calendar_previous', 'next', 'previous']);
  expect(search('shift').others).toEqual(expect.arrayContaining(['mark_read', 'mark_unread', 'refresh']));
});
