# Activity and history

The recorder keeps every state change, so a user can see on the **Activity**
page (the logbook) what happened and why ("Verify probe triggered by state
of sensor.verify_probe"), and on **History** how an entity's state changed
over time. Both pages read the same WebSocket feeds the app uses.

## Sub-features

- `logbook-page` lists events on `/logbook` with the cause of each automation run.
- `logbook-ws` returns the same entries from `logbook/get_events` and streams new ones with `logbook/event_stream`.
- `history-page` charts an entity on `/history?entity_id=<id>`.
- `history-ws` returns the states from `history/history_during_period` and streams with `history/stream`.
- `recorder-persist` keeps the history across a restart.

## How to get to it (user POV)

- Sidebar `Activity` (`/logbook`) and `History` (`/history`); `Add target` picks entities on History.
- An entity's more-info dialog has History and Activity sections (same feeds).

## Driving it with hars-verify

Preconditions:

- A run started with `$V up --seed .claude/skills/verify-hars/seeds/automations`, `$V doctor` OK.
- Something happened: run `$V api POST /api/states/sensor.verify_probe '{"state":"on"}'`, so `Verify probe` fires once.
- `T=$(date -u -v-10M +%Y-%m-%dT%H:%M:%SZ)` (macOS; on Linux `date -u -d '-10 min' +%FT%TZ`).

- **Logbook feed.** Run `$V ws --save logbook '{"type":"logbook/get_events","start_time":"'"$T"'"}'`. Exit 0; an entry has `"name":"Verify probe"`, `"message":"triggered by state of sensor.verify_probe"`, `"entity_id":"automation.verify_probe"`, `"context_entity_id":"sensor.verify_probe"`.
- **Activity page.** Run `$V shot /logbook activity --wait-text "Verify probe"`. Exit 0; the screenshot shows the `Verify probe` row with its cause.
- **History feed.** Run `$V ws --save history '{"type":"history/history_during_period","start_time":"'"$T"'","entity_ids":["sensor.verify_probe"],"minimal_response":true,"no_attributes":true}'`. Exit 0; `result["sensor.verify_probe"]` is a list of `{"s": <state>, "lu": <epoch>}` with an `"s":"on"`.
- **History page.** Run `$V shot "/history?entity_id=sensor.verify_probe" history --wait-text "verify probe"`. Exit 0; the target chip and chart row read `verify probe`.
- **Persist.** Run `$V stop && $V start`, then the History feed command again. The `on` state from before the restart is still returned.

## Gotchas

- An entity with no `friendly_name` shows as its object id with spaces (`verify probe`), so wait for that text, not `sensor.verify_probe`. Set `attributes.friendly_name` in the POST to get a nicer name.
- The History chart is a canvas; the ARIA snapshot only has the legend and chips. Use the WebSocket feed for values and the screenshot for the picture.
- A state set seconds ago is a sliver at the right edge of the default 3-hour window; don't read the picture as "no data".
- `start_time` must be ISO 8601 with a zone; too narrow a window misses the event.
