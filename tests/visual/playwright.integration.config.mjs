import { defineConfig } from "@playwright/test";

const PORT = Number.parseInt(process.env.WEB_INTEGRATION_PORT || "18099", 10);

export default defineConfig({
  testDir: "./web-integration",
  testMatch: /.*\.spec\.mjs/,
  timeout: 30_000,
  expect: {
    timeout: 8_000,
  },
  workers: 1,
  retries: 0,
  reporter: [["list"]],
  use: {
    baseURL: `http://127.0.0.1:${PORT}`,
    headless: true,
  },
  webServer: {
    command: "node ./web-integration/static-server.mjs",
    port: PORT,
    reuseExistingServer: false,
    timeout: 15_000,
  },
});
