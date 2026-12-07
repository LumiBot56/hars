// Onboard a fresh install in the browser the way a new user does, as the
// run's user (verify / verify-pass), and land on the Overview. Captures
// every step. Needs a run started with `hars-verify up --onboarding`.
//
//   hars-verify browser .claude/skills/verify-hars/scripts/journeys/onboarding.mjs
const { session } = await import(process.env.HARS_BROWSER_LIB);
const s = await session({ login: false });
const p = s.page;
const step = async (n, heading) => {
  if (heading) await p.getByRole("heading", { name: heading }).waitFor({ timeout: 15000 });
  await s.capture(`onboarding-${n}`);
};
const next = () => p.getByRole("button", { name: "Next", exact: true }).click();
let code = 0;
try {
  await p.goto(process.env.HARS_URL + "/");
  await p.waitForURL(/\/onboarding\.html/, { timeout: 15000 });
  await step(1, "Welcome!");
  await p.getByRole("button", { name: "Create my smart home" }).click();
  await p.getByRole("heading", { name: "Create user" }).waitFor({ timeout: 15000 });
  await p.getByRole("textbox", { name: "Name*", exact: true }).fill("Verify");
  await p.getByRole("textbox", { name: "Username*", exact: true }).fill(process.env.HARS_USER);
  await p.getByRole("textbox", { name: "Password*", exact: true }).fill(process.env.HARS_PASS);
  await p.getByRole("textbox", { name: "Confirm password*", exact: true }).fill(process.env.HARS_PASS);
  await step(2);
  await p.getByRole("button", { name: "Create account" }).click();
  await step(3, "Home location");
  await next();
  await p.getByText("We would like to know the country").waitFor({ timeout: 15000 });
  await step(4);
  await next();
  await step(5, "Help us help you");
  await next();
  const finish = p.getByRole("button", { name: "Finish", exact: true });
  await finish.waitFor({ timeout: 15000 });
  await step(6);
  await finish.click();
  await p.waitForURL((u) => !u.pathname.startsWith("/onboarding"), { timeout: 20000 });
  await p.waitForFunction(() => document.querySelector("home-assistant")?.hass?.connected === true, null, { timeout: 30000 });
  await step(7);
  console.log(`onboarded; landed on ${p.url()}`);
} catch (e) {
  console.log(`FAILED: ${e.message}`);
  await s.capture("onboarding-failure").catch(() => {});
  code = 1;
} finally {
  await s.close();
}
process.exit(code);
