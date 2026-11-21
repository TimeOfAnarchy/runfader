const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { execFile, spawn } = require('node:child_process');
const { once } = require('node:events');
const { promisify } = require('node:util');

const execute = promisify(execFile);
const exe = process.env.RUNFADER_TEST_BINARY ||
  path.resolve('target/release/runfader' + (process.platform === 'win32' ? '.exe' : ''));
const supported = ['win32', 'linux'].includes(process.platform);
const pause = (ms) => new Promise((done) => setTimeout(done, ms));

async function fixture(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'Runfader endpoints '));
  const env = { ...process.env, RUNFADER_STATE_DIR: path.join(root, 'state') };
  const call = async (...args) => JSON.parse((await execute(
    exe,
    ['--project', root, '--json', ...args],
    { env, windowsHide: true },
  )).stdout);
  t.after(async () => {
    for (const run of await call('ps')) {
      if (['starting', 'running', 'stopping'].includes(run.status)) {
        await call('stop', run.id, '--force');
      }
    }
    await fs.rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 100 });
  });
  async function tool(name, arguments_) {
    const proc = spawn(exe, ['--project', root, 'mcp'], { env, windowsHide: true });
    const output = [];
    proc.stdout.setEncoding('utf8').on('data', (text) => output.push(text));
    proc.stdin.end([
      { id: 1, method: 'initialize', params: {} },
      { id: 2, method: 'tools/call', params: { name, arguments: arguments_ } },
    ].map((request) => JSON.stringify({ jsonrpc: '2.0', ...request })).join('\n') + '\n');
    assert.equal((await once(proc, 'close'))[0], 0);
    const reply = output.join('').trim().split('\n').map(JSON.parse).find((r) => r.id === 2);
    assert.equal(reply.result.isError, false, reply.result.content[0].text);
    return JSON.parse(reply.result.content[0].text);
  }
  return { root, call, tool, ps: (args) => tool('ps', args) };
}

async function readyLog(call, id, marker) {
  const end = Date.now() + 5000;
  do {
    const { text } = await call('logs', id);
    const line = text.split(/\r?\n/).find((line) => line.startsWith(marker));
    if (line) return JSON.parse(line.slice(marker.length));
    await pause(40);
  } while (Date.now() < end);
  throw new Error('Timed out waiting for listener log');
}

test('ps distinguishes managed IPv4 and IPv6 listeners from observed log URLs', {
  skip: !supported,
  timeout: 15000,
}, async (t) => {
  const { root, call, ps, tool } = await fixture(t);
  const outside = net.createServer().listen(0, '127.0.0.1');
  t.after(() => outside.close());
  await once(outside, 'listening');
  const other = outside.address().port;
  await fs.writeFile(path.join(root, 'launcher.cjs'), `
    const { once } = require('node:events');
    const parent = require('node:net').createServer().listen(0, '127.0.0.1');
    once(parent, 'listening').then(() => {
      console.log('parent=' + JSON.stringify(parent.address().port));
      require('node:child_process').spawn(process.execPath, ['listener.cjs'], { stdio: 'inherit' });
    });
  `);
  await fs.writeFile(path.join(root, 'listener.cjs'), `
    const { once } = require('node:events');
    const net = require('node:net');
    async function listen(host, port) {
      const server = net.createServer().listen(port, host);
      await once(server, 'listening');
      return server.address().port;
    }
    (async () => {
      const v4 = await listen('127.0.0.1', 0);
      let v6;
      try {
        await listen('::1', v4);
        v6 = await listen('::1', 0);
      } catch (err) {
        if (!['EAFNOSUPPORT', 'EADDRNOTAVAIL'].includes(err.code)) throw err;
      }
      console.log('http://user:secret@localhost:' + v4 + '/hidden?token=secret#fragment');
      console.log('http://localhost:' + v4 + '/duplicate');
      if (v6) console.log('https://[::1]:' + v6);
      console.log('http://localhost:${other}/looks-live');
      console.log('http://localhost:${other}@example.test');
      console.log('http://elsewhere.test:8000');
      console.log('child=' + JSON.stringify({ pid: process.pid, v4, v6 }));
    })().catch((err) => { console.error(err); process.exit(1); });
  `);
  const run = await call('run', '--name', 'app', '--', process.execPath, 'launcher.cjs');
  const parent = await readyLog(call, run.id, 'parent=');
  const { pid, v4, v6 } = await readyLog(call, run.id, 'child=');
  assert.notEqual(pid, run.pid);
  const expectedPorts = [parent, v4, ...(v6 ? [v6] : [])].sort((a, b) => a - b);
  const expectedUrls = [
    'http://localhost:' + v4,
    ...(v6 ? ['https://[::1]:' + v6] : []),
    'http://localhost:' + other,
  ];
  if (!v6) t.diagnostic('IPv6 loopback unavailable');
  const waitPort = (port) => tool('wait_for', { target: run.id, port, timeout: 0 });
  assert.equal((await waitPort(v4)).outcome, 'matched');
  assert.equal((await waitPort(other)).outcome, 'timeout');
  const [cli] = await call('ps');
  const [mcp] = await ps({ active_only: true });
  for (const row of [cli, await call('ps', 'app'), mcp, await ps({ target: run.id, detail: true })]) {
    assert.equal(row.id, run.id);
    assert.deepEqual(row.ports, expectedPorts);
    assert.deepEqual(row.urls, expectedUrls);
  }

  const directory = path.join(await call('location'), run.id);
  // Simulate a live supervisor from an older release.
  await fs.unlink(path.join(directory, 'socket-scope.json'));
  const legacy = await call('ps', run.id);
  assert.deepEqual(legacy.ports, process.platform === 'win32' ? [parent] : expectedPorts);
  const statePath = path.join(directory, 'state.json');
  const state = await fs.readFile(statePath, 'utf8');
  try {
    await fs.writeFile(statePath, JSON.stringify({ ...JSON.parse(state), process_start: 0 }));
    assert.equal((await call('ps', run.id)).ports, undefined);
  } finally {
    await fs.writeFile(statePath, state);
  }

  await call('stop', run.id, '--force');
  const [ended] = await call('ps');
  assert.equal(ended.ports, undefined);
  assert.equal(ended.urls, undefined);
  assert.deepEqual((await ps({ target: run.id })).urls, expectedUrls);
});
