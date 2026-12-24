import { expect, it } from 'vitest';
import { rank, score } from './rank';

const things = ['Archive', 'Mark as read', 'Mark as unread', 'Mark as important', 'Move to…', 'Trash', 'Label…', 'Add an account', 'Switch between light and dark'];
const find = (q: string) => rank(things, q, (t) => t);

it('puts the obvious match first', () => {
  expect(find('arc')[0]).toBe('Archive');
  expect(find('read')[0]).toBe('Mark as read');
  expect(find('mark imp')[0]).toBe('Mark as important');
  expect(find('dark')[0]).toBe('Switch between light and dark');
  expect(find('mtu')).toEqual([]);
});
it('keeps the order without a query, and finds nothing for nonsense', () => {
  expect(find('')).toEqual(things);
  expect(find('zzz')).toEqual([]);
  expect(score('Label', 'lbl')).toBeGreaterThan(0);
});
