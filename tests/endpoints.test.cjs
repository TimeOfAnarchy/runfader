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
  const callIn = async (workspace, ...args) => JSON.parse((await execute(
    exe,
    ['--project', workspace, '--json', ...args],
    { env, windowsHide: true },
  )).stdout);
  const call = (...args) => callIn(root, ...args);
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
  return { root, call, callIn, tool, ps: (args) => tool('ps', args) };
}

async function listen(host = '127.0.0.1') {
  const server = net.createServer().listen(0, host);
  await once(server, 'listening');
  return server;
}
const close = (server) => new Promise(resolve => server.close(resolve));
const idle = [process.execPath, '-e', 'setInterval(()=>{}, 1000)'];

test('port declarations detect existing IPv4 and IPv6 listeners before spawning', async (t) => {
  const { call, tool } = await fixture(t);
  for (const host of ['127.0.0.1', '::1']) {
    let server;
    try { server = await listen(host); } catch (e) {
      if (host === '::1' && ['EAFNOSUPPORT', 'EADDRNOTAVAIL'].includes(e.code)) continue;
      throw e;
    }
    try {
      const port = server.address().port;
      await assert.rejects(tool('run', { argv: idle, ports: [port] }), new RegExp('TCP port ' + port));
    } finally { await close(server); }
  }
  for (const ports of [[0], [65536], [-1], ['3000'], [1.25], null]) {
    await assert.rejects(tool('run', { argv: idle, ports }), /invalid TCP ports/);
  }
  assert.deepEqual(await call('ps'), []);
});

test('one of two workspaces reserves a port before listening and releases it on exit', async (t) => {
  const { root, callIn } = await fixture(t);
  const other = path.join(root, 'other');
  await fs.mkdir(other);
  const workspaces = [root, other];
  const server = await listen();
  const port = server.address().port;
  await close(server);
  const launch = workspace => callIn(workspace, 'run', '--name', 'preview', '--port', String(port), '--', ...idle);
  try {
    const results = await Promise.allSettled(workspaces.map(launch));
    const index = results.findIndex(r => r.status === 'fulfilled');
    assert.equal(results.filter(r => r.status === 'fulfilled').length, 1);
    assert.match(results[1 - index].reason.message, new RegExp('TCP port ' + port));
    const run = results[index].value;
    const winner = (...args) => callIn(workspaces[index], ...args);
    const loser = workspaces[1 - index];
    const status = await winner('ps', run.id);
    assert.deepEqual(status.reserved_ports, [port]);
    assert.equal(status.ports, undefined);
    assert.equal((await launch(workspaces[index])).id, run.id);
    const next = await winner('restart', run.id);
    assert.deepEqual(next.reserved_ports, [port]);
    await assert.rejects(launch(loser), /reserved by/);
    await winner('stop', next.id, '--force');
    assert.deepEqual((await launch(loser)).reserved_ports, [port]);
  } finally {
    for (const run of await callIn(other, 'ps')) {
      if (['starting', 'running', 'stopping'].includes(run.status)) await callIn(other, 'stop', run.id, '--force');
    }
  }
});

test('catalog and groups check all declarations before starting dependencies', async (t) => {
  const { root, call, tool } = await fixture(t);
  const server = await listen();
  const port = server.address().port;
  const services = { dep: { argv: idle }, api: { argv: idle, ports: [port], depends_on: ['dep'] } };
  const save = () => fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services }));
  try {
    await save();
    await assert.rejects(tool('run_task', { name: 'api' }), /already has a listener|unavailable/);
    services.dep.ports = [port];
    await save();
    await assert.rejects(call('plan', 'api'), /declared by both/);
    assert.deepEqual(await call('ps'), []);
  } finally { await close(server); }
  delete services.dep.ports;
  services.api.argv = [process.execPath, '-e', "require('net').createServer().listen(" + port + ", '127.0.0.1')"];
  services.api.ready_tcp = port;
  await save();
  const { runs: [dep, api] } = await tool('run_task', { name: 'api', ports: [port, port] });
  assert.equal(dep.reserved_ports, undefined);
  assert.deepEqual(api.reserved_ports, [port]);
  assert.deepEqual((await tool('ps', { target: api.id })).ports, [port]);
  await assert.rejects(tool('run_task', { name: 'dep', ports: [port] }), /already running without a reservation/);
  assert.equal((await tool('up', { service: 'api' }))[1].id, api.id);
});

test('concurrent MCP sessions hold the entire port set through drain and release on failure', async (t) => {
  const { root, call, tool } = await fixture(t);
  const sockets = await Promise.all([listen(), listen()]);
  const [low, high] = sockets.map(s => s.address().port).sort((a, b) => a - b);
  await Promise.all(sockets.map(close));
  const request = name => tool('run', { name, argv: idle, ports: [high] });
  const competing = await Promise.allSettled([request('one'), request('two')]);
  assert.equal(competing.filter(r => r.status === 'fulfilled').length, 1);
  const winner = competing.find(r => r.status === 'fulfilled').value;
  assert.match(competing.find(r => r.status === 'rejected').reason.message, new RegExp(winner.id));
  await assert.rejects(tool('run', { argv: idle, ports: [low, high] }), /reserved by/);
  await fs.mkdir(path.join(root, '.vscode'));
  await fs.writeFile(path.join(root, '.vscode', 'tasks.json'), JSON.stringify({ tasks: [
    { label: 'smoke', type: 'process', command: process.execPath, args: ['-e', 'process.exit(0)'] },
  ] }));
  const { runs: [quick] } = await call('run-task', 'smoke', '--port', String(low));
  assert.equal((await call('wait', quick.id)).status, 'exited');
  await call('stop', winner.id, '--force');
  await assert.rejects(call('run', '--port', String(high), '--', 'runfader-nonexistent-test-executable'), /starting/);

  const service = { argv: idle, ports: [low, high], shutdown: { argv: [process.execPath, '-e', '0'], force_after_ms: 'never' } };
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services: { drain: service } }));
  const [run] = await call('up', 'drain');
  assert.deepEqual(run.reserved_ports, [low, high]);
  await call('stop', run.id, '--no-wait');
  assert.equal((await call('ps', run.id)).status, 'stopping');
  await assert.rejects(request('retry'), /reserved by drain/);
  await call('stop', run.id, '--force');
  assert.deepEqual((await tool('run', { argv: idle, ports: [high, low] })).reserved_ports, [low, high]);
});

test('an external listener appearing after launch cannot satisfy declared service readiness', {
  skip: !supported, timeout: 15000,
}, async (t) => {
  const { root, call } = await fixture(t);
  const probe = await listen();
  const port = probe.address().port;
  await close(probe);
  const argv = [process.execPath, '-e', `
    const fs = require('fs');
    fs.writeFileSync('started', '');
    const timer = setInterval(() => { if (fs.existsSync('finish')) clearInterval(timer) }, 20);
  `];
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services: {
    api: { argv, ports: [port], ready_tcp: port },
  } }));
  const outcome = call('up', 'api').then(() => 'ready', err => err.message);
  // A declared port must be verified before sending any probe to a server.
  let probes = 0;
  const external = net.createServer(socket => { probes++; socket.end(); });
  try {
    for (let i = 0; i < 100 && !await fs.stat(path.join(root, 'started')).catch(() => false); i++) await pause(25);
    await fs.access(path.join(root, 'started'));
    external.listen(port, '127.0.0.1');
    await once(external, 'listening');
    await pause(500);
    assert.equal(probes, 0);
    await fs.writeFile(path.join(root, 'finish'), '');
    assert.match(await outcome, /exited before readiness/);
  } finally {
    if (external.listening) await close(external);
    await fs.writeFile(path.join(root, 'finish'), '');
  }
});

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
