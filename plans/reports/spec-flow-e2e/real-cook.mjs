// Real-model run of one spec-flow command (after up-lan.sh): one message from the person, then wait for the
// daemon's end note. node real-cook.mjs <out dir> <command…>   e.g. node real-cook.mjs real-cook /cook thêm hạn chót cho todo
import fs from 'node:fs';
import path from 'node:path';
import { execSync } from 'node:child_process';

const HERE = path.dirname(new URL(import.meta.url).pathname);
const S = path.join(HERE, 'lan');
const UI = 'http://127.0.0.1:48798';
const WSURL = 'ws://127.0.0.1:48799';
for (const u of [UI, WSURL]) if (/:(18788|18789)\b/.test(u)) throw new Error('refusing the real daemon ports');
const OUT = path.join(HERE, process.argv[2]);
const COMMAND = process.argv.slice(3).join(' ');
const TIMEOUT_MIN = Number(process.env.TIMEOUT_MIN ?? 60);
const PROJ = fs.realpathSync(path.join(S, 'proj'));
const STORE = path.join(S, 'home/.senclaw/specs');
fs.mkdirSync(OUT, { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const t0 = Date.now();
const log = (...a) => console.log(`+${((Date.now() - t0) / 1000).toFixed(0)}s`, ...a);
const post = async (p, body) => (await fetch(`${UI}${p}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })).json();

const replies = [];
const ws = new WebSocket(WSURL);
await new Promise((res, rej) => { ws.onopen = () => { ws.send(JSON.stringify({ type: 'connect' })); setTimeout(res, 800); }; ws.onerror = () => rej(new Error('no ws')); });
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.type === 'permission:request') ws.send(JSON.stringify({ type: 'permission:response', requestId: m.requestId, optionKey: 'allow_once' }));
  if (m.type === 'agent:reply') {
    const text = m.text ?? m.content ?? '';
    replies.push({ at: Math.round((Date.now() - t0) / 1000), text });
    log('reply:', text.replace(/\n/g, ' ⏎ ').slice(0, 300));
  }
};

const created = await post('/api/code/sessions', { name: 'real-run', workspace: PROJ });
const jid = created.id ?? created.jid ?? created.session_id;
log('session', jid, 'command:', COMMAND);
ws.send(JSON.stringify({ type: 'message', groupJid: jid, text: COMMAND }));

// The run is over when the daemon says so (🍳 / 🔁 end notes) or a gateway answer came and nothing else follows.
const END = /\/cook (xong|finished|dừng|stopped)|\/spec (xong|ready|dừng|stopped)|\/loop (xong|finished|dừng|stopped)|🍳 \/cook:|🍳 \/spec:/;
const end = Date.now() + TIMEOUT_MIN * 60000;
let finished = false;
while (Date.now() < end) {
  if (replies.some((r) => END.test(r.text))) { finished = true; break; }
  await sleep(2000);
}
await sleep(3000);
log(finished ? 'run ended' : `timed out after ${TIMEOUT_MIN} min`);

const sh = (c) => { try { return execSync(c, { cwd: PROJ, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }); } catch (e) { return `${e.stdout ?? ''}${e.stderr ?? ''}[exit ${e.status}]`; } };
let state = null;
if (fs.existsSync(STORE)) for (const k of fs.readdirSync(STORE)) { const f = path.join(STORE, k, 'state.json'); if (fs.existsSync(f)) state = JSON.parse(fs.readFileSync(f, 'utf8')); }
const spec = state?.active && fs.existsSync(path.join(PROJ, state.active)) ? fs.readFileSync(path.join(PROJ, state.active), 'utf8') : '';
fs.writeFileSync(path.join(OUT, 'spec.md'), spec);
fs.writeFileSync(path.join(OUT, 'code.diff'), sh('git add -A -N . && git diff -- . ":(exclude)docs"'));
const tests = sh('python3 -m unittest -q 2>&1');
const summary = {
  command: COMMAND, finished, seconds: Math.round((Date.now() - t0) / 1000),
  replies, state, tests: tests.slice(-1500),
  ticks: [(spec.match(/- \[x\]/g) ?? []).length, (spec.match(/- \[[ x]\]/g) ?? []).length],
};
fs.writeFileSync(path.join(OUT, 'summary.json'), JSON.stringify(summary, null, 1));
fs.copyFileSync(path.join(S, 'log/daemon.log'), path.join(OUT, 'daemon.log'));
log('tests:', tests.trim().split('\n').slice(-3).join(' | '));
ws.close();
process.exit(0);
