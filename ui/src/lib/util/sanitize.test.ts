import { beforeAll, describe, expect, it } from 'vitest';
import { app } from '$lib/state/app.svelte';
import { registerLinks } from '$lib/state/links';
import { clean } from './sanitize';

beforeAll(() => { app.resourceBase = 'postrider://localhost'; });

const hostile = [
  '<script>alert(1)</script>x', '<img src=x onerror=alert(1)>', '<svg><script>alert(1)</script></svg>', '<a href="javascript:alert(1)">x</a>', '<a href=" java\nscript:alert(1)">x</a>',
  '<iframe srcdoc="<script>alert(1)</script>"></iframe>', '<form action="https://evil.example"><input name=q></form>', '<math><mi//xlink:href="data:x,<script>alert(1)</script>">',
  '<style>*{display:none}</style>x', '<link rel=stylesheet href=//evil.example>', '<base href="https://evil.example">', '<meta http-equiv=refresh content="0;url=//evil.example">', '<div id=app name=settings>x</div>',
  '<noscript><p title="</noscript><img src=x onerror=alert(1)>">', '<button formaction="javascript:alert(1)">x</button>', '<object data="x"></object><embed src="x">', '<video src="https://evil.example/x"></video>',
  '<img src="data:image/svg+xml;base64,PHN2Zz4=">', '<img src="data:text/html;base64,PHN2Zz4=">', '<a href="data:text/html,<script>alert(1)</script>">x</a>', '<a href="file:///etc/passwd">x</a>',
];

describe('clean', () => {
  it('leaves nothing that runs, loads or navigates', () => {
    for (const h of hostile) expect(clean(h), h).not.toMatch(/script|onerror|svg|iframe|<form|<input|style|<link|<base|<meta|\bid=|\bname=|evil|<button|<object|<embed|<video|<img|data:|file:/i);
  });
  it('is stable: cleaning twice changes nothing', () => {
    for (const h of [...hostile, '<p style="color:red;margin:1px 2px">a<b>b</p>c</b><table><tr><td>x', '<div><p>a<div>b</p></div>']) expect(clean(clean(h)), h).toBe(clean(h));
  });
  it('keeps text from covering or leaving its place, or hiding in it', () => {
    const s = clean('<div style="position:fixed;inset:0;z-index:99;opacity:0;display:none;transform:scale(9);margin-left:-900px;font-size:0;color:red">x</div>');
    expect(s).toBe('<div style="color: red;">x</div>');
  });
  it('knows hidden text by its size, whatever the unit', () => {
    for (const v of ['font-size: 1px', 'font-size: 0.1em', 'font-size: 3%', 'font-size: 0.01in', 'line-height: 0', 'line-height: 1%', 'width: 0px', 'width: 99999px', 'max-width: 1px', 'height: 4px', 'max-height: 0px', 'text-indent: 9999px', 'letter-spacing: 900px', 'margin-left: 5000px', 'color: rgba(0, 0, 0, 0)', 'color: rgba(10, 20, 30, 0.05)']) expect(clean(`<p style="${v}">x</p>`), v).toBe('<p>x</p>');
    for (const v of ['font-size: 0.8em', 'font-size: 85%', 'font-size: 9pt', 'line-height: 1.4', 'line-height: 120%', 'line-height: 18px', 'width: 100%', 'max-width: 600px', 'text-indent: 2em', 'margin-left: 40px', 'color: rgba(0, 0, 0, 0.87)', 'border-top-width: 1px']) expect(clean(`<p style="${v}">x</p>`), v).toBe(`<p style="${v};">x</p>`);
  });
  it('leaves thin lines and the heights of tables alone', () => {
    for (const h of ['<div style="height: 1px; background-color: rgb(200, 200, 200);"></div>', '<table><tbody><tr><td style="height: 40px; width: 5%;">x</td></tr></tbody></table>']) expect(clean(h), h).toBe(h);
  });
  it('takes no addresses and no variables from styles', () => {
    for (const v of ['background:url(https://evil.example/x)', 'background-color:var(--bg)', 'list-style-type:url(x)', 'font-family:"a\\"b"', 'width:calc(100vw * 9)', 'color:env(x)']) expect(clean(`<p style='${v}'>x</p>`), v).toBe('<p>x</p>');
  });
  it('keeps what makes text look as it should', () => {
    expect(clean('<p style="color: rgb(1, 2, 3); font-weight: bold; text-align: center">a <b>b</b> <i>c</i></p><ul><li>d</li></ul>')).toBe('<p style="color: rgb(1, 2, 3); font-weight: bold; text-align: center;">a <b>b</b> <i>c</i></p><ul><li>d</li></ul>');
    expect(clean('<a href="https://x.example/a?b=c&amp;d">x</a><a href="mailto:a@b.example">y</a>')).toBe('<a href="https://x.example/a?b=c&amp;d">x</a><a href="mailto:a@b.example">y</a>');
    expect(clean('<div class="pr-signature big">x</div>')).toBe('<div class="pr-signature">x</div>');
  });
  it('shows only pictures that are here already', () => {
    const png = 'data:image/png;base64,iVBORw0KGgo=';
    for (const src of [png, 'cid:img1@postrider', 'postrider://localhost/draft/7/1']) expect(clean(`<img src="${src}" alt="a">`), src).toBe(`<img src="${src}" alt="a">`);
    for (const src of ['https://evil.example/x.png', '//evil.example/x', 'postrider://localhost.evil.example/x', 'postrider://localhost/../rpc', 'blob:x', 'x.png']) expect(clean(`a<img src="${src}">b`), src).toBe('ab');
  });
  it('keeps the address of a picture on the web only in our own drafts', () => {
    const blocked = '<img data-src="https://x.example/a.png" class="pr-blocked">';
    expect(clean(blocked, 'draft')).toBe(blocked);
    expect(clean(blocked)).toBe('');
    expect(clean('<img data-src="javascript:alert(1)">a<p data-src="https://x.example/">b</p>', 'draft')).toBe('a<p>b</p>');
  });
  it('turns the links of a message that is shown into real ones', () => {
    const forget = registerLinks(7, [{ url: 'https://x.example/plan', text: 'plan' } as Parameters<typeof registerLinks>[1][number]]);
    expect(clean('<a href="pr-link:7/0">plan</a>')).toBe('<a href="https://x.example/plan">plan</a>');
    forget();
    expect(clean('<a href="pr-link:7/0" title="https://x.example/b">plan</a>')).toBe('<a href="https://x.example/b" title="https://x.example/b">plan</a>');
    expect(clean('<a href="pr-link:7/0" title="javascript:alert(1)">plan</a>')).toBe('<a title="javascript:alert(1)">plan</a>');
    expect(clean('<a href="pr-link:7/0">plan</a>')).toBe('<a>plan</a>');
  });
});
