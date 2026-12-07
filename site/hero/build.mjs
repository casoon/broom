// Builds the start-page hero scenes from the real `cargo broom --dry-run` output in
// examples/dry-run.txt (captured by examples/generate.sh): one wide scene for desktop and
// one narrow scene for phones, where the terminal wraps the long report lines.
//
//   node site/hero/build.mjs        (from the repository root; needs npx)
import { execFileSync } from 'node:child_process';
import { readFileSync, renameSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, '..', '..');
const out = join(repo, 'site', 'src', 'assets');
const castwright = ['-y', '-p', '@casoon/castwright@0.6.0', '-p', 'shiki', 'castwright'];

const command = 'cargo broom --dry-run ~/code';
const report = readFileSync(join(repo, 'examples', 'dry-run.txt'), 'utf8').trimEnd();
const visible = (line) => line.replace(/\x1b\[[0-9;]*m/g, '').length;

const sizes = {};
for (const [name, cols] of [
  ['hero-wide', 106],
  ['hero-narrow', 52],
]) {
  const lines = report.split('\n');
  const rows = lines.reduce((n, line) => n + Math.max(1, Math.ceil(visible(line) / cols)), 0) + 2;
  // JSON is valid YAML, and its \u001b escapes are YAML escapes too.
  const scene = {
    version: 1,
    terminal: { title: 'cargo broom', cols, rows, theme: 'catppuccin-mocha' },
    steps: [
      { run: command },
      { output: { raw: `${lines.join('\r\n')}\r\n` }, delay: 4 },
      { wait: 6000 },
    ],
  };
  const file = join(here, `${name}.terminal.yaml`);
  writeFileSync(file, `${JSON.stringify(scene, null, 2)}\n`);
  execFileSync('npx', [...castwright, 'build', file, '--format', 'svg', '-o', here], {
    cwd: repo,
    stdio: 'inherit',
  });
  renameSync(join(here, `${name}.svg`), join(out, `${name}.svg`));
  const [, , width, height] = readFileSync(join(out, `${name}.svg`), 'utf8')
    .match(/viewBox="([^"]+)"/)[1]
    .split(' ')
    .map(Number);
  sizes[name] = { width, height };
}
// Read by site/src/start-page.ts for the <img> width and height.
writeFileSync(join(out, 'hero.json'), `${JSON.stringify(sizes, null, 2)}\n`);
