// /loop and /spec <request> e2e: a real daemon, the scripted LLM, a real git project.
// node loop-drive.mjs   (after up.sh)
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
const HELLO = path.join(PROJ, 'hello.py');
const ORIGINAL = 'def hello():\n    return "hi"\n\nprint(hello())\n';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log(new Date().toISOString().slice(11, 23), ...a);
const d = new Date();
const yymmdd = `${String(d.getFullYear()).slice(2)}${String(d.getMonth() + 1).padStart(2, '0')}${String(d.getDate()).padStart(2, '0')}`;

async function api(p, init) {
  const r = await fetch(`${UI}${p}`, init);
  const t = await r.text();
  try { return { status: r.status, body: JSON.parse(t) }; } catch { return { status: r.status, body: t }; }
}
const post = (p, body) => api(p, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });

const replies = [];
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
const clearSteps = () => { for (const f of fs.readdirSync(MOCK)) if (f.startsWith('spec-steps-')) fs.unlinkSync(path.join(MOCK, f)); };
const lensAnswers = (o) => fs.writeFileSync(`${MOCK}/lens-answers.json`, JSON.stringify(o));
const lensCalls = () => mockReqs().filter((r) => r.lens).length;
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
const check = (name, ok, detail = '') => { (ok ? pass++ : fail++); log(ok ? 'PASS' : 'FAIL', name, ok ? '' : String(detail).slice(0, 900)); };
const mk = async (name) => {
  const c = await post('/api/code/sessions', { name, workspace: PROJ });
  const id = c.body.id ?? c.body.jid ?? c.body.session_id;
  if (!id) throw new Error(`no session id: ${JSON.stringify(c.body)}`);
  return id;
};
const show = (got) => got.map((t) => t.replace(/\n/g, ' ⏎ ').slice(0, 200)).join('\n  ');

// L1: two rounds — the first leaves work, the second finishes it
clearSteps();
stepsFile('LOOP_1', 'LOOP-1', [
  { t: 'Edit', a: { file_path: HELLO, old_string: 'def hello():\n    return "hi"', new_string: 'def hello(name="world"):\n    return f"hi {name}"' } },
  { t: '@text', a: { text: 'Added the name parameter.\nLeft: print a greeting for Sen.\nLOOP: CONTINUE' } },
]);
stepsFile('LOOP_2', 'LOOP-2', [
  { t: 'Edit', a: { file_path: HELLO, old_string: 'print(hello())', new_string: 'print(hello("Sen"))' } },
  { t: 'Bash', a: { command: 'python3 hello.py', description: 'Run the script' } },
  { t: '@text', a: { text: 'hello greets by name; python3 hello.py prints hi Sen.\nLOOP: DONE' } },
]);
const A = await mk('loop-a');
let start = repliesOf(A).length;
send(A, '/loop make hello greet by name and print a greeting for Sen');
let done = await until('L1 end', () => repliesOf(A).slice(start).some((t) => t.includes('/loop finished')), 120000);
let got = repliesOf(A).slice(start);
log(`L1 replies:\n  ${show(got)}`);
check('L1 the loop ended on its own', done, got);
check('L1 the daemon announced round 2', got.some((t) => t.includes('🔁 /loop — round 2')), got);
check('L1 end note counts 2 rounds', got.some((t) => t.includes('/loop finished after 2 round(s)')), got);
check('L1 both rounds changed the code', hello().includes('def hello(name="world")') && hello().includes('print(hello("Sen"))'), hello());
check('L1 rounds ran in order', JSON.stringify([...new Set(mockReqs().map((r) => r.tag).filter((t) => t?.startsWith('LOOP')))]) === '["LOOP-1","LOOP-2"]', mockReqs().map((r) => r.tag));
const round1 = fs.readdirSync(`${MOCK}/bodies`).map((f) => fs.readFileSync(`${MOCK}/bodies/${f}`, 'utf8')).find((b) => b.includes('[Loop — ROUND 1]'));
check('L1 the round tells the agent never to ask and how to end', !!round1 && round1.includes('Never ask the person anything') && round1.includes('LOOP: DONE'), round1?.slice(0, 300));
fs.writeFileSync(HELLO, ORIGINAL);

// L2: no round limit in the core — twelve rounds, then done
clearSteps();
for (let i = 1; i < 12; i++) stepsFile(`LOOP_${i}`, `LOOP-${i}`, [{ t: '@text', a: { text: `Round ${i}: still working.\nLOOP: CONTINUE` } }]);
stepsFile('LOOP_12', 'LOOP-12', [{ t: '@text', a: { text: 'All done.\nLOOP: DONE' } }]);
const B = await mk('loop-b');
start = repliesOf(B).length;
send(B, '/loop keep going until round twelve');
done = await until('L2 end', () => repliesOf(B).slice(start).some((t) => t.includes('/loop finished')), 180000);
got = repliesOf(B).slice(start);
check('L2 twelve rounds, no limit', done && got.some((t) => t.includes('/loop finished after 12 round(s)')), show(got));

// L3: Stop ends a loop that never says done (unscripted rounds answer with no marker)
clearSteps();
const C = await mk('loop-c');
start = repliesOf(C).length;
send(C, '/loop never finishes');
await until('L3 round 3', () => repliesOf(C).slice(start).some((t) => t.includes('🔁 /loop — round 3')), 60000);
ws.send(JSON.stringify({ type: 'agent:control', groupJid: C, action: 'stop' }));
await sleep(6000);
const afterStop = repliesOf(C).length;
await sleep(6000);
got = repliesOf(C).slice(start);
check('L3 rounds ran before the stop', got.some((t) => t.includes('🔁 /loop — round 3')), show(got));
check('L3 no round after Stop', repliesOf(C).length === afterStop && !got.some((t) => t.includes('/loop finished')), show(got));
// The chat takes ordinary messages again.
stepsFile('LOOP_1', 'LOOP-AFTER', [{ t: '@text', a: { text: 'One round.\nLOOP: DONE' } }]);
start = repliesOf(C).length;
send(C, '/loop one more');
done = await until('L3 next loop', () => repliesOf(C).slice(start).some((t) => t.includes('/loop finished after 1 round(s)')), 60000);
check('L3 a new loop runs after the stop', done, show(repliesOf(C).slice(start)));

// L4: /loop works with the spec flow off
await post('/api/agent-behavior', { specFlow: 'off' });
const D = await mk('loop-d');
start = repliesOf(D).length;
send(D, '/loop one round with the flow off');
done = await until('L4 end', () => repliesOf(D).slice(start).some((t) => t.includes('/loop finished after 1 round(s)')), 60000);
check('L4 flow off: the loop still runs', done, show(repliesOf(D).slice(start)));
await post('/api/agent-behavior', { specFlow: 'on' });

// L5: a folder an open, unapproved spec holds is refused at the gateway
const held = `docs/designs/${yymmdd}-held.md`;
fs.mkdirSync(path.join(PROJ, 'docs/designs'), { recursive: true });
fs.writeFileSync(path.join(PROJ, held), '# Held\n## Goals\n* g\n');
const E = await mk('loop-e');
start = repliesOf(E).length;
send(E, `/spec use ${held}`);
await until('L5 use', () => repliesOf(E).slice(start).some((t) => t.includes('is now the open spec')), 15000);
start = repliesOf(E).length;
send(E, '/loop change hello');
await until('L5 reply', () => repliesOf(E).length > start, 15000);
got = repliesOf(E).slice(start);
check('L5 held folder: /loop refused and says why', got.some((t) => t.includes('is open and not approved') && t.includes('/loop again')), show(got));
start = repliesOf(E).length;
send(E, '/spec done');
await until('L5 done', () => repliesOf(E).slice(start).some((t) => t.startsWith('Closed')), 15000);
fs.unlinkSync(path.join(PROJ, held));

// S1: /spec <request> writes, reviews, fixes and stops before the approval
clearSteps();
const SPEC = `docs/designs/${yymmdd}-add-greeting-feature.md`;
const SPEC_ABS = path.join(PROJ, SPEC);
const FULL = `# Add greeting feature\n*   **Status:** Draft\n*   **Date:** 2026-11-03\n## Overview\nGreet by name.\n## The Problem\nhello() ignores the name.\n## Goals\n* hello(name) greets the name.\n## Non-Goals\n* i18n\n## Open Questions\n- None\n## Critical User Journeys\n* Given a name, when hello runs, then it greets it.\n## Technical Plan\nA default parameter.\n## Alternatives Considered\n* A new function: more code. Decided: a default parameter.\n## Risks\n* None worth a mitigation.\n## Detailed Implementation Plan\n### Target Files\n#### 1. \`hello.py\` (Modify)\n* add name="world"\n### Tasks\n- [ ] T1 add the name parameter in hello.py\n### Verification Plan\n* \`python3 hello.py\`\n## Review Log\n`;
stepsFile('COOK_SPEC', 'SPEC-WRITE', [{ t: 'Write', a: { file_path: SPEC_ABS, content: FULL } }, { t: '@text', a: { text: 'Spec written.' } }]);
stepsFile('COOK_FIX', 'SPEC-FIX', [
  { t: 'Edit', a: { file_path: SPEC_ABS, old_string: '* hello(name) greets the name.', new_string: '* hello(name) returns "hi <name>"; hello() still returns "hi world".' } },
  { t: '@text', a: { text: 'Fixed the vague goal.' } },
]);
stepsFile('COOK_BUILD', 'SPEC-BUILD-NEVER', [{ t: '@text', a: { text: 'should not run' } }]);
lensAnswers({ rounds: [{ hieu: 'BLOCKER: ## Goals :: the goal does not say what hello() returns :: give the exact return value' }, {}] });
await sleep(1500);
const F = await mk('spec-f');
start = repliesOf(F).length;
const lensBefore = lensCalls();
send(F, '/spec add greeting feature');
done = await until('S1 end', () => repliesOf(F).slice(start).some((t) => t.includes('/spec ready')), 180000);
got = repliesOf(F).slice(start);
log(`S1 replies:\n  ${show(got)}`);
check('S1 /spec ended ready for the person', done, got);
check('S1 review notes', got.some((t) => t.includes('📝 /spec — review 1/3: 1 blocker')) && got.some((t) => t.includes('review 2/3: 0 blocker')), got);
check('S1 two reviews ran (8 lens calls)', lensCalls() - lensBefore === 8, lensCalls() - lensBefore);
check('S1 not approved', !state()?.specs?.[SPEC]?.approval, JSON.stringify(state()?.specs?.[SPEC]));
check('S1 no build turn, code untouched', !mockReqs().some((r) => r.tag === 'SPEC-BUILD-NEVER') && hello() === ORIGINAL, hello());
check('S1 the spec was fixed', fs.readFileSync(SPEC_ABS, 'utf8').includes('hi world'), '');

// S2: /cook alone takes the reviewed spec straight to code, with no new review
stepsFile('COOK_BUILD', 'SPEC-BUILD', [
  { t: 'Read', a: { file_path: SPEC_ABS } },
  { t: 'Edit', a: { file_path: HELLO, old_string: 'def hello():\n    return "hi"', new_string: 'def hello(name="world"):\n    return f"hi {name}"' } },
  { t: 'Edit', a: { file_path: SPEC_ABS, old_string: '- [ ] T1', new_string: '- [x] T1' } },
  { t: '@text', a: { text: 'Built.' } },
]);
start = repliesOf(F).length;
const lensBefore2 = lensCalls();
send(F, '/cook');
done = await until('S2 end', () => repliesOf(F).slice(start).some((t) => t.includes('/cook finished')), 120000);
got = repliesOf(F).slice(start);
log(`S2 replies:\n  ${show(got)}`);
check('S2 /cook after /spec built it', done && hello().includes('def hello(name="world")'), show(got));
check('S2 no second review of an unchanged reviewed spec', lensCalls() === lensBefore2, lensCalls() - lensBefore2);
check('S2 approval via cook, not forced', state()?.specs?.[SPEC]?.approval?.via === 'cook' && state()?.specs?.[SPEC]?.approval?.forced === false, JSON.stringify(state()?.specs?.[SPEC]?.approval));

log(`\n${pass} passed, ${fail} failed`);
fs.writeFileSync(path.join(HERE, 'loop-result.json'), JSON.stringify({ pass, fail }, null, 1));
ws.close();
process.exit(fail ? 1 : 0);
