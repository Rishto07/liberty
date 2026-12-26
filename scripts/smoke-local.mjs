import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import http from 'node:http';
import net from 'node:net';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';

const reservation = net.createServer();
reservation.listen(0, '127.0.0.1');
await once(reservation, 'listening');
const port = reservation.address().port;
await new Promise((resolve, reject) => reservation.close(e => e ? reject(e) : resolve()));
const token = randomBytes(32).toString('hex');
const model = 'liberty/mock-v1';
const nexus = 'liberty/nexus-fixture-v1';
const binary = fileURLToPath(new URL(
  `../target/debug/liberty-gateway${process.platform === 'win32' ? '.exe' : ''}`, import.meta.url));
const child = spawn(binary, [], {
  windowsHide: true,
  env: { ...process.env, LIBERTY_LOCAL_TOKEN: token, LIBERTY_PORT: String(port) },
  stdio: ['ignore', 'pipe', 'pipe']
});
let childError;
child.on('error', e => { childError = e; });
child.stdout.resume();
child.stderr.resume();
const exited = new Promise(resolve => child.once('close', resolve));

function open(path, { method = 'GET', auth = true, body, headers = {} } = {}) {
  return new Promise((resolve, reject) => {
    const req = http.request({
      hostname: '127.0.0.1', port, path, method, agent: false,
      headers: { ...(auth ? { Authorization: `Bearer ${token}` } : {}),
        ...(body ? { 'Content-Type': 'application/json' } : {}), ...headers }
    }, res => resolve({ req, res }));
    req.on('error', reject);
    req.setTimeout(8000, () => req.destroy(new Error('HTTP smoke deadline exceeded')));
    req.end(body ? JSON.stringify(body) : undefined);
  });
}
async function result(path, options) {
  const { res } = await open(path, options);
  const chunks = [];
  for await (const chunk of res) chunks.push(chunk);
  const raw = Buffer.concat(chunks).toString('utf8');
  return { status: res.statusCode, headers: res.headers, raw,
    json: res.headers['content-type']?.includes('application/json') ? JSON.parse(raw) : null };
}
const chat = (text, stream, selected = model) => ({
  method: 'POST', body: { model: selected, messages: [{ role: 'user', content: text }], stream }
});
let passed = 0;
function pass(message) { console.log(`PASS ${++passed}: ${message}`); }
async function idle() {
  for (let i = 0; i < 50; i++) {
    const r = await result('/v1/liberty/status');
    if (r.json.active_turns === 0 && r.json.available_slots === 4) return;
    await sleep(50);
  }
  assert.fail('active turn was not cleaned up');
}

try {
  let ready = false;
  for (let i = 0; i < 80; i++) {
    if (childError) throw childError;
    if (child.exitCode !== null) throw new Error('gateway exited before readiness');
    try {
      const health = await result('/health', { auth: false });
      if (health.status === 200 && health.json.mode === 'deterministic_fixture') {
        ready = true; break;
      }
    } catch {}
    await sleep(50);
  }
  assert.ok(ready); pass('real loopback executable and health');
  assert.equal((await result('/v1/models', { auth: false })).status, 401);
  pass('missing local credential denied');
  assert.deepEqual((await result('/v1/models')).json.data.map(x => x.id), [model, nexus]);
  pass('enabled model catalog is fixture-only');
  const providers = (await result('/v1/liberty/providers')).json.providers;
  assert.equal(providers.length, 9);
  assert.equal(providers.filter(x => x.enabled).length, 2);
  assert.equal((await result('/v1/chat/completions', chat('hi', false, 'chatgpt-web'))).status, 403);
  pass('web provider denied, not simulated as live');
  assert.equal((await result('/health', { headers: { Host: 'foreign.example' } })).status, 403);
  assert.equal((await result('/v1/models', { headers: { Origin: 'https://example.test' } })).status, 403);
  pass('foreign host and browser origin denied');
  const normal = await result('/v1/chat/completions', chat('GENESIS smoke', false));
  assert.equal(normal.status, 200);
  assert.equal(normal.json.choices[0].message.content, '[LIBERTY deterministic mock] GENESIS smoke');
  assert.equal(normal.json.usage, null);
  pass('non-stream response and truthful usage');
  const streamed = await result('/v1/chat/completions', chat('streaming diagnostics', true));
  assert.match(streamed.headers['content-type'], /^text\/event-stream/);
  const frames = streamed.raw.split('\n').filter(x => x.startsWith('data: ')).map(x => x.slice(6));
  assert.equal(frames.filter(x => x === '[DONE]').length, 1);
  assert.equal(frames.at(-1), '[DONE]');
  const chunks = frames.slice(0, -1).map(JSON.parse);
  assert.equal(chunks[0].choices[0].delta.role, 'assistant');
  assert.ok(chunks.filter(x => x.choices[0].delta.content).length > 1);
  assert.equal(chunks.map(x => x.choices[0].delta.content ?? '').join(''),
    '[LIBERTY deterministic mock] streaming diagnostics');
  assert.equal(chunks.at(-1).choices[0].finish_reason, 'stop');
  pass('multi-chunk SSE and single terminal');
  const simultaneous = await Promise.all(['ALPHA', 'BETA'].map(text =>
    result('/v1/chat/completions', chat(text, false))));
  assert.ok(simultaneous[0].json.choices[0].message.content.endsWith('ALPHA'));
  assert.ok(simultaneous[1].json.choices[0].message.content.endsWith('BETA'));
  assert.notEqual(simultaneous[0].json.id, simultaneous[1].json.id);
  pass('concurrent requests remain isolated');
  const active = await open('/v1/chat/completions', chat('x'.repeat(4000), true));
  const id = active.res.headers['x-liberty-request-id'];
  assert.ok(id);
  const cancelled = await result(`/v1/liberty/turns/${id}/cancel`, { method: 'POST' });
  assert.equal(cancelled.status, 200);
  const cancellationChunks = [];
  for await (const chunk of active.res) cancellationChunks.push(chunk);
  const cancelledRaw = Buffer.concat(cancellationChunks).toString();
  assert.match(cancelledRaw, /turn_cancelled/);
  assert.ok(!cancelledRaw.includes('[DONE]'));
  await idle();
  pass('explicit streaming cancellation releases slot');
  const disconnected = await open('/v1/chat/completions', chat('z'.repeat(4000), true));
  assert.ok(disconnected.res.headers['x-liberty-request-id']);
  disconnected.res.destroy();
  await idle();
  pass('real client disconnect releases slot');
  console.log(`LIVE HTTP SMOKE: ${passed}/10 passed`);
} finally {
  if (child.exitCode === null && !childError) child.kill();
  await exited;
}
