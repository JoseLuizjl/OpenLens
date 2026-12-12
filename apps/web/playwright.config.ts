import process from "node:process";
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "tests",
  workers: 1,
  use: {
    browserName: "chromium",
    channel: process.env.OPENLENS_BROWSER_CHANNEL,
    headless: true,
  },
});
