---
name: verify-hars
description: Launch a throwaway hars (the Rust Home Assistant core in this repo) on its own port and config dir, then drive it the way a user does through the official Home Assistant web UI (Playwright), the REST API, the WebSocket API and the `hars` CLI, and capture evidence. Use it to prove a change works in the real app, reproduce a bug before fixing it, or take before/after screenshots. Never touches the live install on :8123.
---

# Verify hars in the real app

hars serves Home Assistant's official frontend plus HA's REST (`/api/…`) and
WebSocket (`/api/websocket`) APIs. Users touch, in order of importance: the
web UI, the companion app (same APIs), and the offline CLI (`hars auth add`,
`hars import`, `hars plugin …`). Everything here goes through one helper,
`scripts/hars-verify`, which keeps each instance isolated:

- own config dir and log under `$HARS_VERIFY_HOME/runs/<run>/` (deleted by `down`)
- own port, the first free one in 18200–18299, bound to 127.0.0.1
- own evidence dir `$HARS_VERIFY_HOME/evidence/<run>/` (never deleted by the helper)

Two runs can go side by side, even from two agents: ports are claimed
atomically. Every command acts on the run named by `HARS_RUN` and never
guesses one; `export HARS_RUN=<run>` in each Bash call (shell state doesn't
persist). **Never drive port 8123** or any hars you didn't start: 8123 is
where a real install runs (the installer's default), and other agents'
instances may be on nearby ports.

Feature recipes are in [features/README.md](features/README.md). Read it
before driving anything.

## Environment

Set these in every shell (they don't persist between Bash calls):

```sh
cd <repo root>
export V=.claude/skills/verify-hars/scripts/hars-verify
export HARS_VERIFY_HOME=~/.cache/hars-verify   # the default; needs ~300 MB, put it on a roomy disk
export CARGO_TARGET_DIR=...                     # only if you build with one: the helper looks for the binary there (else ./target)
export PATH=$HOME/.cargo/bin:$PATH
```

`HARS_BIN=/path/to/hars` overrides the binary. `HARS_FRONTEND=/path/to/hass_frontend`
overrides the frontend. Needs: `curl`, `python3`, `node` ≥ 22 (global
`WebSocket`), `npm`, `lsof`.

## Launch

One-time setup (idempotent; ~280 MB frontend + Playwright 1.64.1, Chromium
from Playwright's shared cache):

```sh
$V setup     # frontend pinned by the Dockerfile's FRONTEND_VERSION/SHA256, checksum-checked, map-patched
$V build     # cargo build --release --locked (use the same CARGO_TARGET_DIR every time)
```

Start a run (from an empty config dir every time):

```sh
out=$($V up) && eval "$out"     # stdout is only `export HARS_RUN=<run>`; details go to stderr
```

| Flag | Effect |
|---|---|
| (none) | `hars auth add verify verify-pass` first (owner, onboarding complete), then start |
| `--onboarding` | no login: the UI shows onboarding (journey in `features/onboarding-and-login.md`) |
| `--seed DIR` | copy DIR into the config dir first. `seeds/automations` = `configuration.yaml` + one automation |
| `--no-frontend` | API only |
| `--no-start` | prepare the config dir only (for `cli` commands such as `import`), then `$V start` |

Note the run id it prints; later Bash calls need `export HARS_RUN=<run>`.
`up` refuses a binary older than any `crates/**/*.rs` (rebuild first), and
an evidence dir that already has files (pick a new `HARS_RUN`). It is
ready when it returns: the log has `hars listening on http://127.0.0.1:<port>`
(logged after every integration's first setup and after automations attach;
HTTP answers earlier, so a 200 alone is not readiness), and an authed
`GET /api/` answered `{"message":"API running."}`. Cold start is ~1–2 s.

## Doctor

Run first, and whenever anything looks off. Read-only; exit 0 means drivable.

```sh
$V doctor
```

It checks: binary not older than the sources and not rebuilt since the server started, the run's pid alive and still running that binary, the port
held by that pid (not someone else), authed `GET /api/`, `/api/config`
version (`2026.6.1`), WebSocket auth + ping, and the frontend (`GET /`, or
`/onboarding.html` while onboarding is pending). `WARN checkout is now …`
means you changed commits since `up`: `down` and `up` again.

## Drive

| Command | What it does |
|---|---|
| `$V shot PATH NAME [--wait-text T]… [--no-login]` | log in through the real login page, open PATH, wait for each visible text, save `NAME.png` + `NAME.aria.txt`; exit 1 if a text never shows |
| `$V browser SCRIPT.mjs [ARGS]` | run your own Playwright script; it gets a logged-in session from `HARS_BROWSER_LIB` (below) |
| `$V api METHOD PATH [JSON] [--save NAME] [--until TEXT]` | REST with the run's token; prints `HTTP <code>` then the body; exit 1 on non-2xx. `--until` (GET only) asks again for up to 10 s until the body contains TEXT (for effects that follow asynchronously, such as an automation run) and fails if it never does |
| `$V ws [--listen S] [--save NAME] [--until TEXT] MSG…` | WebSocket: auth, send each JSON message (ids added), wait for its result; `--listen` keeps printing events for S seconds; exit 1 if any result fails. `--until` resends (reads only) for up to 10 s until the output has TEXT |
| `$V cli [--] ARGS…` | an offline `hars` command on the run's config (`import`, `plugin`, `auth add`); refuses while the server runs, and with no ARGS |
| `$V stop` / `$V start` | stop (SIGTERM, hars saves) and start again on the same config and port: restart-persistence proofs |
| `$V env` / `$V token` / `$V runs` | the run's URL, login, dirs, pid, log; an access token; all runs |

Shipped journeys (run with `$V browser <path>`):
`scripts/journeys/onboarding.mjs`, `scripts/journeys/automation-editor.mjs`.

A custom browser script:

```js
const { session } = await import(process.env.HARS_BROWSER_LIB);
const s = await session();                    // logged in as verify, app connected
await s.go("/config/automation/dashboard");   // navigate + wait for the app shell
await s.page.getByRole("button", { name: "Create automation" }).click();
await s.waitText("New automation");
await s.capture("my-step");                   // <evidence>/my-step.png + .aria.txt
await s.close();                              // appends to <evidence>/browser-errors.txt
```

Handles: prefer `getByRole(role, { name, exact: true })` taken from a
`*.aria.txt` snapshot. Playwright's role and text locators pierce the
frontend's shadow DOM; CSS selectors mostly don't. Field labels carry a `*`
when required (`"Name*"`), and without `exact: true` `"Name*"` also matches
`"Username*"`.

## Evidence

Everything lands in `$HARS_VERIFY_HOME/evidence/<run>/`: `*.png`,
`*.aria.txt` (URL on line 1), `--save` transcripts (`*.txt` for REST,
`*.jsonl` for WebSocket with `>` sent and `<` received), `browser-errors.txt`,
and `hars.log` (copied on `stop`/`down`). Copy any file you need as proof
there too (`cp "$CONFIG/automations.yaml" "$EVIDENCE/"`, after
`eval "$($V env | grep -E '^(CONFIG|EVIDENCE)=')"`).

Proof standards:

- Go through the user's path: the UI, or the API the UI/app calls. Never edit
  `.storage` files under a running server or call internals.
- Capture the action and the resulting state (before → action → after),
  not just the final screen.
- Check the side effect a second way: the file written (`automations.yaml`,
  `.storage/*`), the state via `api GET /api/states/<id>`, the log line via
  `ws '{"type":"system_log/list"}'`, the logbook entry, and that it survives
  `stop`/`start` when it's meant to persist.
- `browser-errors.txt` is part of the proof. Known noise on this frontend:
  `lovelace/config -> config_not_found` (fresh install, HA does the same),
  `trigger_platforms/subscribe` and `condition_platforms/subscribe ->
  unknown_command` plus `pageerror: Object` in the automation editor (not
  implemented in hars yet). Anything else is a finding.
- No real network, devices or accounts. Integrations that need a device
  need a debug build and a 127.0.0.1 stand-in (CONTRIBUTING.md); none ships
  here yet.
- For a bug, run the journey on the unfixed binary first (`HARS_BIN=` an
  old build, or `git stash` + `$V build`), keep that run's evidence, then
  again on the fix.

## Cleanup

```sh
$V down          # this run: SIGTERM its pid (SIGKILL after 10 s), copy hars.log to evidence, delete the run dir
$V down --all    # every run under $HARS_VERIFY_HOME/runs
```

`down` only signals the pid it recorded at `up`/`start`, and only while
that pid is still running the run's binary; it never kills by name. If the
log can't be copied to the evidence dir, `down` stops and keeps the run dir.
Drive commands refuse to run unless the run's own server holds the run's
port.
Evidence stays in `$HARS_VERIFY_HOME/evidence/<run>/`; delete old evidence
dirs yourself when they're no longer needed. If a shell died mid-run,
`$V runs` lists what's left and `$V down --all` clears it.

## Helpers

- `scripts/hars-verify`: everything above (`$V help` prints usage).
- `scripts/ws.mjs`, `scripts/browser.mjs`, `scripts/shot.mjs`: called by `hars-verify`.
- `scripts/journeys/*.mjs`: whole user journeys; read the header of each.
- `seeds/automations/`, `seeds/ha-import/`: config dirs for `up --seed` and the import journey.
- `scripts/hars-token.sh` (repo root): the login the helper uses for tokens.
