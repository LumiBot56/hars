# Automations

A user's automations run when their triggers fire: YAML ones from
`automations.yaml`, and ones they create in **Settings > Automations &
scenes**, which the editor saves to the same file. A user can see when each
last ran, turn one off and on, reload the file without a restart, and the
automations survive a restart.

## Sub-features

- `auto-yaml` loads automations from `configuration.yaml`'s `automation: !include automations.yaml`.
- `auto-list` shows them in Settings with name, last triggered and an on/off switch.
- `auto-editor` creates one in the UI editor (YAML mode) and saves it to `automations.yaml`.
- `auto-trigger` runs the actions when a state trigger fires and sets `last_triggered`.
- `auto-toggle` turns an automation off and on (`automation.turn_off` / `turn_on`), and an off automation doesn't run.
- `auto-reload` picks up file changes with `automation.reload`.
- `auto-persist` keeps editor-made automations across a restart.

## How to get to it (user POV)

- Settings > Automations & scenes (`/config/automation/dashboard`), then `Create automation`.
- In the editor, `Menu` > `Edit in YAML`, then `Save` and `Rename` in the dialog.
- Edit `automations.yaml` by hand, then Developer tools' YAML reload or a service call to `automation.reload`.
- Services `automation.trigger`, `turn_on`, `turn_off`, `toggle`, `reload` over REST or WebSocket.

## Driving it with hars-verify

Preconditions:

- A run started with `$V up --seed .claude/skills/verify-hars/seeds/automations` (adds `configuration.yaml` and the automation `Verify probe`, which writes `verify probe fired` to the system log when `sensor.verify_probe` turns `on`).
- `$V doctor` is OK. Then `eval "$($V env | grep -E '^(CONFIG|EVIDENCE)=')"`.

- **YAML loaded.** Run `$V api GET /api/states/automation.verify_probe --save probe-before`. `HTTP 200`, `"state":"on"`, `"last_triggered":null`.
- **List.** Run `$V shot /config/automation/dashboard list-before --wait-text "Verify probe"`. Exit 0; the ARIA snapshot has row `Verify probe Never Overflow menu` with a checked `switch`.
- **Trigger.** A sensor reports `on`. Run `$V api POST /api/states/sensor.verify_probe '{"state":"on"}' --save probe-trigger`. `HTTP 201`.
- **Effects.** Run `$V api GET /api/states/automation.verify_probe --until '"last_triggered":"2' --save probe-after` and `$V ws --until 'verify probe fired' --save probe-syslog '{"type":"system_log/list"}'`. `last_triggered` is a timestamp from the trigger; the log has a `WARNING` with `"message":["verify probe fired"]`.
- **Create in editor.** Run `$V browser .claude/skills/verify-hars/scripts/journeys/automation-editor.mjs`. It prints `saved automation id=<id> alias=Verify editor` and captures `editor-1-yaml`, `editor-2-rename-dialog`, `editor-3-saved` (URL `/config/automation/edit/<id>`) and `editor-4-list`.
- **Saved to file.** Run `cp "$CONFIG/automations.yaml" "$EVIDENCE/automations-after-editor.yaml"; cat "$CONFIG/automations.yaml"`. A second item `id: '<id>'`, `alias: Verify editor`, trigger on `sensor.verify_editor`.
- **Editor automation runs.** Run `$V api POST /api/states/sensor.verify_editor '{"state":"on"}' --save editor-trigger`, then `$V api GET /api/states/automation.verify_editor --until '"last_triggered":"2' --save editor-after` and `$V ws --until 'Verify editor fired' '{"type":"system_log/list"}'`. `last_triggered` is set; the log has `Verify editor fired`.
- **Turn off.** Run `$V api POST /api/services/automation/turn_off '{"entity_id":"automation.verify_probe"}' --save off-call`, then `$V api POST /api/states/sensor.verify_probe '{"state":"off"}'`, `$V api POST /api/states/sensor.verify_probe '{"state":"on"}'`, `sleep 1` (an absence can't be polled for), and `$V api GET /api/states/automation.verify_probe --save off-after`. `off-after.txt` has `"state":"off"` and the same `last_triggered` as `probe-after.txt`.
- **Turn on.** Run `$V api POST /api/services/automation/turn_on '{"entity_id":"automation.verify_probe"}' --save on-call` and `$V api GET /api/states/automation.verify_probe --until '"state":"on"' --save on-after`. `HTTP 200` with `"state":"on"`.
- **Reload.** Run `$V api GET /api/states/automation.verify_reload --save reload-before` (`HTTP 404`, exit 1), then append one with `printf '%s\n' '- id: verify_reload' '  alias: Verify reload' '  triggers:' '    - trigger: state' '      entity_id: sensor.verify_reload' '      to: "on"' '  actions:' '    - action: system_log.write' '      data:' '        message: verify reload fired' >> "$CONFIG/automations.yaml"` and run `$V api POST /api/services/automation/reload '{}' --save reload-call` and `$V api GET /api/states/automation.verify_reload --save reload-after`. `HTTP 200` for both, and `"friendly_name":"Verify reload"`.
- **Persist.** Run `cp "$CONFIG/automations.yaml" "$EVIDENCE/automations-final.yaml"`, `$V stop && $V start`, then `$V api GET /api/states/automation.verify_editor --save editor-after-restart` and `$V shot /config/automation/dashboard list-after-restart --wait-text "Verify editor"`. The automation is there with `"friendly_name":"Verify editor"`.

## Gotchas

- A fresh hars has no `configuration.yaml`, so no automation integration: `/api/services` lists only `system_log`, and the editor has nowhere to save. Home Assistant writes that file on first start; hars doesn't. Seed it (`--seed .../seeds/automations`) and report the difference if a journey depends on it.
- Supported triggers: state, numeric-state, time, template. `delay`, `wait_template`, traces, scripts and blueprints are not implemented; the editor's trace button and blueprint pages won't work.
- With no blueprints, `Create automation` goes straight to `/config/automation/edit/new` (HA shows a chooser dialog only when blueprints exist).
- The editor's text area is CodeMirror: click `.cm-content`, select all, `Delete`, then `keyboard.insertText`. `fill` doesn't work on it.
- The Rename dialog's textbox doesn't resolve inside `getByRole("dialog")`; wait for and click `getByRole("button", { name: "Rename", exact: true })`.
- The editor logs `trigger_platforms/subscribe` / `condition_platforms/subscribe -> unknown_command` and `pageerror: Object`; known gaps, not this feature's failure.
- The entity id comes from the alias (`Verify editor` → `automation.verify_editor`), not the numeric `id`.
- The editor rewrites the whole file in HA's YAML style (`'on'` quoting, flattened list indentation); compare content, not bytes.
