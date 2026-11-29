import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFile, readdir} from 'node:fs/promises';

const dist = new URL('../dist/', import.meta.url);

test('built HTML declares mobile standalone support', async () => {
  const html = await readFile(new URL('index.html', dist), 'utf8');
  assert.match(html, /<meta name="mobile-web-app-capable" content="yes">/);
});

test('built KaTeX WOFF2 fonts are served from the same origin rather than inlined', async () => {
  const dir = new URL('chat/_nuxt/', dist);
  const names = await readdir(dir);
  const css = (await Promise.all(names.filter(name => name.endsWith('.css'))
    .map(name => readFile(new URL(name, dir), 'utf8')))).join('\n');
  const face = css.match(/@font-face\{[^}]*font-family:KaTeX_Size3[;}][^}]*\}/)?.[0];
  assert.ok(face, 'expected the KaTeX_Size3 font declaration');
  const woff2 = face.match(/url\(\.\/(KaTeX_Size3-Regular\.[\w-]+\.woff2)\)/)?.[1];
  assert.ok(woff2, 'expected a relative KaTeX_Size3 WOFF2 URL');
  assert.ok(names.includes(woff2), `missing built font ${woff2}`);
  assert.doesNotMatch(face, /data:/);
});
