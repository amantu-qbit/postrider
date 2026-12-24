import { afterEach, describe, expect, it, test, vi } from 'vitest';
import { portal } from '$lib/components/Popover.svelte';
import { giveBack, keepFocus, keepPlace, modal, place, topmost } from './focus';

const settled = () => new Promise((done) => setTimeout(done));
afterEach(() => document.body.replaceChildren());

function stage() {
  document.body.innerHTML = '<div><button id="a">a</button><button id="b">b</button></div><input>';
  const box = document.querySelector('div')!;
  const next = vi.fn();
  return { box, next, off: keepFocus(next)(box), a: document.getElementById('a')!, b: document.getElementById('b')! };
}

test('passes the keyboard on when what had it is gone', async () => {
  const { next, a } = stage();
  a.focus();
  a.remove();
  await settled();
  expect(next).toHaveBeenCalledOnce();
});

test('passes it on when what had it is out of use', async () => {
  const { next, a, b } = stage();
  a.focus();
  (b as HTMLButtonElement).disabled = true;
  await settled();
  expect(next).not.toHaveBeenCalled();
  (a as HTMLButtonElement).disabled = true;
  await settled();
  expect(next).toHaveBeenCalledOnce();
});

test('leaves it alone when something else has it, or never had it', async () => {
  const { next, a, b } = stage();
  b.remove();
  await settled();
  a.focus();
  document.querySelector('input')!.focus();
  a.remove();
  await settled();
  expect(next).not.toHaveBeenCalled();
});

test('goes back to where it was after a dialog, unless it is wanted somewhere else', () => {
  document.body.innerHTML = '<input id="a"><input id="b"><dialog><button>OK</button></dialog>';
  const [a, b] = ['a', 'b'].map((id) => document.getElementById(id)!);
  const dialog = document.querySelector('dialog')!;
  dialog.showModal = () => { dialog.open = true; dialog.querySelector('button')!.focus(); };
  a!.focus();
  const over = modal(dialog);
  expect(document.activeElement).toBe(dialog.querySelector('button'));
  dialog.remove();
  over();
  expect(document.activeElement).toBe(a);
  const again = modal(dialog);
  b!.focus();
  again();
  expect(document.activeElement).toBe(b);
});

test('stops with its element', async () => {
  const { next, off, a } = stage();
  a.focus();
  off();
  a.remove();
  await settled();
  expect(next).not.toHaveBeenCalled();
});

const page = (html: string): HTMLElement => { document.body.innerHTML = `<main>${html}</main>`; return document.querySelector('main')!; };
const get = (id: string) => document.getElementById(id)!;
const focused = () => document.activeElement?.id || document.activeElement?.tagName;
const later = () => new Promise((r) => setTimeout(r));
const row = (n: number) => `<li id="row${n}"><button id="a${n}">Open</button><span><button id="b${n}">More</button></span></li>`;

describe('the focus', () => {
  let stop = () => {};
  afterEach(() => stop());

  it('goes back to where it was', () => {
    page('<button id="one">One</button><button id="two">Two</button>');
    get('two').focus();
    const back = place(document.activeElement);
    get('two').blur();
    back();
    expect(focused()).toBe('two');
  });

  it('stays where somebody has put it meanwhile', () => {
    page('<button id="one">One</button><button id="two">Two</button>');
    get('two').focus();
    const back = place(document.activeElement);
    get('one').focus();
    back();
    expect(focused()).toBe('one');
  });

  it('goes to the same button of the next row when a row is deleted, and of the last one at the end', async () => {
    stop = keepPlace(page(`<ul>${row(1)}${row(2)}${row(3)}</ul>`));
    get('b2').focus();
    get('row2').remove();
    await later();
    expect(focused()).toBe('b3');
    get('row3').remove();
    await later();
    expect(focused()).toBe('b1');
  });

  it('finds something near it when the whole list is gone', async () => {
    stop = keepPlace(page(`<button id="far">Far</button><section><button id="new">New</button><div><ul id="list">${row(1)}</ul></div></section>`));
    get('b1').focus();
    get('list').outerHTML = '<p>None yet</p>';
    await later();
    expect(focused()).toBe('new');
  });

  it('comes back to a button that was switched off for a moment', async () => {
    stop = keepPlace(page('<button id="go">Go</button><button id="other">Other</button>'));
    const go = get('go') as HTMLButtonElement;
    go.focus();
    go.disabled = true;
    // What a browser does with the next picture.
    go.blur();
    await later();
    expect(focused()).toBe('BODY');
    go.disabled = false;
    await later();
    expect(focused()).toBe('go');
  });

  it('returns from a message that goes away to where it came from', async () => {
    page('<button id="list">List</button><div id="messages"><p id="m1"><button id="undo">Undo</button></p><p id="m2"><button id="other">Other</button></p></div>');
    stop = giveBack(get('messages'));
    get('list').focus();
    get('undo').focus();
    get('other').focus();
    get('m1').remove();
    await later();
    expect(focused()).toBe('other');
    get('m2').remove();
    await later();
    expect(focused()).toBe('list');
  });

  it('is left alone when the user has left', async () => {
    const main = page('<button id="one">One</button><p id="text">Text</p>');
    stop = keepPlace(main);
    get('one').focus();
    get('one').blur();
    await later();
    get('text').remove();
    await later();
    expect(focused()).toBe('BODY');
  });
});

describe('what lies on top', () => {
  const opened: (() => void)[] = [];
  /** As the browser would, which this one is not. */
  function openDialog(): HTMLDialogElement {
    const node = document.createElement('dialog');
    node.showModal = () => {};
    document.body.append(node);
    opened.push(modal(node));
    return node;
  }
  afterEach(() => { for (const close of opened.splice(0)) close(); });

  it('is the dialog that was opened last, as long as it is there', () => {
    expect(topmost()).toBeNull();
    const first = openDialog();
    const second = openDialog();
    expect(topmost()).toBe(second);
    opened.pop()!();
    expect(topmost()).toBe(first);
  });

  it('takes in menus and messages, which nobody could use behind it', () => {
    const menu = document.createElement('div');
    const off = portal(menu);
    expect(menu.parentElement).toBe(document.body);
    off();
    expect(menu.isConnected).toBe(false);
    const dialog = openDialog();
    portal(menu);
    expect(menu.parentElement).toBe(dialog);
  });
});
