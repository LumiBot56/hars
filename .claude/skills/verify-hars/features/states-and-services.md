# States and services

Dashboards, the phone app and scripts all read entity states, call services
and listen for changes through HA's REST and WebSocket APIs. A fresh
install has the sun (`sun.sun` and `sensor.sun_next_*`) and `zone.home`;
anything reporting through the API (as the companion app's sensors do) gets
an entity at once.

## Sub-features

- `states-read` lists and gets states (`GET /api/states`, `GET /api/states/<id>`, WS `get_states`).
- `states-write` creates or updates a state from a device report (`POST /api/states/<id>`: 201 new, 200 update).
- `services-list` lists services by domain (`GET /api/services`, WS `get_services`).
- `services-call` calls a service (`POST /api/services/<domain>/<service>`, WS `call_service`).
- `events-subscribe` streams `state_changed` events (WS `subscribe_events`).
- `overview` shows the Overview dashboard in the UI.

## How to get to it (user POV)

- Sidebar `Overview` (`/home/overview` on a new install).
- Any API client with a token: the companion app, scripts, Developer tools in the UI.

## Driving it with hars-verify

Preconditions:

- A run from `$V up` (add `--seed .claude/skills/verify-hars/seeds/automations` for the `automation` services), `$V doctor` OK.

- **Fresh states.** Run `$V api GET /api/states --save states`. `HTTP 200`; the list has `sun.sun`, `zone.home` and six `sensor.sun_next_*`.
- **Report a state.** Run `$V api POST /api/states/sensor.verify_temp '{"state":"21.5","attributes":{"unit_of_measurement":"°C","friendly_name":"Verify temp"}}' --save temp-new`. `HTTP 201` (first time), then the same with `"22"` gives `HTTP 200`.
- **Live events.** In one call, change a state while listening: `( sleep 1.5; $V api POST /api/states/sensor.verify_temp '{"state":"23"}' >/dev/null ) & $V ws --listen 3 --save events '{"type":"subscribe_events","event_type":"state_changed"}'; wait`. The transcript has an event with `"entity_id":"sensor.verify_temp"`, `old_state.state` `22` and `new_state.state` `23`.
- **Services.** Run `$V api GET /api/services --save services`. Without a seed: only `system_log` (`clear`, `write`). With the automations seed: also `automation` (`reload`, `toggle`, `trigger`, `turn_off`, `turn_on`).
- **Call a service.** Run `$V ws --save call '{"type":"call_service","domain":"system_log","service":"write","service_data":{"message":"from verify","level":"warning"}}'`, then `$V ws --until 'from verify' '{"type":"system_log/list"}'`. The first result is `success`; the log has `from verify`.
- **Overview.** Run `$V shot /home/overview overview --wait-text Overview`. Exit 0; with no devices the page reads `No devices here yet` with `Add new device`.

## Gotchas

- A fresh install has no lights, switches or other controllable entities, and no `homeassistant.*` or `persistent_notification.*` services; controlling a device needs an integration (see "Not mapped yet" in README.md).
- `POST /api/states` sets the state as a report; it doesn't call the device. It's the right stand-in for a sensor, not for "turn on the light".
- WebSocket `call_service` takes `service_data` (or `target`), REST takes the data as the body.
- The Overview on a new install is the generated "new overview dashboard"; `ws lovelace/config -> config_not_found` in `browser-errors.txt` is normal.
