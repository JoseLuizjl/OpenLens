import { execFileSync } from "node:child_process";
import { mkdir } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import process from "node:process";
import { expect, test } from "@playwright/test";
import { startTestDaemon } from "../tests/daemon";

test("finds an indexed video frame at its original presentation timestamp", async ({ page }, testInfo) => {
  test.setTimeout(120_000);
  const executable = process.env.OPENLENS_WEB_CLI;
  const tools = process.env.OPENLENS_TEST_FFMPEG_DIR;
  if (!executable || !tools) {
    throw new Error("Set OPENLENS_WEB_CLI and OPENLENS_TEST_FFMPEG_DIR for the video browser test.");
  }

  const index = testInfo.outputPath("index");
  const video = testInfo.outputPath("private-video.mkv");
  const screenshot = testInfo.outputPath("screenshot.png");
  const resized = testInfo.outputPath("resized.jpg");
  await mkdir(dirname(screenshot), { recursive: true });
  const ffmpeg = resolve(tools, process.platform === "win32" ? "ffmpeg.exe" : "ffmpeg");
  execFileSync(ffmpeg, [
    "-hide_banner", "-v", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=10:duration=2",
    "-vf", "select=eq(n\\,0)+eq(n\\,3)+eq(n\\,11)+eq(n\\,19)",
    "-threads:v", "1", "-fps_mode", "passthrough", "-c:v", "ffv1", video,
  ], { windowsHide: true });
  execFileSync(ffmpeg, [
    "-hide_banner", "-v", "error", "-nostdin", "-i", video,
    "-vf", "select=eq(n\\,2)", "-frames:v", "1", "-threads:v", "1", "-pix_fmt", "rgba", screenshot,
  ], { windowsHide: true });
  execFileSync(ffmpeg, [
    "-hide_banner", "-v", "error", "-nostdin", "-i", screenshot,
    "-vf", "scale=144:100", "-frames:v", "1", "-threads:v", "1", resized,
  ], { windowsHide: true });

  const common = ["--index", index, "--offline"];
  const cli = (args: string[]) => JSON.parse(execFileSync(executable, [...common, "--format", "json", ...args], {
    encoding: "utf8",
    windowsHide: true,
  }));
  cli(["init"]);
  cli(["collection", "create", "cinema"]);
  cli(["collection", "create", "browser-video"]);
  const indexed = cli([
    "index", "add", video, "--video", "--collection", "cinema", "--title", "Fixture Video",
    "--season", "0", "--episode", "2", "--edition", "Trailer",
    "--frame-interval-seconds", "0", "--ffmpeg-dir", tools,
  ]);
  expect(indexed.frame_count).toBe(4);
  const expected = cli(["search", screenshot, "--intent", "movie", "--collection", "cinema"]);
  expect(expected.matches[0].pts).toBe(1100);

  const daemon = startTestDaemon(executable, common, ["--ffmpeg-dir", tools]);
  try {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(await daemon.address);
    await expect(page.getByText("Local index ready")).toBeVisible();
    const collection = page.getByRole("combobox", { name: "Collection", exact: true });
    await collection.selectOption("cinema");
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Choose image" }).click();
    await (await chooser).setFiles(screenshot);
    await page.getByLabel("Find video frame").check();

    const response = page.waitForResponse((entry) => {
      const url = new URL(entry.url());
      return url.pathname === "/v1/search" && url.searchParams.get("intent") === "movie";
    });
    await page.getByRole("button", { name: "Search images" }).press("Enter");
    const result = await response;
    expect(result.status()).toBe(200);
    const match = (await result.json()).matches[0];
    expect(match).toMatchObject({
      video_id: indexed.video_id, title: "Fixture Video", pts: 1100,
      season: 0, episode: 2, edition: "Trailer",
    });
    expect(match).not.toHaveProperty("path");
    const frames = page.getByRole("list", { name: "Matching video frames" });
    await expect(frames.getByRole("heading", { name: "Fixture Video" })).toBeVisible();
    await expect(frames.getByText("Season 0 · Episode 2 · Trailer")).toBeVisible();
    await expect(frames.getByText("00:00:01.100 · Exact decoded frame")).toBeVisible();
    await frames.getByText("Frame timing").press("Enter");
    await expect(frames.getByText("1100", { exact: true })).toBeVisible();
    await expect(frames.getByText("1/1000", { exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: testInfo.outputPath("video-frame.png"), fullPage: true });

    await page.getByLabel("Query image file").setInputFiles(resized);
    await page.getByRole("button", { name: "Search images" }).click();
    const similar = page.getByRole("list", { name: "Similar video frames" });
    await expect(similar.getByText("00:00:01.100 · Similar frame, unverified")).toBeVisible();
    await expect(frames).toHaveCount(0);

    await collection.selectOption("default");
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(page.getByText("No matching video frames in default.")).toBeVisible();
    await expect(frames).toHaveCount(0);

    await page.getByRole("button", { name: "Collections", exact: true }).click();
    await page.getByText("Import a video reference", { exact: true }).click();
    const importForm = page.getByRole("form", { name: "Import video" });
    await importForm.getByLabel("Video collection").selectOption("browser-video");
    const videoPath = importForm.getByLabel("Video path");
    const importButton = importForm.getByRole("button", { name: "Import video" });
    await videoPath.fill("relative.mkv");
    await importButton.click();
    await expect(importForm.getByRole("alert")).toContainText("absolute local path");

    const forbidden = await page.request.post(new URL("/v1/ingest/video", await daemon.address).href, {
      headers: { Origin: "https://example.invalid" },
      data: { path: video, collection: "browser-video" },
    });
    expect(forbidden.status()).toBe(403);

    await videoPath.fill('"' + video + '"');
    await importForm.getByLabel("Video title (optional)").fill("Browser reference");
    await importForm.getByLabel("Index every frame").check();
    await importForm.getByText("Season, episode and edition", { exact: true }).click();
    await importForm.getByLabel("Season", { exact: true }).fill("0");
    await importForm.getByLabel("Episode", { exact: true }).fill("2");
    await importForm.getByLabel("Edition", { exact: true }).fill("Web import");
    await importButton.click();
    await expect(importForm.getByRole("status")).toHaveText("Indexed 4 frames in browser-video.");
    await importForm.getByRole("button", { name: "Search this collection" }).click();
    await expect(collection).toHaveValue("browser-video");
    await page.getByLabel("Query image file").setInputFiles(screenshot);
    await page.getByLabel("Find video frame").check();
    await page.getByRole("button", { name: "Search images" }).click();
    await expect(frames.getByRole("heading", { name: "Browser reference" })).toBeVisible();
    await expect(frames.getByText("Season 0 · Episode 2 · Web import")).toBeVisible();
    await expect(frames.getByText("00:00:01.100 · Exact decoded frame")).toBeVisible();
  } finally {
    await daemon.stop();
  }
});
