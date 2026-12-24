import { beforeAll, describe, expect, it } from 'vitest';
import type { DraftAttachment } from '$lib/ipc/client';
import { app } from '$lib/state/app.svelte';
import { BLANK, forEditor, forStorage, usedPictures } from './pictures';
import { clean } from './sanitize';

beforeAll(() => { app.resourceBase = 'postrider://localhost'; });
const file = (content_id: string | null, preview_url: string | null): DraftAttachment => ({ id: '1', name: 'a.png', mime: 'image/png', size: 1, content_id, preview_url, was_encrypted: false });

describe('pictures in the text', () => {
  const files = [file('img1@postrider', 'postrider://localhost/draft/7/1'), file('img2@postrider', null)];
  it('are shown from the address of the attachment, and stored by name', () => {
    const stored = '<div>a<img src="cid:img1@postrider" alt="a chart" style="width: 320px;">b</div>';
    const shown = forEditor(stored, files);
    expect(shown).toBe('<div>a<img src="postrider://localhost/draft/7/1" data-cid="img1@postrider" alt="a chart" style="width: 320px;">b</div>');
    expect(forStorage(clean(shown, 'draft'))).toBe(stored);
  });
  it('are not lost when they cannot be shown', () => {
    const stored = '<img src="cid:img2@postrider"><img src="cid:gone@postrider" alt="z">';
    expect(forEditor(stored, files)).toContain(BLANK);
    expect(forStorage(forEditor(stored, files))).toBe(stored);
  });
  it('from the web stay what they are and are not loaded', () => {
    const stored = '<img data-src="https://x.example/a.png?b=1&amp;c=2" class="pr-blocked">';
    const shown = clean(forEditor(stored, []), 'draft');
    expect(shown).toContain(`src="${BLANK}"`);
    expect(forStorage(shown)).toBe(stored);
  });
  it('that belong to the original message keep their address', () => {
    const stored = '<img src="postrider://localhost/part/7/2">';
    expect(forStorage(forEditor(stored, files))).toBe(stored);
  });
  it('survive any number of rounds, with any spelling', () => {
    for (const one of ["<IMG alt='a\"b' SRC='cid:img1@postrider'>", '<img src=cid:img1@postrider>', '<img src="cid:img1@postrider" alt="data-cid=&quot;x&quot;">', '<img alt="x > y" src="cid:img1@postrider">']) {
      const once = forStorage(forEditor(one, files));
      expect(once, one).toMatch(/src="cid:img1@postrider"/);
      expect(forStorage(forEditor(once, files))).toBe(once);
    }
  });
  it('are counted, so that removed ones are not sent', () => {
    expect([...usedPictures(forEditor('<img src="cid:img1@postrider"><img src="cid:img2@postrider">', files))]).toEqual(['img1@postrider', 'img2@postrider']);
    expect(usedPictures('text').size).toBe(0);
  });
  it('do not slow down a long text without them', () => {
    const html = '<div dir="auto">some words</div>'.repeat(8000);
    const start = process.cpuUsage();
    forStorage(html);
    expect(process.cpuUsage(start).user / 1000).toBeLessThan(60);
  });
  it('leaves out a pasted picture until it is attached, and then finds it again', () => {
    const src = 'data:image/png;base64,AAAA';
    const shown = `<div>a<img src="${src}" data-pending="1" alt="x">b</div>`;
    expect(forStorage(shown)).toBe('<div>ab</div>');
    expect(forStorage(shown, new Map([[src, 'img7@postrider']]))).toBe('<div>a<img src="cid:img7@postrider" alt="x">b</div>');
  });
});
