// @ts-check
import { readFileSync } from 'node:fs';
import casoonPages from '@casoon/pages-theme';
import { defineConfig } from 'astro/config';

// The version shown on the site is the crate's, read from Cargo.toml.
const version = /** @type {RegExpMatchArray} */ (
  readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8').match(/^version = "([^"]+)"/m)
)[1];

// Project page: https://casoon.github.io/broom/ — `base` is the GitHub Pages path.
export default defineConfig({
  site: 'https://casoon.github.io/broom',
  base: '/broom/',
  integrations: [
    casoonPages({
      name: 'cargo-broom',
      description: 'Conservative Cargo build-artifact cleaner for one or many Rust projects.',
      tagline: 'Clean up Cargo build artifacts',
      repo: 'casoon/broom',
      version,
      license: 'MIT',
      casoon: { path: '/tool-engineering/', label: 'Tool Engineering' },
      packages: [
        { label: 'crates.io', href: 'https://crates.io/crates/cargo-broom' },
        { label: 'docs.rs', href: 'https://docs.rs/cargo-broom' },
      ],
      docsGroups: {
        'getting-started': 'Getting started',
        guides: 'Guides',
        reference: 'Reference',
      },
    }),
  ],
});
