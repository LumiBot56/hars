# Onboarding and login

A new user opens hars in a browser, goes through Home Assistant's onboarding
screens to create the owner, and lands on the Overview. From then on they
log in on HA's login page, and apps get tokens through the same login flow
to use the REST and WebSocket APIs.

## Sub-features

- `onboard-user` creates the owner from the "Create user" screen.
- `onboard-steps` walks Home location, Country, "Help us help you" and the final step to the Overview.
- `onboard-store` records every step as done, so a restart doesn't show onboarding again.
- `login-page` logs an existing user in on `/auth/authorize`.
- `login-token` issues an access token through the login flow (`/auth/login_flow`, `/auth/token`).
- `api-rest` answers authed REST (`GET /api/`, `GET /api/config`).
- `api-ws` authenticates a WebSocket and answers commands.

## How to get to it (user POV)

- Open `http://<host>:<port>/` on a fresh install: it redirects to `/onboarding.html`.
- Open `/` on an onboarded install while logged out: it redirects to `/auth/authorize`.
- An app or script runs the login flow (`scripts/hars-token.sh URL USER PASS`) and calls the APIs with the token.

## Driving it with hars-verify

Preconditions:

- A run started with `$V up --onboarding` (no login exists); `$V doctor` shows `onboarding pending` and `GET /onboarding.html 200`.
- For `login-*` and `api-*` alone, a plain `$V up` (owner `verify` already exists) is enough.

- **Welcome screen.** Open the app logged out. Run `$V shot / welcome --no-login --wait-text "Create my smart home"`. Exit 0; the ARIA snapshot's URL is `/onboarding.html` with heading `Welcome!` and button `Create my smart home`.
- **Whole onboarding.** Create the owner and finish every step. Run `$V browser .claude/skills/verify-hars/scripts/journeys/onboarding.mjs`. It prints `onboarded; landed on <url>/home/overview` and captures `onboarding-1` … `onboarding-7` (Welcome, filled Create user form, Home location, Country, Help us help you, final step, Overview).
- **Store.** Check every step is recorded. Run `eval "$($V env | grep ^CONFIG=)"; cat "$CONFIG/.storage/onboarding"`. `data.done` is `["user","core_config","analytics","integration"]`.
- **Restart.** Run `$V stop && $V start && $V doctor`. Doctor now runs the authed checks (`api authed GET /api/ ok as verify`) and `GET / 200`; `$V shot / after-restart` lands on `/home/overview`, not onboarding.
- **Login page.** Log in as a user would. Run `$V shot /config/dashboard settings --wait-text Settings`. The helper fills the two `ha-auth-flow` inputs and clicks `Log in`; the snapshot URL is `/config/dashboard`.
- **Token and REST.** Run `$V api GET /api/ --save api-root` and `$V api GET /api/config --save api-config`. `HTTP 200` with `{"message":"API running."}`; the config body has `"version":"2026.6.1"`.
- **Bad password.** Run `scripts/hars-token.sh "$URL" verify wrong-pass` (after `eval "$($V env | grep ^URL=)"`). Exit 1 with `login failed for verify`.
- **WebSocket.** Run `$V ws --save ws-user '{"type":"auth/current_user"}'`. Exit 0; the result has `"name":"Verify"` after onboarding (`"name":"verify"` after `auth add`) and `"is_owner":true`.

## Gotchas

- The run's user and password are fixed (`verify` / `verify-pass`); the onboarding journey uses them so the helper's token works afterwards. Onboarding with other credentials leaves `$V api` unable to log in.
- `$V doctor` skips authed checks until onboarding's last step is stored and the run is restarted with `$V start` (that is when the helper switches the run to authed mode).
- Required field labels end in `*` (`Name*`, `Username*`, `Password*`, `Confirm password*`); use `exact: true` or `Name*` also matches `Username*`.
- The Home location step's `Next` works without choosing a location; don't use `Detect` (it would ask a network service).
- `ws lovelace/config -> config_not_found` after landing on the Overview is normal for a new install (HA answers the same).
- `hars auth add` writes the owner and marks onboarding done in one go; it is not the onboarding UI path. Use `up --onboarding` to prove onboarding.
