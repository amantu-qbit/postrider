import { expect, it } from 'vitest';
import { keepShapes } from './shape';

it('keeps the shape that a picture was given, whatever it is by nature', () => {
  for (const [html, ratio, height] of [
    ['<img width="600" height="20">', '600 / 20', 'auto'],
    ['<img width="600px" height="20" style="display: block">', '600 / 20', 'auto'],
    ['<img width="600" height="200" style="width: 100%">', '600 / 200', 'auto'],
    ['<img width="10" height="10" style="width: 300px; height: 150px">', '300 / 150', 'auto'],
    ['<img width="10" height="10" style="width: 3in; height: 72pt">', '288 / 96', 'auto'],
    // Nobody has said what shape these have, so it is their own.
    ['<img>', '', ''],
    ['<img height="40">', '', ''],
    ['<img width="100%" height="20">', '', ''],
    ['<img width="600" height="200" style="height: auto">', '', 'auto'],
    ['<img width="600" height="200" style="width: auto">', '', ''],
    ['<img width="600" height="200" style="height: 50%">', '', '50%'],
    ['<img width="0" height="20">', '', ''],
  ] as const) {
    const d = new DOMParser().parseFromString(html, 'text/html');
    keepShapes(d);
    const { style } = d.images[0]!;
    expect([style.getPropertyValue('aspect-ratio'), style.height], html).toEqual([ratio, height]);
  }
});
