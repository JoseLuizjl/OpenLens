import { Buffer } from "node:buffer";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import process from "node:process";
import { startTestDaemon } from "./daemon";
import { expect, test, type Page } from "@playwright/test";

const source = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAACAAAAAYCAIAAAAUMWhjAAAAJUlEQVR4nGNwmJFCU8QwasGoBaMWjFowasGoBaMWjFrgMCQsAAAJsbQu8ZFS9QAAAABJRU5ErkJggg==",
  "base64",
);
const absent = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAACAAAAAYCAIAAAAUMWhjAAAAJUlEQVR4nGPYE6VBU8QwasGoBaMWjFowasGoBaMWjFqwZ0hYAAB7ZLouXbreGQAAAABJRU5ErkJggg==",
  "base64",
);

async function texturePng(page: Page, seed: number): Promise<Buffer> {
  const encoded = await page.evaluate((initialSeed) => {
    const canvas = document.createElement("canvas");
    canvas.width = 320;
    canvas.height = 264;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("A canvas context is required for the test fixture.");
    const pixels = context.createImageData(canvas.width, canvas.height);
    let state = initialSeed;
    for (let offset = 0; offset < pixels.data.length; offset += 4) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      pixels.data.set([state & 255, state & 255, state & 255, 255], offset);
    }
    context.putImageData(pixels, 0, 0);
    return canvas.toDataURL("image/png").split(",")[1];
  }, seed);
  return Buffer.from(encoded, "base64");
}

test("searches images and inspects observations, ingest jobs, and installed models", async ({ page }, testInfo) => {
  test.setTimeout(120_000);
  const executable = process.env.OPENLENS_WEB_CLI;
  if (!executable) {
    throw new Error("Set OPENLENS_WEB_CLI to an OpenLens executable built with daemon and regions.");
  }
  const index = testInfo.outputPath("index");
  const original = testInfo.outputPath("source.png");
  await mkdir(dirname(original), { recursive: true });
  await writeFile(original, source);
  const common = ["--index", index, "--offline"];
  const cli = (args: string[]) => execFileSync(executable, [...common, "--format", "json", ...args], {
    encoding: "utf8",
    windowsHide: true,
  });
  cli(["init"]);
  cli(["collection", "create", "private"]);
  cli(["index", "add", original]);
  const expected = JSON.parse(cli(["search", original])).matches[0].asset_id;

  const daemon = startTestDaemon(executable, common);
  try {
    await page.goto(await daemon.address);
    await expect(page.getByRole("heading", { name: "Image search" })).toBeVisible();
    await expect(page.getByText("Local index ready")).toBeVisible();
    await page.keyboard.press("Tab");
    await expect(page.getByRole("link", { name: "Skip to workspace" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("main")).toBeFocused();
    await expect(page.getByRole("navigation", { name: "Workspace" }).getByRole("button", { name: "Search", exact: true }))
      .toHaveAttribute("aria-current", "page");

    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Choose image" }).press("Enter");
    await (await chooser).setFiles({ name: "query.png", mimeType: "image/png", buffer: source });
    await expect(page.getByRole("img", { name: "Query image preview" })).toBeVisible();
    const result = page.waitForResponse((response) => response.url().includes("/v1/search?"));
    await page.getByRole("button", { name: "Search images" }).press("Enter");
    expect((await (await result).json()).matches[0].asset_id).toBe(expected);
    await expect(page.getByRole("heading", { name: "source.png" })).toBeVisible();
    await expect(page.getByText("Same file bytes", { exact: false })).toBeVisible();
    const previewResponse = page.waitForResponse((response) => response.url().includes("/preview?"));
    await page.getByRole("button", { name: "Compare with query" }).press("Enter");
    const comparison = page.getByRole("region", { name: "Image comparison" });
    expect((await previewResponse).status()).toBe(200);
    const indexedPreview = comparison.getByRole("img", { name: "Indexed image preview" });
    const comparedQuery = comparison.getByRole("img", { name: "Image used for this search" });
    await expect(indexedPreview).toHaveJSProperty("naturalWidth", 32);
    await expect(comparedQuery).toHaveJSProperty("naturalWidth", 32);
    await page.screenshot({ path: testInfo.outputPath("desktop.png"), fullPage: true });
    await page.getByRole("button", { name: "Close comparison" }).click();
    await expect(comparison).toBeHidden();

    const additional = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Add images" }).click();
    await (await additional).setFiles({ name: "absent.png", mimeType: "image/png", buffer: absent });
    await expect(page.getByRole("list", { name: "Query images" }).getByRole("listitem")).toHaveCount(2);
    const unionResponse = page.waitForResponse((response) => response.url().includes("combine=union"));
    await page.getByRole("button", { name: "Search images" }).click();
    const union = await (await unionResponse).json();
    expect(union.query_count).toBe(2);
    expect(union.groups.map((group: { asset_id: string }) => group.asset_id)).toEqual([expected]);
    await expect(page.getByText("1 grouped match", { exact: true })).toBeVisible();
    const groups = page.getByRole("list", { name: "Grouped matches" });
    await expect(groups.getByText("1 of 2 queries", { exact: false })).toBeVisible();
    await groups.getByText("Query 1 · Rank 1 · Exact").click();
    await expect(groups.getByText("Same file bytes", { exact: false })).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath("grouped.png"), fullPage: true });
    const desktop = page.viewportSize();
    if (!desktop) throw new Error("The browser fixture requires a viewport.");
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(groups.getByText("Same file bytes", { exact: false })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("grouped-mobile.png"), fullPage: true });
    await page.setViewportSize(desktop);

    await page.getByLabel("Combine results").selectOption("intersection");
    const intersectionResponse = page.waitForResponse((response) => response.url().includes("combine=intersection"));
    await page.getByRole("button", { name: "Search images" }).click();
    expect((await (await intersectionResponse).json()).groups).toEqual([]);
    await expect(page.getByText("No grouped matches in default.")).toBeVisible();
    await page.getByRole("button", { name: "Remove query 2, absent.png" }).click();
    await expect(page.getByLabel("Combine results")).toHaveCount(0);

    await page.getByRole("button", { name: "Crop image" }).click();
    await page.getByLabel("Width (%)").fill("50");
    await page.getByRole("button", { name: "Apply crop" }).click();
    await expect(page.getByText("Crop applied")).toBeVisible();
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByText("No matches in default.")).toBeVisible();
    const cropPath = testInfo.outputPath("private-crop.png");
    const croppedImage = page.getByRole("img", { name: "Query image preview" });
    await expect(croppedImage).toHaveJSProperty("naturalWidth", 16);
    const cropData = await croppedImage.evaluate((image) => {
      const cropped = image as HTMLImageElement;
      const canvas = document.createElement("canvas");
      canvas.width = cropped.naturalWidth;
      canvas.height = cropped.naturalHeight;
      const context = canvas.getContext("2d");
      if (!context) throw new Error("A canvas context is required for the test fixture.");
      context.drawImage(cropped, 0, 0);
      return canvas.toDataURL("image/png").split(",")[1];
    });
    await writeFile(cropPath, Buffer.from(cropData, "base64"));
    cli(["index", "add", cropPath, "--collection", "private"]);

    await page.getByRole("button", { name: "Collections", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Collections" })).toBeVisible();
    const privateCollection = page.getByRole("listitem").filter({ hasText: "private" });
    await privateCollection.getByRole("button", { name: "Search collection" }).click();
    const collection = page.getByRole("combobox", { name: "Collection", exact: true });
    await expect(collection).toHaveValue("private");
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByRole("heading", { name: "private-crop.png" })).toBeVisible();
    const privatePreview = page.waitForResponse((response) => response.url().includes("/preview?collection=private"));
    await page.getByRole("button", { name: "Compare with query" }).click();
    expect((await privatePreview).status()).toBe(200);
    await expect(comparedQuery).toHaveJSProperty("naturalWidth", 16);
    await expect(indexedPreview).toHaveJSProperty("naturalWidth", 16);
    await page.getByRole("button", { name: "Restore original" }).click();
    await expect(comparison).toBeHidden();
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByText("No matches in private.")).toBeVisible();
    await collection.selectOption("default");

    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate((bytes) => {
      const clipboard = new DataTransfer();
      clipboard.items.add(new File([new Uint8Array(bytes)], "absent.png", { type: "image/png" }));
      window.dispatchEvent(new ClipboardEvent("paste", { clipboardData: clipboard }));
    }, [...absent]);
    await expect(page.getByText("absent.png", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByText("No matches in default.")).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await expect(page.getByRole("heading", { name: "Results", exact: true })).toBeInViewport();
    await page.screenshot({ path: testInfo.outputPath("mobile.png"), fullPage: true });
    await page.getByLabel("Find copies").check();
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByText("Search completed with limited evidence.")).toBeVisible();

    const transfer = await page.evaluateHandle((bytes) => {
      const drop = new DataTransfer();
      drop.items.add(new File([new Uint8Array(bytes)], "dropped.png", { type: "image/png" }));
      return drop;
    }, [...source]);
    await page.locator(".drop-area").dispatchEvent("drop", { dataTransfer: transfer });
    await transfer.dispose();
    await expect(page.getByText("dropped.png", { exact: true })).toBeVisible();
    await page.getByLabel("Exact match").check();
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByRole("heading", { name: "source.png" })).toBeVisible();
    await writeFile(original, absent);
    const unavailablePreview = page.waitForResponse((response) => response.url().includes("/preview?"));
    await page.getByRole("button", { name: "Compare with query" }).click();
    expect((await unavailablePreview).status()).toBe(410);
    await expect(comparison.getByText("The indexed preview is unavailable.")).toBeVisible();
    await expect(comparedQuery).toHaveJSProperty("naturalWidth", 32);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);

    const observationDirectory = testInfo.outputPath("observations");
    await mkdir(observationDirectory, { recursive: true });
    await Promise.all(Array.from({ length: 11 }, (_, position) =>
      writeFile(resolve(observationDirectory, "observation-" + String(position).padStart(2, "0") + ".png"), source)));
    cli(["collection", "create", "observations"]);
    cli(["index", "add", observationDirectory, "--recursive", "--collection", "observations"]);
    await page.reload();
    await expect(page.getByText("Local index ready")).toBeVisible();
    await collection.selectOption("observations");
    const observationChooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Choose image" }).click();
    await (await observationChooser).setFiles({ name: "observed.png", mimeType: "image/png", buffer: source });
    await page.getByRole("button", { name: "Search images" }).click();
    const firstPage = page.waitForResponse((response) => {
      const url = new URL(response.url());
      return url.pathname.endsWith("/occurrences") && url.searchParams.get("collection") === "observations";
    });
    await page.getByText("Occurrence history", { exact: true }).press("Enter");
    expect((await firstPage).status()).toBe(200);
    const observations = page.getByRole("region", { name: "Indexed observations" });
    await expect(observations.getByRole("status")).toHaveText("Showing 10 of 11 observations.");
    await expect(observations.getByRole("listitem")).toHaveCount(10);
    await expect(observations.locator("time").first()).toHaveAttribute("datetime", /^\d{4}-\d{2}-\d{2}T/);
    await expect(observations.getByText("source.png", { exact: true })).toHaveCount(0);

    const additionalObservation = resolve(observationDirectory, "observation-11.png");
    await writeFile(additionalObservation, source);
    cli(["index", "add", additionalObservation, "--collection", "observations"]);
    const loadMore = observations.getByRole("button", { name: "Load more observations" });
    const changedPage = page.waitForResponse((response) => {
      const url = new URL(response.url());
      return url.pathname.endsWith("/occurrences") && url.searchParams.get("offset") === "10";
    });
    await loadMore.click();
    const conflict = await changedPage;
    expect(conflict.status()).toBe(409);
    expect(new URL(conflict.url()).searchParams.get("generation")).toMatch(/^\d+$/);
    await expect(observations.getByRole("alert")).toHaveText("The index changed. Read the first page again.");
    await observations.getByRole("button", { name: "Reload occurrence history" }).click();
    await expect(observations.getByRole("status")).toHaveText("Showing 10 of 12 observations.");
    await loadMore.click();
    await expect(observations.getByRole("status")).toHaveText("Showing 12 of 12 observations.");
    await expect(observations.getByText("observation-11.png", { exact: true })).toBeVisible();
    await expect(loadMore).toBeHidden();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("observations.png"), fullPage: true });
    await collection.selectOption("default");
    await expect(observations).toBeHidden();

    await page.setViewportSize({ width: 1280, height: 800 });
    const regionalSource = testInfo.outputPath("regional-source.png");
    await writeFile(regionalSource, await texturePng(page, 147));
    cli(["index", "add", regionalSource, "--regions"]);
    const regionalAsset = JSON.parse(cli(["search", regionalSource])).matches[0].asset_id;
    const regionalChooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Replace image" }).click();
    await (await regionalChooser).setFiles(regionalSource);
    await page.getByRole("button", { name: "Crop image" }).click();
    await page.getByLabel("Left (%)").fill("15");
    await page.getByLabel("Top (%)").fill("14");
    await page.getByLabel("Width (%)").fill("56");
    await page.getByLabel("Height (%)").fill("61");
    await page.getByRole("button", { name: "Apply crop" }).click();
    await page.getByLabel("Find matching regions").check();
    const regionalAccepted = page.waitForResponse((response) => {
      const url = new URL(response.url());
      return url.pathname === "/v1/search" && url.searchParams.get("intent") === "partial";
    });
    const regionalEvents = page.waitForResponse((response) => /\/v1\/search\/\d+\/events$/.test(response.url()));
    const regionalResult = page.waitForResponse((response) => /\/v1\/search\/\d+$/.test(response.url()));
    await page.getByRole("button", { name: "Search images" }).click();
    const accepted = await regionalAccepted;
    expect(accepted.status()).toBe(202);
    expect(new URL(accepted.url()).searchParams.get("async")).toBe("true");
    const regionalJobPath = (await accepted.json()).status_url;
    expect(accepted.headers().location).toBe(regionalJobPath);
    const eventStream = await regionalEvents;
    expect(new URL(eventStream.url()).pathname).toBe(regionalJobPath + "/events");
    expect(eventStream.headers()["content-type"]).toContain("text/event-stream");
    const completed = await regionalResult;
    expect(new URL(completed.url()).pathname).toBe(regionalJobPath);
    expect(await completed.json()).toMatchObject({
      state: "finished",
      result: { regional: { matches: [{ asset_id: regionalAsset }] } },
    });
    await expect(page.getByText("1 verified region", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Compare with query" }).click();
    await expect(comparison.getByText("Indexed image · verified region")).toBeVisible();
    await expect(comparedQuery).toHaveJSProperty("naturalWidth", 180);
    await expect(comparedQuery).toHaveJSProperty("naturalHeight", 162);
    await expect(comparison.locator(".comparison-region")).toHaveCSS("clip-path", /^polygon\(/);
    await page.screenshot({ path: testInfo.outputPath("regional.png"), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(comparison.locator(".comparison-region")).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);

    await collection.selectOption("private");
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByText("Index regional features in private to search for matching regions.")).toBeVisible();
    await collection.selectOption("default");
    const unrelated = await texturePng(page, 771);
    const unrelatedChooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Replace image" }).click();
    await (await unrelatedChooser).setFiles({ name: "unrelated.png", mimeType: "image/png", buffer: unrelated });
    const unrelatedResponse = page.waitForResponse((response) => /\/v1\/search\/\d+$/.test(response.url()));
    await page.getByRole("button", { name: "Search images" }).click();
    const rejected = await unrelatedResponse;
    expect(rejected.ok()).toBe(true);
    expect(await rejected.json()).toMatchObject({
      state: "finished",
      result: { collection: "default", regional: { status: "no_verified_match", matches: [] } },
    });
    await expect(page.getByText("No verified regions in default.")).toBeVisible();

    await page.getByRole("button", { name: "Jobs", exact: true }).click();
    await expect(page.getByText("No ingest jobs.")).toBeVisible();

    const manifest = testInfo.outputPath("images.jsonl");
    const marker = testInfo.outputPath("cancel-ingest");
    await writeFile(testInfo.outputPath("job-source.png"), unrelated);
    await writeFile(manifest, JSON.stringify({ path: "job-source.png" }) + "\n");
    await writeFile(marker, "");
    const cancelled = spawnSync(executable, [
      ...common, "--format", "json", "index", "add", "--manifest", manifest, "--job", "--cancel-file", marker,
    ], { encoding: "utf8", windowsHide: true });
    expect(cancelled.status, cancelled.stderr).toBe(130);
    const [savedJob] = JSON.parse(cli(["jobs", "list"]));
    expect(savedJob).toMatchObject({ state: "cancelled", rows_done: 0 });

    const job = page.getByRole("article", { name: `Manifest job ${savedJob.id}` });
    await expect(job.getByRole("status")).toHaveText("Cancelled");
    const jobPath = `/v1/jobs/${savedJob.id}`;
    const resumeResponse = page.waitForResponse((response) =>
      new URL(response.url()).pathname === `${jobPath}/resume` && response.request().method() === "POST");
    await job.getByRole("button", { name: `Resume job ${savedJob.id}` }).click();
    const resumed = await resumeResponse;
    expect(resumed.status()).toBe(202);
    expect(resumed.headers().location).toBe(jobPath);
    await expect(job.getByRole("status")).toHaveText("Finished");
    await expect(job.getByText("1 row processed · 0 with errors")).toBeVisible();
    expect(JSON.parse(cli(["jobs", "results", String(savedJob.id)]))).toMatchObject([
      { line: 1, status: "ok", result: { indexed: 1 } },
    ]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("jobs.png"), fullPage: true });

    const submitForm = page.getByRole("form", { name: "Ingest a manifest" });
    const manifestInput = submitForm.getByLabel("Manifest path");
    const startIngest = submitForm.getByRole("button", { name: "Start ingest" });
    const submittedManifest = testInfo.outputPath("browser-ingest.jsonl");
    const inputDirectory = testInfo.outputPath("submit-input");
    const submittedImage = resolve(inputDirectory, "nested", "job-submitted.png");
    await mkdir(dirname(submittedImage), { recursive: true });
    await writeFile(submittedImage, absent);
    await writeFile(submittedManifest, [
      JSON.stringify({ path: "submit-input" }),
      JSON.stringify({ private_manifest_field: "sensitive-looking-fixture" }),
      "",
    ].join("\n"));

    const nextSubmission = () => page.waitForResponse((response) =>
      new URL(response.url()).pathname === "/v1/ingest" && response.request().method() === "POST");
    await manifestInput.fill("relative.jsonl");
    const invalidSubmission = nextSubmission();
    await startIngest.click();
    expect((await invalidSubmission).status()).toBe(422);
    await expect(submitForm.getByRole("alert"))
      .toHaveText("Use an existing absolute local manifest path, a known collection, and a manifest up to 16 MiB.");
    await expect(manifestInput).toHaveValue("relative.jsonl");

    await manifestInput.fill(submittedManifest);
    await submitForm.getByLabel("Target collection").selectOption("private");
    await submitForm.getByLabel("Include subdirectories").check();
    const acceptedSubmission = nextSubmission();
    await startIngest.click();
    const submitted = await acceptedSubmission;
    expect(submitted.status()).toBe(202);
    const submittedJob = await submitted.json();
    expect(submitted.headers().location).toBe(submittedJob.status_url);
    expect(submitted.request().postDataJSON()).toMatchObject({ collection: "private", recursive: true });
    await expect(submitForm.getByRole("status")).toHaveText("Submitted manifest job " + submittedJob.id + ".");
    await expect(manifestInput).toHaveValue("");
    const submittedEntry = page.getByRole("article", { name: "Manifest job " + submittedJob.id });
    await expect(submittedEntry.getByRole("status")).toHaveText("Finished");
    await expect(submittedEntry.getByText("2 rows processed · 1 with errors")).toBeVisible();
    const resultsResponse = page.waitForResponse((response) =>
      new URL(response.url()).pathname === "/v1/jobs/" + submittedJob.id + "/results");
    const summary = submittedEntry.getByText("Row results", { exact: true });
    await summary.focus();
    await page.keyboard.press("Enter");
    expect((await resultsResponse).status()).toBe(200);
    const results = submittedEntry.getByRole("region", { name: "Ingest row results" });
    await expect(results.getByText("Row 1 · Completed", { exact: true })).toBeVisible();
    await expect(results.getByText("1 indexed · 0 unchanged · 0 skipped · 0 failed", { exact: true })).toBeVisible();
    await expect(results.getByText("Row 2 · Failed", { exact: true })).toBeVisible();
    await expect(results.getByText("openlens --index PATH jobs results " + submittedJob.id)).toBeVisible();
    await expect(results).not.toContainText(/private_manifest_field|sensitive-looking-fixture|submit-input/);
    expect(JSON.parse(cli(["search", submittedImage, "--collection", "private"]))).toMatchObject({ status: "match" });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("manifest-ingest.png"), fullPage: true });

    await page.getByRole("button", { name: "Models", exact: true }).click();
    await expect(page.getByText("No local model artifacts installed.")).toBeVisible();
    cli([
      "models", "install",
      "--manifest", resolve("../../fixtures/onnx/flatten.json"),
      "--artifact", resolve("../../fixtures/onnx/flatten.onnx"),
    ]);
    await page.getByRole("button", { name: "Refresh models" }).click();
    const installed = page.getByRole("article", { name: "fixture-flatten v1" });
    await expect(installed.getByText("Artifact present", { exact: true })).toBeVisible();
    await expect(installed.getByText("MIT", { exact: true })).toBeVisible();
    await expect(installed.getByText("CPU", { exact: true })).toBeVisible();
    await expect(installed.getByText("ONNX, 118 bytes", { exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("models.png"), fullPage: true });

    await page.getByRole("button", { name: "Collections", exact: true }).click();
    const create = page.getByRole("button", { name: "Create collection" });
    const name = page.getByLabel("Collection name", { exact: true });
    await name.fill("invalid name");
    await create.click();
    await expect(page.getByRole("alert")).toHaveText("Use 1–64 ASCII letters, digits, hyphens, or underscores.");
    await expect(name).toHaveValue("invalid name");

    await name.fill("browser-photos");
    const collectionResponse = page.waitForResponse((response) =>
      new URL(response.url()).pathname === "/v1/collections" && response.request().method() === "POST");
    await create.click();
    expect((await collectionResponse).status()).toBe(201);
    await expect(page.getByText("Created browser-photos.", { exact: true })).toBeVisible();
    await expect(name).toHaveValue("");
    const persisted = page.getByRole("listitem").filter({ hasText: "browser-photos" });
    const statsResponse = () => page.waitForResponse((response) =>
      new URL(response.url()).pathname === "/v1/collections/browser-photos/stats");
    const initialStats = statsResponse();
    await persisted.getByLabel("browser-photos counts").press("Enter");
    expect((await initialStats).status()).toBe(200);
    const scopedCounts = persisted.getByRole("region", { name: "browser-photos indexed contents" });
    await expect(scopedCounts.locator("dd")).toHaveText(["0", "0", "0", "0"]);

    const duplicate = testInfo.outputPath("duplicate-observation.png");
    await writeFile(duplicate, absent);
    cli(["index", "add", submittedImage, "--collection", "browser-photos"]);
    cli(["index", "add", duplicate, "--collection", "browser-photos"]);
    const refreshedStats = statsResponse();
    await scopedCounts.getByRole("button", { name: "Refresh counts" }).click();
    expect((await refreshedStats).status()).toBe(200);
    await expect(scopedCounts.locator("dd")).toHaveText(["1", "2", "0", "0"]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("collection-counts.png"), fullPage: true });

    await persisted.getByRole("button", { name: "Search collection" }).click();
    await expect(collection).toHaveValue("browser-photos");
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
  } finally {
    await daemon.stop();
  }
});
