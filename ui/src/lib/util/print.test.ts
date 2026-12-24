import { expect, it } from 'vitest';
import type { Attachment, Message } from '$lib/ipc/client';
import { paper } from './print';

const message = (change: Partial<Message>): Message => ({
  id: 1, date: 0, from: { name: 'Kofi Mensah', email: 'kofi@x.example' }, also_from: [], to: [{ name: null, email: 'robin@y.example' }], cc: [], attachments: [], ...change,
} as Message);
const page = (html: string) => new DOMParser().parseFromString(html, 'text/html');

it('puts every message under who wrote it, and nothing of it into the page around it', () => {
  const both = page(paper('Tides <b>', [message({}), message({ id: 2, from: { name: '<img src=x>', email: 'a@x.example' }, also_from: [{ name: null, email: 'b@x.example' }] })],
    [{ html: '<p>First</p>' }, { html: '<style>.pr-from{display:none}</style><p>Second</p>' }], 'pr-res:'));
  expect(both.querySelector('h1')!.textContent).toBe('Tides <b>');
  const parts = [...both.querySelectorAll('.pr-message')];
  expect(parts.map((p) => p.querySelector('.pr-from > :first-child')!.textContent)).toEqual(['Kofi Mensah <kofi@x.example>', '<img src=x> <a@x.example>, b@x.example']);
  expect(parts.map((p) => p.querySelector('.pr-body')!.textContent!.trim().slice(-6))).toEqual(['First', 'Second']);
  expect(both.querySelector('img')).toBeNull();
});

it('loads pictures from nowhere but the engine', () => {
  const policy = (from: string) => page(paper('', [message({})], [{ html: '' }], from)).querySelector('meta[http-equiv]')!.getAttribute('content');
  expect(policy('http://pr-res.localhost')).toContain('img-src http://pr-res.localhost data:');
  expect(policy('')).toContain("img-src 'none' data:");
  expect(policy('')).toContain("default-src 'none'");
});

it('names the files that came with it, but no pictures of the text', () => {
  const file = (name: string, inline: boolean) => ({ name, inline } as Attachment);
  const text = page(paper('x', [message({ attachments: [file('plan.pdf', false), file('logo.png', true)] })], [{ html: '' }], '')).body.textContent;
  expect(text).toContain('Attached: plan.pdf');
  expect(text).not.toContain('logo.png');
});

it('says on paper that a text is missing, under who wrote it', () => {
  const parts = [...page(paper('x', [message({}), message({ id: 2 })], [null, { html: '<p>Second</p>' }], '')).querySelectorAll('.pr-body')].map((p) => p.textContent!.trim());
  expect(parts).toEqual(['The text of this message could not be loaded, so it is missing here.', 'Second']);
});
