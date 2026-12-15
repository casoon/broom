// Shared by the English and the German start page: real outputs, commands and figures, so both
// languages read the same source. Outputs are captured by examples/generate.sh; the hero scenes
// are built from examples/dry-run.txt by site/hero/build.mjs.
import { readFile } from 'node:fs/promises';
import { parseChangelog } from '@casoon/pages-theme/lib/changelog';
import config from 'virtual:casoon-pages/config';
import budget from '../../examples/budget.txt?raw';
import inspect from '../../examples/inspect.txt?raw';
import keepSize from '../../examples/keep-size.txt?raw';
import refused from '../../examples/refused.txt?raw';
import heroNarrow from './assets/hero-narrow.svg?url';
import heroSizes from './assets/hero.json';
import heroWide from './assets/hero-wide.svg?url';

export const outputs = { budget, inspect, keepSize, refused };

export const hero = {
  wide: { src: heroWide, ...heroSizes['hero-wide'] },
  narrow: { src: heroNarrow, ...heroSizes['hero-narrow'] },
  command: 'cargo broom --dry-run ~/code',
};

export const install = [
  {
    label: 'installer',
    command:
      "curl --proto '=https' --tlsv1.2 -LsSf https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.sh | sh",
  },
  {
    label: 'windows',
    command:
      'powershell -ExecutionPolicy Bypass -c "irm https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.ps1 | iex"',
  },
  { label: 'cargo', command: 'cargo install cargo-broom' },
];

export const quickstart = {
  en: `# What is there? Read-only.
cargo broom inspect ~/code

# What would go? Deletes nothing.
cargo broom --dry-run --keep-size 500MB ~/code

# Clean up, recoverably
cargo broom --yes --trash --keep-size 500MB ~/code`,
  de: `# Was liegt da? Nur lesend.
cargo broom inspect ~/code

# Was würde entfernt? Löscht nichts.
cargo broom --dry-run --keep-size 500MB ~/code

# Aufräumen, wiederherstellbar über den Papierkorb
cargo broom --yes --trash --keep-size 500MB ~/code`,
};

// Skip "Unreleased": it has no version to show yet.
export const latestRelease = config.changelog
  ? parseChangelog(await readFile(config.changelog, 'utf8')).find(
      (r) => r.version.toLowerCase() !== 'unreleased'
    )
  : undefined;
