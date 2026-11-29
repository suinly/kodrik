import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { auditPage } from './moments.mjs';

function temp(t) {
  const dir = mkdtempSync(join(tmpdir(), 'design-scanning-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('file-mode shader lint reads a template with an object interpolation', (t) => {
  const file = join(temp(t), 'shader.js');
  writeFileSync(file, [
    'const shader = `',
    '// $ is plain text',
    'void main() { gl_Position = vec4(${({ gain: 1 }).gain}); }',
    '`;',
  ].join('\n'));
  const script = fileURLToPath(new URL('../assets/objects/_print-core/lint-glsl.mjs', import.meta.url));
  const result = execFileSync(process.execPath, [script, file], { encoding: 'utf8' });
  assert.match(result, /1 shader source\(s\) checked, 0 problem\(s\)/);
});

test('the moment audit ignores comments and still counts the visible caption', () => {
  const page = `<article class="card">
    <!-- author note: <figure data-moment="not-on-page"></figure> -->
    <figure data-moment="liquid-type">
      <!-- a draft <figcaption> -->
      <figcaption>Liquid type</figcaption>
    </figure>
  </article>`;
  assert.deepEqual(auditPage(page), [{ id: 'liquid-type', inCard: true, captions: 1 }]);
});

test('the icon resolver preserves paths and dimensions while stripping SVG metadata', async (t) => {
  const dir = temp(t);
  const previous = process.env.TASTE_SKILL_ICON_CACHE;
  process.env.TASTE_SKILL_ICON_CACHE = dir;
  t.after(() => {
    if (previous === undefined) delete process.env.TASTE_SKILL_ICON_CACHE;
    else process.env.TASTE_SKILL_ICON_CACHE = previous;
  });
  const { resolveIcon, LOGOS_SHA } = await import('./icons.mjs');
  const prefix = `cdn.jsdelivr.net_gh_gilbarbara_logos@${LOGOS_SHA}_`;
  writeFileSync(join(dir, prefix + 'logos.json'), JSON.stringify([{ files: ['sample.svg'] }]));
  writeFileSync(join(dir, prefix + 'logos_sample.svg'), `<?xml version="1.0"?>
    <svg viewBox="0 0 12 24"><title>Sample</title><!-- author note --><desc>A triangle</desc>
      <path d="M0 0h12v24z"/>
    </svg>`);
  const icon = await resolveIcon('logos:sample', { noCrop: true });
  assert.equal(icon.w, 12);
  assert.equal(icon.h, 24);
  assert.match(icon.svg, /<path d="M0 0h12v24z"\/>/);
  assert.doesNotMatch(icon.svg, /<!--|<title|<desc|<\?xml/);
});
