// /cook e2e: a real daemon, the scripted LLM, a real git project. One message from the person must
// write the spec, review it (a blocker first), fix it, review it clean, approve it and build it.
// node cook-drive.mjs   (after up.sh)
import fs from 'node:fs';
import path from 'node:path';

const HERE = path.dirname(new URL(import.meta.url).pathname);
const S = path.join(HERE, 'run');
const UI = 'http://127.0.0.1:48798';
const WSURL = 'ws://127.0.0.1:48799';
for (const u of [UI, WSURL]) if (/:(18788|18789)\b/.test(u)) throw new Error('refusing the real daemon ports');
const PROJ = fs.realpathSync(path.join(S, 'proj'));
const MOCK = path.join(S, 'mock');
const STORE = path.join(S, 'home/.senclaw/specs');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log(new Date().toISOString().slice(11, 23), ...a);
const d = new Date();
const yymmdd = `${String(d.getFullYear()).slice(2)}${String(d.getMonth() + 1).padStart(2, '0')}${String(d.getDate()).padStart(2, '0')}`;
const SPEC = `docs/designs/${yymmdd}-add-greeting-feature.md`;
const SPEC_ABS = path.join(PROJ, SPEC);
const HELLO = path.join(PROJ, 'hello.py');

async function api(p, init) {
  const r = await fetch(`${UI}${p}`, init);
  const t = await r.text();
  try { return { status: r.status, body: JSON.parse(t) }; } catch { return { status: r.status, body: t }; }
}
const post = (p, body) => api(p, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });

const replies = []; // [jid, text]
const ws = new WebSocket(WSURL);
await new Promise((res, rej) => { ws.onopen = () => { ws.send(JSON.stringify({ type: 'connect' })); setTimeout(res, 800); }; ws.onerror = () => rej(new Error('no ws')); });
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.type === 'permission:request') ws.send(JSON.stringify({ type: 'permission:response', requestId: m.requestId, optionKey: 'allow_once' }));
  const jid = m.groupJid ?? m.jid ?? m.chatJid;
  if (m.type === 'agent:reply' && jid) replies.push([jid, m.text ?? m.content ?? '']);
};
const send = (jid, text) => ws.send(JSON.stringify({ type: 'message', groupJid: jid, text }));
async function until(what, ok, timeoutMs) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) { if (ok()) return true; await sleep(250); }
  log('timed out waiting for', what);
  return false;
}
const repliesOf = (jid) => replies.filter(([j]) => j === jid).map(([, t]) => t);
const mockReqs = () => (fs.existsSync(`${MOCK}/requests.jsonl`) ? fs.readFileSync(`${MOCK}/requests.jsonl`, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l)) : []);
const stepsFile = (kind, tag, list) => fs.writeFileSync(`${MOCK}/spec-steps-${kind}.json`, JSON.stringify({ tag, steps: list }));
const lensAnswers = (o) => fs.writeFileSync(`${MOCK}/lens-answers.json`, JSON.stringify(o));
const state = () => {
  if (!fs.existsSync(STORE)) return null;
  for (const k of fs.readdirSync(STORE)) {
    const f = path.join(STORE, k, 'state.json');
    if (fs.existsSync(f)) return JSON.parse(fs.readFileSync(f, 'utf8'));
  }
  return null;
};
const hello = () => fs.readFileSync(HELLO, 'utf8');

let pass = 0, fail = 0;
const check = (name, ok, detail = '') => { (ok ? pass++ : fail++); log(ok ? 'PASS' : 'FAIL', name, ok ? '' : String(detail).slice(0, 800)); };

const FULL = `# Add greeting feature\n*   **Status:** Draft\n*   **Date:** 2026-11-03\n## Overview\nGreet by name.\n## The Problem\nhello() ignores the name.\n## Goals\n* hello(name) greets the name.\n## Non-Goals\n* i18n\n## Open Questions\n- None\n## Critical User Journeys\n* Given a name, when hello runs, then it greets it.\n## Technical Plan\nA default parameter.\n## Alternatives Considered\n* A new function: more code. Decided: a default parameter.\n## Risks\n* None worth a mitigation.\n## Detailed Implementation Plan\n### Target Files\n#### 1. \`hello.py\` (Modify)\n* add name="world"\n### Tasks\n- [ ] T1 add the name parameter in hello.py\n### Verification Plan\n* \`python3 hello.py\`\n## Review Log\n`;

const mk = async (name) => {
  const c = await post('/api/code/sessions', { name, workspace: PROJ });
  const id = c.body.id ?? c.body.jid ?? c.body.session_id;
  if (!id) throw new Error(`no session id: ${JSON.stringify(c.body)}`);
  return id;
};

// K0: the default no longer holds anything until a spec is started
const beh = await api('/api/agent-behavior');
check('K0 default specFlow is on', beh.body.specFlow === 'on', JSON.stringify(beh.body));
const A = await mk('cook-a');
log('session A', A);
send(A, `run script K1 §§STEPS${JSON.stringify({ tag: 'K1', steps: [{ t: 'Edit', a: { file_path: HELLO, old_string: 'return "hi"', new_string: 'return "hi"  # K1' } }] })}§§`);
await until('K1 edit', () => hello().includes('K1'), 60000);
check('K1 with no spec a code session edits freely', hello().includes('K1'), hello());
fs.writeFileSync(HELLO, 'def hello():\n    return "hi"\n\nprint(hello())\n');
await sleep(1500);

// K2: /cook with the flow off is answered by the gateway
await post('/api/agent-behavior', { specFlow: 'off' });
const before = repliesOf(A).length;
send(A, '/cook add greeting feature');
await until('K2 reply', () => repliesOf(A).length > before, 15000);
check('K2 flow off: /cook says the flow is off', repliesOf(A).slice(before).some((t) => t.includes('Spec flow is off')), repliesOf(A).slice(before));
await post('/api/agent-behavior', { specFlow: 'on' });

// K3: the whole run from one message
stepsFile('COOK_SPEC', 'COOK-SPEC', [{ t: 'Write', a: { file_path: SPEC_ABS, content: FULL } }, { t: '@text', a: { text: 'Spec written.' } }]);
stepsFile('COOK_FIX', 'COOK-FIX', [
  { t: 'Edit', a: { file_path: SPEC_ABS, old_string: '* hello(name) greets the name.', new_string: '* hello(name) returns "hi <name>"; hello() still returns "hi world".' } },
  { t: '@text', a: { text: 'Fixed the vague goal.' } },
]);
stepsFile('COOK_BUILD', 'COOK-BUILD', [
  { t: 'Read', a: { file_path: SPEC_ABS } },
  { t: 'Edit', a: { file_path: HELLO, old_string: 'def hello():\n    return "hi"', new_string: 'def hello(name="world"):\n    return f"hi {name}"' } },
  { t: 'Edit', a: { file_path: SPEC_ABS, old_string: '- [ ] T1', new_string: '- [x] T1' } },
  { t: 'Bash', a: { command: 'python3 hello.py', description: 'Run the script' } },
  { t: '@text', a: { text: 'Built: hello(name) greets by name; python3 hello.py prints hi world.' } },
]);
lensAnswers({ rounds: [{ hieu: 'BLOCKER: ## Goals :: the goal does not say what hello() returns :: give the exact return value' }, {}] });
await sleep(3000);
const start = repliesOf(A).length;
const t0 = Date.now();
send(A, '/cook add greeting feature');
// The first review finds a blocker, the second (after the fix turn) none.
const finished = await until('the run to finish', () => repliesOf(A).slice(start).some((t) => t.includes('/cook finished')), 300000);
const got = repliesOf(A).slice(start);
log(`run took ${((Date.now() - t0) / 1000).toFixed(1)} s; replies:\n  ${got.map((t) => t.replace(/\n/g, ' ⏎ ').slice(0, 220)).join('\n  ')}`);
check('K3 the run finished', finished, got);
const order = [...new Set(mockReqs().filter((r) => r.tag && !r.extraction && !r.lens).map((r) => r.tag))];
check('K3 turns ran in order spec → fix → build', JSON.stringify(order.filter((t) => t.startsWith('COOK'))) === JSON.stringify(['COOK-SPEC', 'COOK-FIX', 'COOK-BUILD']), order);
check('K3 8 lens calls (two reviews)', mockReqs().filter((r) => r.lens).length === 8, mockReqs().filter((r) => r.lens).length);
check('K3 review notes from the daemon', got.some((t) => t.includes('review 1/3: 1 blocker')) && got.some((t) => t.includes('review 2/3: 0 blocker')), got);
check('K3 approval note', got.some((t) => t.includes('Approved — building now.')), got);
const st = state();
const entry = st?.specs?.[SPEC];
check('K3 approval recorded via cook, not forced', entry?.approval?.via === 'cook' && entry?.approval?.forced === false, JSON.stringify(entry?.approval));
check('K3 the code was built', hello().includes('def hello(name="world")'), hello());
check('K3 the task is ticked', fs.readFileSync(SPEC_ABS, 'utf8').includes('- [x] T1'), fs.readFileSync(SPEC_ABS, 'utf8').slice(-400));
check('K3 the end note counts the ticked task', got.some((t) => t.includes('tasks ticked 1/1')), got);
const specTurn = mockReqs().find((r) => r.tag === 'COOK-SPEC');
check('K3 the spec turn tells the agent not to ask', fs.readdirSync(`${MOCK}/bodies`).some((f) => fs.readFileSync(`${MOCK}/bodies/${f}`, 'utf8').includes('Never ask the person anything')), specTurn?.lastText);
check('K3 no gate refusal reached the person', !got.some((t) => t.includes('Blocked by the spec flow')), got);
check('K3 notes and warnings follow the English request', !got.some((t) => /Chưa|Đã duyệt|xong/.test(t)), got);

log(`\n${pass} passed, ${fail} failed`);
fs.writeFileSync(path.join(HERE, 'cook-result.json'), JSON.stringify({ pass, fail, replies: got, order }, null, 1));
ws.close();
process.exit(fail ? 1 : 0);
