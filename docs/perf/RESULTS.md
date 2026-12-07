# Performance results

Measured numbers, newest last, so a change can be compared with what came
before. How to measure, and the budgets, are in [../PERF.md](../PERF.md).
Process rows come from `scripts/perf.sh` (Linux, or `scripts/perf-docker.sh`
from macOS); bench rows from `cargo bench -p ha-core --bench core`. Add an
entry when a pull request changes the numbers; say what was measured, where,
and what changed.

### M0 (core), 2026-11-13

No integrations yet, so this is the floor the inventory builds on, not a gate
result. Docker on an Apple-silicon Mac (linux/aarch64, 2 vCPUs).

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 2.02 MiB | 8 ms | 13.2 MiB | 12.4 MiB | 0.000 % | 0.00 | 3 | 5s warm-up, 30s quiet |

Idle is truly idle: no CPU time and no voluntary context switches over the quiet window.

**RSS finding:** 8 MiB of the 13.2 MiB is a single mimalloc arena backed by
transparent huge pages (the container's kernel has THP set to `always`, and
`AnonHugePages` is 8192 kB). With `MIMALLOC_ALLOW_THP=0`, the same binary sits at
3.7 MiB (`AnonHugePages` 0). mimalloc's `no_thp` Cargo feature does not help,
because it only skips the `madvise` call.

### THP off by default, 2026-11-13

`hars` now sets `PR_SET_THP_DISABLE` (via `rustix`) and re-execs itself once
at start-up, so the new image allocates nothing with THP on. Setting the flag
without re-exec only got to 7.6 MiB, because mimalloc faults 4 MiB of huge
pages before `main` runs. A build-time mimalloc define was also tried and
rejected: a plain `CFLAGS` in the environment, or `cargo install --git`,
silently drops it. The pid is kept across the exec, and
`MIMALLOC_ALLOW_THP=1` keeps THP on. Same container, built with
`CFLAGS=-O2`:

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 2.02 MiB | 7 ms | 4.1 MiB | 3.1 MiB | 0.000 % | 0.00 | 3 | 5s warm-up, 30s quiet |

Idle RSS went from 13.2 to 4.1 MiB (−69 %), and start-up did not get slower.

### Auth, 2026-11-14

`/api/*` now needs a token, so `perf.sh` creates a login (`hars auth add`) and
the warm-up logs in first, as the frontend does: bcrypt at cost 12 on a
blocking thread, then a `.storage/auth` write. The warm-up must be longer
than tokio's 10 s blocking-thread keep-alive, or that thread exits during the
quiet window and the wakeup count is wrong (`perf.sh` warns).

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 2.70 MiB | 10 ms | 5.2 MiB | 4.3 MiB | 0.000 % | 0.00 | 3 | 15s warm-up, 30s quiet |

Where the extra 1.1 MiB comes from, measured on the same binary (RSS /
anonymous, 15 s after each step):

| after | RSS | anonymous |
|---|---|---|
| start, no login | 4.5 MiB | 1.0 MiB |
| 20 rejected `/api/` requests | 4.7 MiB | 1.0 MiB |
| 1 login | 5.1 MiB | 1.2 MiB |
| 6 logins | 5.2 MiB | 1.3 MiB |

The baseline gained 0.5 MiB, mostly the larger binary's mapped pages. The
first login adds 0.4 MiB: mimalloc keeps the heap the blocking thread used for
bcrypt. Each further login costs about 20 KiB (a refresh token in memory).

### WebSocket API, 2026-11-14

Same harness as above (no WebSocket client connected). An open connection
costs one timer: the 55 s heartbeat ping.

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 3.08 MiB | 9 ms | 5.5 MiB | 4.6 MiB | 0.000 % | 0.00 | 3 | 15s warm-up, 30s quiet |

### Registries, dashboards, zones/people and `sun`, 2026-11-14

Fresh install (no imported data), so `sun` runs at the default location.
Its position refreshes every 2 to 20 minutes depending on the sun's phase,
as in HA, each a single timer; none fell in this 60 s window.

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 3.70 MiB | 10 ms | 6.7 MiB | 5.8 MiB | 0.000 % | 0.00 | 3 | 15s warm-up, 60s quiet |

### `met`, 2026-11-14

`PERF_MET=1 scripts/perf-docker.sh 15 60`: a home in London with HA's
onboarding `met` entry, so the run includes a real fetch from api.met.no
(60 KB of JSON, 88 time steps) and holds its forecast.

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 5.14 MiB | 13 ms | 8.7 MiB | 7.6 MiB | 0.000 % | 0.00 | 3 | 15s warm-up, 60s quiet, `met` running |
| 5.14 MiB | 11 ms | 7.4 MiB | 6.5 MiB | 0.000 % | 0.00 | 3 | 15s warm-up, 60s quiet, no `met` entry |

The binary grew 1.44 MiB (3,884,416 → 5,393,024 bytes), nearly all of it
the HTTPS client: rustls with ring, and Mozilla's roots compiled in. A
client that only did HTTP would not reach api.met.no. That size costs 0.7
MiB of RSS even when `met` doesn't run (6.7 → 7.4 MiB), from mapped pages.

Running `met` adds 1.3 MiB, split between 0.6 MiB of file-backed pages
(the TLS code it touches) and 0.6 MiB of anonymous memory (`PERF_DETAIL=1`).
What was tried:

- Loading the system's CA file (`rustls-native-certs`) instead: anonymous
  memory was 0.5 MiB higher (2668 vs 2184 kB), and it is blocking file
  I/O. Before that I/O moved off the async threads, it also put 31 ms onto
  start-up, because the client was built before the server bound its port.
  Compiled-in roots are what HA does too: it ships `certifi`. The Docker
  image now carries no CA bundle.
- Making the client for each fetch and dropping it afterwards: an idle
  `hars` holds no TLS state or socket between the hourly fetches.

Refreshes are one timer every 55–64 minutes, as HA, so none falls in the
window.

### Translations and icons, 2026-11-14

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 5.46 MiB | 11 ms | 7.5 MiB | 6.5 MiB | 0.000 % | 0.00 | 3 | 15s warm-up, 60s quiet |

The binary grew 320 KiB (5,393,024 → 5,720,704 bytes), mostly the 214 KB
of English strings and icons compiled in. Idle RSS barely moved (7.4 → 7.5
MiB): the strings are file-backed pages, read only while a request is
answered. Nothing is parsed or cached; an answer is the stored JSON
pieces joined.

### Entity filter, 2026-11-14

`subscribe_entities` filters (`ha_core::entityfilter`) run once per state
change per filtered subscription. The glob walk keeps byte offsets into the
entity id, so a match allocates nothing. `cargo bench -p ha-core -- entity_filter`
on an Apple M4:

| case | time |
|---|---|
| glob `sensor.phone_*_level` vs `sensor.phone_battery_level` | 76.6 ns |
| the iOS app's `include.domains [zone, person]`, rejecting a sensor | 18.2 ns |
| case 4, globs on both sides | 143 ns |

### `mobile_app` webhook, 2026-11-14

Release `hars` (aarch64-darwin), main vs the webhook branch: 6,337,120 →
6,419,920 bytes, **+80.9 KiB**. That is over the 64 KiB the feature's
design allowed for the whole webhook: `crypto_secretbox` is about 16.5 KB,
and the rest is the pipeline and commands. It is a candidate for trimming
once sensors and location land. Seal + open of a 2 KiB payload costs 12.1 µs
on an Apple M4 (a standalone bench written for the design, not in the
repository).

### Lossless recorded-event feed, 2026-11-15

Every `fire` now takes the bus's lossless-subscriber mutex (held across the
broadcast send, so the recorder's feed and the bus agree on order).
`cargo bench -p ha-core -- "state_write|fan_out"` on an Apple M4, main vs the
branch, with no lossless subscriber: every case within ±2 % (criterion: no
change for `state_write/changed/*` and `fan_out/*`; 106.3 vs 105.2 ns for
an unchanged write, which fires nothing).

| case | main | branch |
|---|---|---|
| `state_write/changed/no_attributes` | 247.4 ns | 243.7 ns |
| `state_write/changed/light_attributes` | 507.8 ns | 499.5 ns |
| `fan_out/feeds/16` | 550.4 ns | 553.2 ns |

### Docker image binary, CI gate, 2026-11-15

The binary from the Docker image (static musl, linux/aarch64, after the
recorder, history, logbook and shadow mode), run the way CI's resource step
runs it: `PERF_GATE=1 scripts/perf.sh ./hars-bin 15 30` in a `rust:1`
container on an Apple-silicon Mac. A fresh install: `sun` only.

| binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|
| 7.65 MiB | 21 ms | 7.2 MiB | 7.2 MiB | 0.000 % | 0.00 | 4 | 15s warm-up, 30s quiet |

The fourth thread is the recorder's writer. Earlier rows are glibc builds
from `scripts/perf-docker.sh`, so their binary sizes are not directly
comparable with this one. Within every budget.

### Onboarding in the browser, 2026-11-15

The onboarding views, `config/core/update` and `config/core/detect`,
`analytics`, `config_entries/subscribe`, the generated country, currency,
language and default-area tables, and `zone.home`, `sun` and `met` following
the home (a `watch` channel: no wakeups until the settings change). A fresh
install now saves `sun`'s config entry at its first start, as HA does.
`PERF_GATE=1 scripts/perf.sh /target/release/hars 10 30` in a `rust:1`
container on an Apple-silicon Mac (glibc builds, as `scripts/perf-docker.sh`
makes them), `main` (7b365dd) and the branch each built in its own target
volume, three runs each:

| build | binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads |
|---|---|---|---|---|---|---|---|
| main | 8,279,296 B (7.90 MiB) | 10–31 ms | 9.4–9.6 MiB | 8.4–8.6 MiB | 0.000 % | 0.00 | 4 |
| branch | 8,476,032 B (8.08 MiB) | 9–29 ms | 9.8–10.0 MiB | 8.8–9.0 MiB | 0.000 % | 0.00 | 4 |

The binary grows 196,736 B (192 KiB): the onboarding and settings commands
and about 8 KiB of generated tables. Idle RSS is 0.3–0.4 MiB higher, all of
it file-backed: with `PERF_DETAIL=1`, `Pss_File` is 6,685 → 7,020 kB and
`Anonymous` 2,088 → 2,052 kB, so it is the larger binary's pages, which the
kernel can drop, not heap. Start-up time is noise between runs. Idle stays
idle. Within every budget.

### `render_template` and minijinja, 2026-11-15

The first slice of Jinja templates (`ha_core::template` on minijinja 3.1.0
with the `vendor/minijinja` fuel patch, features `builtins`, `macros`,
`loop_controls`, `adjacent_loop_items`, `fuel`, `preserve_order`) and the
WebSocket `render_template` command, merged with onboarding.
`PERF_GATE=1 PERF_DETAIL=1 scripts/perf-docker.sh 10 30` (glibc build in
`rust:1`, Docker on an Apple-silicon Mac, 2 vCPUs), two runs. A fresh
install, `sun` only; no template is rendered, so the environments are
never built. `main` is main with onboarding, from the entry above.

| build | binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads |
|---|---|---|---|---|---|---|---|
| main | 8,476,032 B (8.08 MiB) | 9–29 ms | 9.8–10.0 MiB | 8.8–9.0 MiB | 0.000 % | 0.00 | 4 |
| branch | 9,197,760 B (8.77 MiB) | 11–13 ms | 9.8–10.0 MiB | 8.9–9.0 MiB | 0.000 % | 0.00–0.17 | 4 |

The binary grows 721,728 bytes. Idle RSS is within main's range; the
binary's file-backed pages are `Pss_File` 6,968–6,975 kB (main 7,020 kB),
anonymous memory 2,184–2,344 kB. The first run's 0.17 wakeups/s (5 in 30
s) didn't recur in the second (0.00); a `render_template` subscription
holds no task, timer or listener, because templates can't read states or
the clock yet, and nothing renders while idle.

Before main moved, the same command against 7b365dd (8,279,296 B, 9.6 MiB)
measured the first version at 8,869,888 B (+590,592) and, after the review
fixes below, 9,001,024 B (+721,728), both at 9.9 MiB idle RSS.

How the size was trimmed (macOS release builds against 7b365dd, same
toolchain and profile):

| build | bytes | vs 7b365dd |
|---|---|---|
| 7b365dd | 7,363,584 | |
| minijinja at the profile's `opt-level = 3` | 8,142,112 | +778,528 |
| minijinja at `opt-level = "z"` (kept) | 7,813,776 | +450,192 |
| the same with minijinja's default features | 7,863,664 | +500,080 |

`[profile.release.package.minijinja] opt-level = "z"` saves 328,336 bytes;
leaving out `debug`, `multi_template` and `std_collections` saves 49,888.
Rendering stays cheap at `"z"`: the default dashboard's
`## Welcome {{ user }}` takes 5.8 µs to compile and render and 1.1 µs to
render again (4.3 µs and 1.1 µs at `opt-level = 3`; Apple M4, release,
20,000 runs). Templates render once per subscription, never per state
write, so size wins. The growth is over the 256 KiB note threshold: it
buys Jinja itself, which the frontend uses for markdown cards and the
default dashboard's heading, and which automations and template entities
will need. Within every budget.

#### Review round: fuel, Python-semantics filters, render threads

The same command and container after the review fixes: minijinja's `fuel`
and `preserve_order` features, the deep-size fuel patch
(`vendor/minijinja`), Jinja's filters and tests with Python's rules
(`template/jinja.rs`), and renders on blocking threads behind two permits.

| build | binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|---|
| branch, first version | 8.46 MiB (8,869,888 B) | 10 ms | 9.9 MiB | 9.0 MiB | 0.000 % | 0.00 | 4 | 10s warm-up, 30s quiet |
| branch, after review | 8.58 MiB (9,001,024 B) | 11 ms | 9.9 MiB | 9.0 MiB | 0.000 % | 0.00 | 4 | 10s warm-up, 30s quiet |

+131,136 bytes for the fixes (macOS: 7,813,776 → 7,929,824, +116,048);
721,728 bytes over 7b365dd in all, the same as over main with onboarding. Idle RSS is unchanged: file-backed PSS
6,973 kB, anonymous 2,272 kB. A render now costs 1.2 µs cached and 6.2 µs
with compiling (was 1.1 and 5.8), and a template that runs to its whole
budget stops after 27 ms (Apple M4, release).

### Push notifications to the companion app, 2026-11-15

`mobile_app`'s notify services, the local push channel and cloud push
(`ha_integrations::mobile_app::notify`). Nothing new runs while nothing is
sent: a pending confirmation is one sleeping task (aborted when the app
confirms, 10 s at most), and the HTTPS client is made per push. Measured
with `PERF_GATE=1 PERF_CONFIG=<dir> scripts/perf-docker.sh 15 60`, the dir
holding one push-capable `mobile_app` registration (the services, the notify
entity's restore and the notifier are set up), Docker on an Apple-silicon Mac
(linux/aarch64):

| build | binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|---|
| branch, one push registration | 8.90 MiB | 10 ms | 9.9 MiB | 8.9 MiB | 0.000 % | 0.00 | 4 | 15s warm-up, 60s quiet |

No new dependency. Release binary on macOS arm64: 8,145,072 → 8,227,968
bytes (+82,896) over `main` at 1306935.

### Template functions: states, type casts, maths, time, 2026-11-15

HA's state, type cast, maths and time functions in `ha_core::template`
(Python's `datetime` model, number rules, `RenderInfo`) and two hooks in
`vendor/minijinja` (operators on objects, missing-attribute messages). No
dependency added. macOS release builds (Apple M4, same toolchain and
profile), `cargo build --release -p ha-server`:

| build | bytes |
|---|---|
| main (1306935) | 8,145,072 |
| branch | 8,410,064 (+264,992) |

The growth is just over the 256 KiB note threshold: it is the functions
dashboards use most (`states()`, `is_state`, `now()`, `float`, `round`,
`as_timestamp`, `relative_time`). Nothing runs while idle: a render reads
the state machine only while it runs (one `Arc` per state it iterates,
dropped at the end), and `render_template` still holds no task, timer or
listener after its reply, so idle RSS, CPU and wakeups are unaffected.
Hot paths (state writes, fan-out) are untouched.

### Templates in automations, 2026-11-16

Templates in YAML automations (`ha-automation`'s `tpl`, `cond`, `track`,
`listen`; `ha_core::template::{run, vars}` and the limited environment). A
`template` trigger is one task that listens only to the entities, domains
or states its last render read and sleeps otherwise; reading the clock
adds HA's minute tick. Renders run on the shared render threads, started
from tokio's blocking pool (so one pool thread lingers 10 s after a
render). Measured with `PERF_GATE=1 PERF_CONFIG=<dir> scripts/perf-docker.sh
15 60`, Docker on an Apple-silicon Mac (linux/aarch64), the dir holding a
`configuration.yaml` with the automations named:

| build | binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|---|
| branch, a template trigger on a sensor (template condition, templated notify) | 9.58 MiB | 10 ms | 11.4 MiB | 10.5 MiB | 0.000 % | 0.00 | 4 | 15s warm-up, 60s quiet |
| branch, that and a template trigger reading `now()` | 9.58 MiB | 16 ms | 11.1 MiB | 10.2 MiB | 0.000 % | 0.07 | 4 | 15s warm-up, 60s quiet |

The second row's wakeups are the `now()` template re-rendering once a
minute at second 0, as HA's `async_track_template_result` does: each tick
starts a render thread from the blocking pool, whose thread then exits
after its 10 s keep-alive. A trigger that reads only states wakes only when
one of them changes (the test `a_template_trigger_sleeps_until_what_it_reads_changes`
counts deliveries).

No dependency added (`smol_str`, already in the tree, is now a direct
dependency of `ha-automation`). macOS release builds (Apple M4, same
toolchain and profile), `cargo build --release -p ha-server`:

| build | bytes |
|---|---|
| main (4c78179) | 8,542,560 |
| branch | 8,857,216 (+314,656) |

The growth is over the 256 KiB note threshold. It is the automation engine
for templates: the template trigger's tracker (rate limits, listeners by
domain and for every state, the minute tick), HA's condition errors,
`render_complex`, script variables and the limited environment. It is only
paid in pages that run when an automation uses templates; an automation
without templates takes the same path as before and makes no variables.

### Reference install, hars and HA, 2026-11-16

The reference install, on the host it runs on: Docker Desktop on an
Apple-silicon Mac (linux/aarch64), bridge network, `TZ` set, the full
inventory (Hue over its event stream, LIFX and SwitchBot Cloud polled, met,
sun, the iPhone's registration, 4 automations). HA is
`ghcr.io/home-assistant/home-assistant:stable` (2026.6.1); `hars` is the
static musl image built from fd9ba06 under `--memory 150m`.

| | start-up | RSS | CPU | wakeups/s | threads |
|---|---|---|---|---|---|
| HA | 5.85 s | 203 MiB (427 MiB peak) | 0.199 % | 3.4 | 38 |
| `hars`, shadow mode | | 12.1 MiB | 0.017 % | 0.64 | 4 |
| `hars`, in charge | 0.39 s | 10.7 MiB | 0.023 % | 0.75 | 4 |

- **Start-up**: container start (`docker inspect` `StartedAt`) to HA's
  `homeassistant_started` event in its database, and to `hars`'s
  `listening` log line, by which point its automations are set up; the
  devices connect after.
- **RSS, CPU, wakeups**: five quiet minutes each, from `/proc` of the main
  process (CPU from `utime`+`stime`, wakeups as voluntary and involuntary
  context switches summed over its threads). HA and `hars` in shadow mode were
  measured side by side on 2026-11-15, 15 minutes after `hars` started; `hars`
  in charge on 2026-11-16, 5 minutes after the cutover. HA's peak is
  `VmHWM`, reached during its start-up.

Against HA on the same host and devices: about 1/19th of the memory, 1/9th of
the CPU, a fifth of the wakeups and 1/15th of the start-up time. The wakeups
are the device traffic: the Hue event stream and the LIFX and SwitchBot
polls, which HA does too. Within the [budgets](../PERF.md#budgets).

### Reference install again, 2026-11-20

The same install, now on `hars` alone: the image built from fc6592a
(static musl, linux/aarch64) under `--memory 150m` on the same host, with
the same devices and automations plus what has merged since 2026-11-16
(templates in automations, push notifications, the automation editor and
the Settings panel). HA's row is the 2026-11-15 measurement above: HA has
been stopped since the cutover, so it was not run again.

| | start-up | RSS | CPU | wakeups/s | threads |
|---|---|---|---|---|---|
| HA (2026-11-15) | 5.85 s | 203 MiB (427 MiB peak) | 0.199 % | 3.4 | 38 |
| `hars`, fc6592a | 0.59 s | 11.1 MiB (12.5 MiB peak) | 0.015 % | 0.65 | 12 |

- **RSS, CPU, wakeups**: `/proc` of the live process, read from a second
  container in its pid namespace, 11.5 hours after it started. RSS is the
  higher of two `smaps_rollup` readings five minutes apart (11.1 and 10.4
  MiB); the peak is `VmHWM`. CPU and wakeups are the averages over the
  whole 11.5 hours (`utime`+`stime` 6.02 s; 26,814 voluntary and
  involuntary context switches over all threads), which include its
  start-up and a day of normal use. The five quiet minutes alone measured
  0.010 % and 0.54 wakeups/s, but 3 clock ticks is too few to quote.
- **Start-up**: container start (`docker inspect` `StartedAt`) to the
  `listening` log line, on a copy of the live data in shadow mode with the
  network up, three runs: 0.53, 0.59 and 0.63 s. It was 0.39 s on
  2026-11-16. `hars` waits for each integration's first answer before it
  listens, as HA waits for set-up: when the host started before its
  network on 2026-11-19, the same build took 15.3 s, because the Hue
  bridge and the LIFX bulb did not answer until their time-outs.
- **Threads**: 12, up from 4. They are not yet explained; idle CPU and
  wakeups did not rise with them.

Against HA on the same host and devices: about 1/18th of the memory, 1/13th
of the CPU, a fifth of the wakeups and a tenth of the start-up time. Within
the [budgets](../PERF.md#budgets).

### LIFX from the UI, 2026-11-21

LIFX's config flow, its broadcast, the registry rows its set-up makes, and
a stop hook and reload for its entries. Nothing of it runs on an install
with no flow open and no LIFX entry: no timer, no task, no socket. The
broadcast's socket and a flow's socket to a bulb live only within the step
that uses them (8.5 s for a search, at most 15 s for a bulb that doesn't
answer) and are closed when it answers. An install with a LIFX entry runs
what it ran before (the 10 s poll, the 15-minute search), now ended with
its entry; a state write takes one lock per bulb more. At each start the
set-up goes over the bulb's five rows; a row that matches costs no copy of
the registries (the change measured for Hue, 2026-11-21).

Release binary (macOS arm64, stripped, `cargo build --release -p
ha-server`): main (44c84a9) 9,684,288 bytes, branch 9,750,592 (+66,304):
the flow, the broadcast, the product table, the row registration and the
stop hook. A bulb's connection holds two descriptors for its one UDP
endpoint (a std socket to send, which a stop closes at once, and tokio's to
read), where HA's transport holds one; not measured with a LIFX entry.

Idle, a fresh install with no LIFX entry. The Linux gate
(`scripts/perf-docker.sh`) was not run: Docker was not running on the
machine and was left that way. Measured on macOS as for Hue (both binaries
at once, 15 s warm-up, then 60 s):

| | idle wake-ups in 60 s | CPU time in 60 s | RSS | threads |
|---|---|---|---|---|
| main (44c84a9) | 0 | 0.00 s | 8,448 KiB | 12 |
| branch | 0 | 0.00 s | 8,640 KiB | 12 |

RSS moves by a couple of hundred KiB between runs of the same binary
(Hue's two runs of one main build read 8,592 and 8,448 KiB).

### Philips Hue from the UI, 2026-11-21

Hue's config flow, its discovery, the registry rows its set-up makes and a
stop hook for its entries. Nothing of it runs on an install with no flow
open and no Hue entry: no timer, no task, no socket (`hars` does not
listen for bridges that announce themselves; the user starts the dialog,
and discovery is one request then). An install with a Hue entry runs what
it ran before (the bridge's event stream), plus one lock per bridge that
a state write takes. Every install holds one more short string from start
(the discovery service's address).

At each start a Hue entry's set-up now goes over the bridge's registry
rows, one registry call per device and entity under the set-up lock. Each
call used to copy the registry snapshot and swap the copy in even when
the row was there and matched; a write that changes nothing now copies
and swaps nothing, for every caller of the registry.
`crates/ha-integrations/benches/hue_register.rs`, a bridge with 97
devices and 344 entities in a registry that also holds 300 devices and
3,000 entities of other integrations (criterion, an Apple-silicon Mac):

| | before | after |
|---|---|---|
| `hue_register/rows_that_match` (any start but the first) | 32.26 ms | 19.02 ms (−40 %) |
| `hue_register/rows_made` (the first start) | 34.55 ms | 32.84 ms (−5 %) |

What is left is the look-up of each row among the others (a scan, where
HA has an index): about 40 µs a row here, once per start.

Release binary (macOS arm64, stripped, `cargo build --release -p
ha-server`): main (176d942) 9,535,472 bytes, branch 9,684,288
(+148,816): the flow, the discovery and key requests, the row
registration and the sensors' units.

Idle, a fresh install with no Hue entry. The Linux gate
(`scripts/perf-docker.sh`) was not run for this change: Docker was not
running on the machine and was left that way. Measured on macOS instead
(an Apple-silicon Mac, both binaries at once on their own ports and
throwaway configs, 15 s warm-up, then 60 s; `top`'s idle wake-ups and CPU
time read at both ends, `ps` for RSS):

| | idle wake-ups in 60 s | CPU time in 60 s | RSS | threads |
|---|---|---|---|---|
| main (176d942) | 0 | 0.00 s | 8,592 KiB | 12 |
| branch | 0 | 0.00 s | 8,448 KiB | 12 |

CI's resource step runs the Linux gate on the pull request.

### Device and area edits, 2026-11-20

The Add integration dialog's last step: a device's name, area and labels,
a new area, the entity ids that follow from a name, and SwitchBot Cloud's
running entities taking a new name or id. All of it runs when a user
saves a change and at no other time: no timer and no task of its own,
nothing that wakes (the changed registry file is saved by the registries'
existing delayed save). What stays in memory is one reference per
SwitchBot entry, from its set-up until it is removed (an empty,
unallocated list on an install with none), and per SwitchBot entity the
names its id is made from (two short strings) behind a lock that a state
write and a rename take.

A state write of such an entity now reads its id and friendly name under
that lock. It allocates what it allocated on main: the state's text is
borrowed where the entity has a literal (a switch's `on`, `off` or
`unknown`) and an owned string where main had one too (a sensor's
reading, a button's last press, a climate's mode), and the friendly
name's JSON value is built per write as before. An earlier revision of
this change (8277405) made the switch's literal an owned string on every
report; the final review caught it. The remotes' refresh, which reports
a climate and a switch unchanged every 600 s, has a bench now
(`cargo bench -p ha-integrations`, `switchbot_report/remote_unchanged`;
an Apple-silicon Mac, criterion 0.7, the same bench file run on main):

| | time per report (climate and switch) |
|---|---|
| main (49c08fc) | 2.038 µs [2.031, 2.044] |
| branch, `--baseline main` | 2.005 µs [2.002, 2.009], change −0.43 %: "within noise threshold" |

The bench does not resolve one small allocation: the switch's state as an
owned string again, run the same way, measured 1.947 µs [1.945, 1.948],
so runs on this machine differ by a few percent whatever the code. What
the numbers show is that the lock and the closure cost nothing that can
be measured here; the borrowed literal is back because rule 2 says so,
not because a run was faster. A polled sensor's and a Bot's writes are
not in the bench (each needs an API answer first); by reading, they make
the same allocations as on main.

Release binary (macOS arm64, stripped, `cargo build --release -p
ha-server`): main (49c08fc) 9,469,328 bytes, branch 9,535,472
(+66,144).

The same change stops the registry from parsing every deleted entity row
for each entity it removes (the row for the same unique id is now looked
for in the rows' text first, and the list is changed in place instead of
copied per removal). Removing an entry's 1,000 entities from a registry of
8,000 (`Registry::clear_config_entry`, in memory, an Apple-silicon Mac,
one run each):

| | debug build | release build |
|---|---|---|
| before | 8.10 s | 634 ms |
| after | 0.74 s | 30 ms |

Then 200 single removals (`Registry::remove_entity`, 1,000 deleted rows
kept): 3.65 s to 0.34 s in a debug build, 280 ms to 28 ms in a release
build.

### Config flows, 2026-11-20

Adding an integration from the UI: the flow engine and SwitchBot Cloud's
flow, HA's flow views and four WebSocket commands, the registry rows a
set-up makes, removing an entry. Nothing in it runs or wakes while no flow
is open: no timer and no task. No memory is held either once every flow
was answered or its dialog closed (the list of flows in progress is then
empty and unallocated; a subscriber's listener exists only while its
WebSocket subscription does). A flow whose client vanished without
deleting it stays in memory (its id, step and form schema, a few hundred
bytes) until the next flow starts an hour or more later; at most 16 are
kept. A fresh install, as CI's gate
measures it (`scripts/perf-docker.sh 15 60`, Docker on an Apple-silicon
Mac, linux/aarch64), each row one run:

| | binary | start→/api/ | idle RSS | anonymous | idle CPU | wakeups/s | threads |
|---|---|---|---|---|---|---|---|
| main (064778f) | 9.84 MiB | 10 ms | 8.6 MiB | 2.80 MiB | 0.000 % | 0.00 | 12 |
| main (064778f) | 9.84 MiB | 8 ms | 9.8 MiB | 2.81 MiB | 0.000 % | 0.00 | 12 |
| branch | 9.96 MiB | 16 ms | 9.3 MiB | 2.82 MiB | 0.000 % | 0.00 | 12 |
| branch | 9.96 MiB | 7 ms | 11.6 MiB | 2.94 MiB | 0.000 % | 0.00 | 12 |

Idle CPU and wakeups are unchanged. The RSS of a run is the anonymous
memory plus however much of the binary the kernel happens to keep mapped
(`Pss_File` moved between 5.6 and 8.1 MiB from run to run of one binary),
so compare the anonymous column: within 0.14 MiB, and three runs of main
one commit earlier (385d917) spanned 2.88 to 3.00 MiB by themselves.

Release binary (macOS arm64, stripped, `cargo build --release -p
ha-server`):

| | bytes |
|---|---|
| main (064778f) | 9,122,224 |
| branch | 9,238,176 (+115,952) |

The growth is the six views, the flow manager, the set-up's registry rows
and stopping an entry. A first version grew 297,840 bytes:
`ha_integrations::start` had become generic over its registry argument, so
it was compiled into the binary crate and took a third copy of the HTTPS
client's futures with it (hyper's `send_request` alone went from 36,568 to
54,068 bytes). Found by comparing symbol sizes of two `--profile profiling`
builds; `start` now takes a plain `ha_registry::Lookup`. Two checkouts must
not share one `CARGO_TARGET_DIR` for such a comparison: cargo names a
workspace member's artifacts the same in both and can reuse the other
tree's.

### MQTT: sensors and binary sensors from discovery, 2026-11-28

The `mqtt` integration (part of #92): a hand-rolled MQTT 3.1/3.1.1/5
client over TCP, discovery of `sensor` and `binary_sensor`, and
`mqtt.publish`. No new crate in the dependency tree (`smol_str`, already
in it, is now also a dependency of `ha-integrations`). An install without
an `mqtt` entry runs none of it: no task, socket or timer.

Release binary (macOS arm64, stripped, `cargo build --release -p
ha-server`):

| | bytes |
|---|---|
| main (9c9116c) | 10,960,832 |
| branch, without `mqtt`'s translations | 11,276,400 (+315,568) |
| branch | 11,458,192 (+497,360) |

Under the 512 KiB of [rule 10](../PERF.md#rules), so it stays a module of
`ha-integrations`. Of the growth, 165,120 bytes are `mqtt`'s translations
and icons, generated from HA's wheel as every integration's are; 118,213
bytes of their source are the strings of HA's MQTT device subentry flow
(`config_subentries`), which `hars` doesn't have. The code is the rest
(325 KiB): the client, discovery, the entities, and the compiled-in
abbreviation, device-class and unit tables (`mqtt/tables.rs`).

While connected and idle the entry's task sleeps until its keepalive
(a `PINGREQ` after 60 s with nothing sent or received; paho sends one
every 60 s and ticks every second to check). The Linux harness could not
be run: this machine's Docker VM has 972 MiB, and the release build in it
was killed (out of memory) compiling `ha-integrations`. Indicative numbers
from macOS instead, measured by hand (15 s warm-up, then a quiet minute,
`ps` and `top`; a mosquitto 2.0.20 container holding six retained
Zigbee2MQTT sensor configs and their state):

| | RSS | CPU time over the minute | context switches over the minute |
|---|---|---|---|
| main (the entry isn't run) | 8.3 MiB | 0 (10 ms resolution) | 0 |
| branch (connected, 6 entities) | 7.5 MiB | 0 (10 ms resolution) | 8 |

A message is dispatched to its entities with their value templates
rendered together on one render thread (HA renders on its event loop):
2,000 Zigbee2MQTT messages, each for six templated sensors, took 61.6 µs a
message end to end (release build, in-memory broker, two worker threads).

### The `humidifier` component, 2026-12-07

One entity component: it holds the `humidifier.*` services and the
(de)humidifiers platforms add, and is made by the first platform that asks
for it. Nothing of it runs on an install with no humidifier: no timer, no
task, no socket. (This was PR #87's four components; main gained its own
`fan`, `number` and `select` in #118, so only `humidifier` is new.)

Release binary (macOS aarch64, `cargo build --release --locked -p
ha-server`, each tree with its own target directory; the Docker VM here
has too little memory for a Linux release build): main (4d2ad2b)
11,458,192 bytes, branch (ac5783c) 11,491,232 (+33,040): the component and
its translation, icon and manifest rows.

### `tuya`, 2026-11-22

Nothing of it runs on an install with no Tuya entry: no timer, no task,
no socket. A Tuya entry runs one task: its set-up
(the cloud's device list, each device's specification, push format and
report types), then one MQTT connection to Tuya's broker, renewed with
fresh credentials a minute before they run out (two hours), and a ping
once per 60 s keepalive, as paho does. The TLS settings for that
connection are built once per process (`ha_http::stream`). State comes
pushed; nothing is polled.

Release binary (macOS aarch64, `cargo build --release --locked -p
ha-server`, each tree with its own target directory, re-measured on
2026-12-07 after merging main): main (4d2ad2b) 11,458,192 bytes; with the
`humidifier` component (the entry above) 11,491,232; with `tuya` too
(1f3ff39) 11,723,008 (+231,776 for `tuya`): the integration, its MQTT
client, the TLS stream helper (`ha_http::stream`), `md-5` (Tuya's request
key is an MD5 hash; AES-GCM and HMAC use `ring` and `hmac`, already
linked) and `tuya`'s translation and manifest rows.

The idle runs below are from 2026-11-22, on the branch before main was
merged in (Linux aarch64); the Docker VM here now has too little memory
for a Linux release build. Since then a push writes only the entities
whose datapoints it reported, as HA does, so a push does less work.

`scripts/perf-docker.sh` (Linux, `PERF_GATE=1`), on a throwaway config
whose one entry is a Tuya entry pointed at `scripts/vectors/tuya.py
--serve host.docker.internal 18080 18883` (a fake cloud and a broker
that never publishes, on the host):

| | binary | start→/api/ | idle RSS | idle PSS | idle CPU | wakeups/s | threads | run |
|---|---|---|---|---|---|---|---|---|
| main, the same config (the entry is not run) | 10.52 MiB | 3 ms | 10.1 MiB | 9.1 MiB | 0.000 % | 0.00 | 20 | 15 s warm-up, 60 s quiet |
| branch, a fresh install | 10.84 MiB | 10 ms | 11.9 MiB | 10.9 MiB | 0.000 % | 0.00 | 20 | 15 s warm-up, 60 s quiet |
| branch, the Tuya entry running | 10.84 MiB | 3 ms | 7.8 MiB | 6.8 MiB | 0.000 % | 0.07 | 20 | 15 s warm-up, 120 s quiet |

The wake-ups are the keepalive: a ping and its answer each minute. RSS
moved by several MiB between runs of the same binary here (an earlier run
of the branch with the entry, pinging every 30 s, read 13.2 MiB), so these
three runs don't show what the entry costs in memory to better than that.
