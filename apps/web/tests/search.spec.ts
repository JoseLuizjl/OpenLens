import { Buffer } from "node:buffer";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import process from "node:process";
import { createInterface } from "node:readline";
import { expect, test } from "@playwright/test";

const source = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAACAAAAAYCAIAAAAUMWhjAAAAJUlEQVR4nGNwmJFCU8QwasGoBaMWjFowasGoBaMWjFrgMCQsAAAJsbQu8ZFS9QAAAABJRU5ErkJggg==",
  "base64",
);
const absent = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAACAAAAAYCAIAAAAUMWhjAAAAJUlEQVR4nGPYE6VBU8QwasGoBaMWjFowasGoBaMWjFqwZ0hYAAB7ZLouXbreGQAAAABJRU5ErkJggg==",
  "base64",
);

test("searches the CLI index from the browser and reports an absent image", async ({ page }, testInfo) => {
  test.setTimeout(90_000);
  const executable = process.env.OPENLENS_WEB_CLI;
  if (!executable) {
    throw new Error("Set OPENLENS_WEB_CLI to an OpenLens executable built with the daemon feature.");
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

  const daemon = spawn(executable, [...common, "serve", "--port", "0", "--web-dir", resolve("dist")], {
    stdio: ["ignore", "ignore", "pipe"],
    windowsHide: true,
  });
  const closed = once(daemon, "close");
  const lines = createInterface({ input: daemon.stderr });
  const address = new Promise<string>((resolveAddress, reject) => {
    const timeout = setTimeout(() => reject(new Error("The local daemon did not print its address.")), 15000);
    lines.on("line", (line) => {
      const prefix = "OpenLens listening at ";
      if (line.startsWith(prefix)) {
        clearTimeout(timeout);
        resolveAddress(line.slice(prefix.length));
      }
    });
    daemon.once("error", (error) => { clearTimeout(timeout); reject(error); });
    daemon.once("close", (code) => {
      clearTimeout(timeout);
      reject(new Error("The local daemon exited during startup with code " + code + "."));
    });
  });
  try {
    await page.goto(await address);
    await expect(page.getByRole("heading", { name: "Image search" })).toBeVisible();
    await expect(page.getByText("Local index ready")).toBeVisible();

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
  } finally {
    lines.close();
    daemon.kill();
    await closed;
  }
});
