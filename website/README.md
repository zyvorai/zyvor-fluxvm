# FluxVM docs site

The [Docusaurus](https://docusaurus.io/) site at https://zyvorai.github.io/zyvor-fluxvm/.

| Content | Where |
|---|---|
| Documentation pages | the repository's [`docs/`](../docs) folder (`docs.path: '../docs'`); every file becomes a page except those listed under `exclude` in `docusaurus.config.ts` |
| Landing pages | `src/pages/` |
| Static files, including `install.sh` | `static/`; `install.sh` must stay identical to `scripts/install.sh` |

## Develop and check

```bash
npm ci
npm start                       # local preview with reload
npm run typecheck && npm run build
npm run serve                   # preview the production build
```

`.github/workflows/site-check.yml` runs the typecheck, the build and the installer tests on pull requests.
`scripts/check-doc-links.py` (from the repository root) checks relative links and anchors.

## Deploy

`.github/workflows/pages.yml` publishes to GitHub Pages on every push to `main` that touches `website/`, `docs/` or the
workflow. Do not use Docusaurus's `deploy` script: it targets a `gh-pages` branch this repository does not use.
