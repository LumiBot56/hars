// The WebSocket API the frontend uses (`/api/websocket`): authenticate,
// send each message in order (ids are added), wait for its `result`, then
// optionally print events for a while. One JSON line per frame received.
//
//   node ws.mjs [--listen SECONDS] [--save NAME] MSG_JSON...
//
// Reads HARS_URL, HARS_TOKEN, HARS_EVIDENCE. Exit 1 when a result is not
// `success`, or the connection or auth fails. Needs Node >= 22 (global
// WebSocket).
import { writeFileSync } from "node:fs";

const args = process.argv.slice(2);
let listen = 0, save = null;
const msgs = [];
for (let i = 0; i < args.length; i++) {
  if (args[i] === "--listen") listen = Number(args[++i]);
  else if (args[i] === "--save") save = args[++i];
  else msgs.push(JSON.parse(args[i]));
}
const url = process.env.HARS_URL.replace(/^http/, "ws") + "/api/websocket";
const lines = [];
const out = (dir, obj) => {
  const line = `${dir} ${JSON.stringify(obj)}`;
  lines.push(line);
  console.log(line);
};
const finish = (code) => {
  if (save && process.env.HARS_EVIDENCE !== "/dev/null") {
    const path = `${process.env.HARS_EVIDENCE}/${save}.jsonl`;
    writeFileSync(path, lines.join("\n") + "\n");
    console.error(`saved ${path}`);
  }
  process.exit(code);
};
const timeout = Number(process.env.HARS_WS_TIMEOUT_MS || 30000);
setTimeout(() => { console.error("timed out"); finish(1); }, timeout + listen * 1000).unref();

const ws = new WebSocket(url);
let id = 0, failed = false;
const pending = new Map();
ws.onerror = (e) => { console.error(`websocket error: ${e.message ?? e}`); finish(1); };
ws.onmessage = async (ev) => {
  for (const m of [].concat(JSON.parse(ev.data))) {
    if (m.type === "auth_required") {
      ws.send(JSON.stringify({ type: "auth", access_token: process.env.HARS_TOKEN }));
    } else if (m.type === "auth_invalid") {
      console.error(`auth_invalid: ${m.message}`); finish(1);
    } else if (m.type === "auth_ok") {
      run();
    } else {
      out("<", m);
      const p = pending.get(m.id);
      if (p && (m.type === "result" || m.type === "pong")) {
        pending.delete(m.id);
        if (m.type === "result" && !m.success) failed = true;
        p();
      }
    }
  }
};
async function run() {
  for (const msg of msgs) {
    const m = { id: ++id, ...msg };
    await new Promise((resolve) => { pending.set(m.id, resolve); out(">", m); ws.send(JSON.stringify(m)); });
  }
  if (listen > 0) await new Promise((r) => setTimeout(r, listen * 1000));
  ws.close();
  finish(failed ? 1 : 0);
}
