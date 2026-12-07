# Import from Home Assistant

A user moving from Home Assistant copies their HA config folder, runs
`hars import` on it (a dry run first), and starts hars with their logins,
automations and other stores carried over. The import refuses unsupported
HA versions and refuses to overwrite an install that already has data
unless forced.

## Sub-features

- `import-dry-run` reports what would come across and changes nothing.
- `import-run` copies the supported stores and YAML and writes `import-report.json`.
- `import-login` lets the user log in with their HA credentials afterwards.
- `import-automations` runs the imported automations.
- `import-version` refuses a release outside 2026.6–2026.11 and a folder with no `.HA_VERSION`.
- `import-existing` refuses an install that already has a login, unless `--force`.

## How to get to it (user POV)

- `hars import /path/to/ha-copy --dry-run`, then without `--dry-run`, with hars stopped (native, or `docker run … hars import /ha`).
- The installer's `HARS_IMPORT=/path/to/ha-copy` runs the same import on a new install.

## Driving it with hars-verify

Preconditions:

- A run prepared but not started, with no login: `out=$($V up --onboarding --no-start) && eval "$out"`.
- An HA-shaped source with the run's login, inside the run dir so `$V down` removes it: `eval "$($V env | grep -E '^(BIN|EVIDENCE|CONFIG)=')"; SRC="$CONFIG/../ha-source"; cp -a .claude/skills/verify-hars/seeds/ha-import "$SRC" && HARS_CONFIG="$SRC" "$BIN" auth add verify verify-pass`. (`auth add` writes HA's own auth files; the seed has `.HA_VERSION` 2026.6.1, `configuration.yaml` and the automation `Imported probe`.)

- **Dry run.** Run `$V cli -- import "$SRC" --dry-run | tee "$EVIDENCE/import-dry-run.txt"`. Exit 0; `Home Assistant 2026.6.1: would import 3 store(s): auth, auth_provider.homeassistant, onboarding`, `YAML: automations.yaml, configuration.yaml`, `automations: 1 of 1 supported`. `ls -A "$CONFIG"` is still empty.
- **Import.** Run `$V cli -- import "$SRC" | tee "$EVIDENCE/import.txt"`. Exit 0; `imported 3 store(s)` and `Report: <config>/import-report.json`. Copy the report to `$EVIDENCE`.
- **Start and log in.** Run `$V start && $V doctor`. `doctor: OK` with `api authed GET /api/ ok as verify`: the imported credentials work.
- **Imported automation runs.** Run `$V api POST /api/states/sensor.imported_probe '{"state":"on"}'`, then `$V api GET /api/states/automation.imported_probe --until '"last_triggered":"2' --save imported-after` and `$V ws --until 'imported probe fired' '{"type":"system_log/list"}'`. `last_triggered` is set; the log has `imported probe fired`.
- **UI.** Run `$V shot /config/automation/dashboard imported-list --wait-text "Imported probe"`. Exit 0.
- **Wrong version.** Run `printf 2025.12.4 > "$SRC/.HA_VERSION"; $V stop; $V cli -- import "$SRC" --force`. Exit 1; stderr says `this is Home Assistant 2025.12.4; hars imports 2026.6 to 2026.11. Update Home Assistant to 2026.11 first …`. Restore with `printf 2026.6.1 > "$SRC/.HA_VERSION"`.
- **Existing install.** With `.HA_VERSION` restored, run `$V cli -- import "$SRC"` (no `--force`) on the now-populated run. Exit 1; `… already has different auth, core.config_entries (removed), … ; re-run with --force to replace them`.

## Gotchas

- `$V cli` refuses while the server runs; `$V stop` first. Importing under a running hars would be overwritten by its next save.
- Use `up --onboarding --no-start`: a plain `up` adds a login first, and the import then refuses without `--force`.
- The source must be a separate folder; importing the run's own config dir is refused ("or is the source").
- Never import a real HA config into a verification run: it holds tokens, locations and device credentials. Build sources from `seeds/ha-import` only.
