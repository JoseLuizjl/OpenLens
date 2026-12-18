# OpenLens browser workspace

Run these commands from the repository root using a Node version listed in
`apps/web/package.json`.

```sh
npm --prefix apps/web ci --ignore-scripts
npm --prefix apps/web run build
cargo run --locked -p openlens --features daemon -- --offline --index ./data serve --web-dir ./apps/web/dist
```

Use the numeric loopback address printed by the daemon. Prepare the index with
`openlens init` and `openlens index add` before starting the server.

Open a collection's name in **Collections** to see its indexed images, file
occurrences, videos, and sampled frames. Use **Refresh counts** after ingest.

Choose, drop, or paste an image and select a collection. The crop editor
accepts a dragged rectangle or numeric bounds. Exact results show the matched
occurrences. Copy candidates show their individual Hamming distances and
verification status.

Use **Add images** to include more views, or select multiple files at once.
**Match any image** keeps groups with evidence from any submitted image.
**Match every image** requires evidence from all of them. Expand a result's
query evidence to see its rank and supporting matches.

Build with `--features daemon,regions` and ingest with `openlens index add --regions`
to use **Find matching regions**. The results show each verified crop or collage
region and its alignment error.

Select **Compare with query** to display the submitted image beside the indexed
preview. A regional comparison highlights the verified polygon. A cropped
search shows the cropped query. When a source file has moved
or changed, the comparison shows that the indexed preview is unavailable.

Open **Jobs** to submit a local JSONL manifest and view ingest progress and row
failures. Enter the absolute manifest path on the machine running OpenLens and
choose the target collection. The browser can request cancellation or resume a
stopped job from its last saved row. From the terminal, submit a manifest with `openlens index add --manifest FILE --job`.

Open **Row results** on a job to inspect processed manifest rows. Use **Next
rows** and **Previous rows** to navigate the saved outcomes.

Open **Models** to inspect the local revisions, licenses, providers, and artifact
availability. Use **Refresh models** after changing the registry through the CLI.

Open **Collections** to create a new collection or choose one to search.
The collection list refreshes after a successful creation.

Open **Occurrence history** on a match to see when matching files were recorded in the
selected collection. Use **Load more observations** to continue. If the index
changes while the list is open, reload the history for the latest observations.

Choose **Find video frame** to match a screenshot against frames indexed in the
selected collection. Results show the title and timestamp. **Frame timing**
opens the original presentation timestamp and time base.

## Verification

Regenerate the client types after changing the OpenAPI contract.

```sh
npm --prefix apps/web run schema
npm --prefix apps/web run typecheck
npm --prefix apps/web run lint -- --max-warnings 0
npm --prefix apps/web run build
```

Playwright starts the daemon and creates a temporary CLI index. On Windows,
use an installed Microsoft Edge with these commands from the repository root.

```powershell
cargo build --locked -p openlens --features daemon,regions
$env:OPENLENS_WEB_CLI = (Resolve-Path 'target/debug/openlens.exe').Path
$env:OPENLENS_BROWSER_CHANNEL = 'msedge'
npm --prefix apps/web test
```

For Playwright-managed Chromium, install it with `npx playwright install chromium`
from `apps/web` and omit `OPENLENS_BROWSER_CHANNEL`.

For the native video browser test, set OPENLENS_TEST_FFMPEG_DIR to the directory
containing FFmpeg and FFprobe. Keep the same OPENLENS_WEB_CLI and browser
settings.

~~~sh
npm --prefix apps/web run test:video
~~~
