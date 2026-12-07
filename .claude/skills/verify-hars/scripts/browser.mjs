// Playwright session against a hars run, logged in through the real login
// page the way a user does. Import it from a script run by
// `hars-verify browser SCRIPT.mjs`:
//
//   const { session } = await import(process.env.HARS_BROWSER_LIB);
//   const s = await session();            // logged in, on the Overview
//   await s.go("/config/automation/dashboard");
//   await s.page.getByRole("button", { name: "Create automation" }).click();
//   await s.capture("automation-list");   // <evidence>/automation-list.{png,aria.txt}
//   await s.close();                      // writes <evidence>/browser-errors.txt
//
// `s.errors` collects page errors, failed WebSocket results and HTTP >= 400
// on /api/ as they happen; a clean run leaves it empty.
import { createRequire } from "node:module";
import { writeFileSync, appendFileSync } from "node:fs";
import { join } from "node:path";

const H = process.env.HARS_VERIFY_HOME;
const require = createRequire(join(H, "node", "package.json"));
const { chromium } = require("playwright");

export const URL_ = process.env.HARS_URL;
export const EVIDENCE = process.env.HARS_EVIDENCE;

export async function session({ login = true, width = 1280, height = 900 } = {}) {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width, height } });
  const errors = [];
  const sent = new Map();
  page.on("pageerror", (e) => errors.push(`pageerror: ${e?.message ?? JSON.stringify(e)}`));
  page.on("websocket", (ws) => {
    ws.on("framesent", (f) => {
      try { for (const m of [].concat(JSON.parse(f.payload))) if (m.id) sent.set(m.id, m.type); } catch {}
    });
    ws.on("framereceived", (f) => {
      try {
        for (const m of [].concat(JSON.parse(f.payload)))
          if (m.type === "result" && !m.success) errors.push(`ws ${sent.get(m.id)} -> ${m.error?.code}: ${m.error?.message}`);
      } catch {}
    });
  });
  page.on("response", (r) => {
    const u = new URL(r.url());
    if (u.pathname.startsWith("/api/") && r.status() >= 400) errors.push(`http ${r.request().method()} ${u.pathname} ${r.status()}`);
  });

  // The app shell is up when <home-assistant> holds a connected hass.
  const ready = () =>
    page.waitForFunction(() => document.querySelector("home-assistant")?.hass?.connected === true, null, { timeout: 30000 });

  const s = {
    browser, page, errors,
    async go(path) {
      await page.goto(URL_ + path);
      await ready();
      await page.waitForLoadState("networkidle").catch(() => {});
    },
    async waitText(text, timeout = 15000) {
      await page.getByText(text, { exact: false }).first().waitFor({ state: "visible", timeout });
    },
    async capture(name) {
      await page.screenshot({ path: `${EVIDENCE}/${name}.png` });
      const aria = await page.locator("body").ariaSnapshot().catch((e) => `ariaSnapshot failed: ${e.message}`);
      writeFileSync(`${EVIDENCE}/${name}.aria.txt`, `${page.url()}\n${aria}\n`);
      console.log(`captured ${EVIDENCE}/${name}.png and .aria.txt (${page.url()})`);
    },
    async close() {
      appendFileSync(`${EVIDENCE}/browser-errors.txt`, errors.map((e) => e + "\n").join(""));
      if (errors.length) console.log(`browser errors (${errors.length}):\n  ${errors.join("\n  ")}`);
      await browser.close();
    },
  };

  if (login) {
    await page.goto(URL_ + "/");
    await page.waitForURL(/\/auth\/authorize/, { timeout: 15000 });
    const inputs = page.locator("ha-auth-flow input");
    await inputs.first().waitFor({ timeout: 15000 });
    await inputs.nth(0).fill(process.env.HARS_USER);
    await inputs.nth(1).fill(process.env.HARS_PASS);
    await page.getByRole("button", { name: "Log in" }).click();
    await page.waitForURL((u) => !u.pathname.startsWith("/auth"), { timeout: 15000 });
    await ready();
  }
  return s;
}
