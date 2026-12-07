// Create an automation in Settings > Automations & scenes the way a user
// does: Create automation, Menu > Edit in YAML, type it, Save, Rename.
// Captures each step; prints the saved automation's id.
//
//   hars-verify browser .claude/skills/verify-hars/scripts/journeys/automation-editor.mjs [ALIAS] [ENTITY]
//
// Defaults: alias "Verify editor", trigger entity sensor.verify_editor. The
// automation writes "<alias> fired" to the system log when ENTITY turns on.
const { session } = await import(process.env.HARS_BROWSER_LIB);
const [alias = "Verify editor", entity = "sensor.verify_editor"] = process.argv.slice(2);
const yaml = `alias: ${alias}
description: ""
triggers:
  - trigger: state
    entity_id: ${entity}
    to: "on"
conditions: []
actions:
  - action: system_log.write
    data:
      message: ${alias} fired
      level: warning
mode: single
`;
const s = await session();
const p = s.page;
let code = 0;
try {
  await s.go("/config/automation/dashboard");
  await p.getByRole("button", { name: "Create automation" }).click();
  // With no blueprints the frontend skips the "new automation" dialog.
  await p.waitForURL(/\/config\/automation\/edit\/new/, { timeout: 15000 });
  await p.getByRole("button", { name: "Menu" }).click();
  await p.getByRole("menuitem", { name: "Edit in YAML" }).click();
  const editor = p.locator(".cm-content").first();
  await editor.waitFor({ timeout: 15000 });
  await editor.click();
  await p.keyboard.press("ControlOrMeta+a");
  await p.keyboard.press("Delete");
  await p.keyboard.insertText(yaml);
  await s.capture("editor-1-yaml");
  await p.getByRole("button", { name: "Save" }).click();
  // Saving a new automation asks for its name, prefilled with the alias.
  const rename = p.getByRole("button", { name: "Rename", exact: true });
  await rename.waitFor({ timeout: 15000 });
  await s.capture("editor-2-rename-dialog");
  await rename.click();
  await p.waitForURL((u) => /\/config\/automation\/edit\/(?!new)[^/]+$/.test(u.pathname), { timeout: 15000 });
  const id = new URL(p.url()).pathname.split("/").pop();
  await s.capture("editor-3-saved");
  await s.go("/config/automation/dashboard");
  await s.waitText(alias);
  await s.capture("editor-4-list");
  console.log(`saved automation id=${id} alias=${alias}`);
} catch (e) {
  console.log(`FAILED: ${e.message}`);
  await s.capture("editor-failure").catch(() => {});
  code = 1;
} finally {
  await s.close();
}
process.exit(code);
