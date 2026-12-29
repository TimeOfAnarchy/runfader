const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path'),
  os = require('node:os'),
  fs = require('node:fs/promises');
const { execFile, spawn } = require('node:child_process');
const { promisify } = require('node:util'),
  { createInterface } = require('node:readline');
const exe =
  process.env.RUNFADER_TEST_BINARY ||
  path.resolve(
    'target/release/runfader' + (process.platform === 'win32' ? '.exe' : ''),
  );
const execute = promisify(execFile),
  pause = (ms) => new Promise((r) => setTimeout(r, ms));
async function fixture(t, extra = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'Runfader runtime '));
  const env = {
    ...process.env,
    RUNFADER_STATE_DIR: path.join(root, 'state'),
    ...extra,
  };
  const invoke = async (vars, ...args) =>
    JSON.parse(
      (
        await execute(exe, ['--project', root, '--json', ...args], {
          env: vars,
          windowsHide: true,
        })
      ).stdout,
    );
  const call = (...args) => invoke(env, ...args);
  t.after(async () => {
    for (const r of await call('ps'))
      if (['running', 'stopping', 'starting'].includes(r.status))
        await call('stop', r.id, '--force');
    await fs.rm(root, {
      recursive: true,
      force: true,
      maxRetries: 6,
      retryDelay: 100,
    });
  });
  return { root, env, call, invoke };
}
async function output(call, id, pattern) {
  for (let n = 0; n < 70; n++) {
    const s = (await call('logs', id)).text;
    if (pattern.test(s)) return s;
    await pause(50);
  }
  throw Error('Timed out reading test log');
}

test('one project reader serves ordered raw/plain pages and probes, then releases the pipe', async (t) => {
  const { root, env, call } = await fixture(t);
  const folder = { uri: { fsPath: root, toString: () => root } };
  const { observers } = require('../extension/observer');
  let starts = 0;
  const reader = observers(exe, () => {
    starts++;
    return { env, cwd: root };
  });
  const read = (op, params) => reader.read(folder, { op, ...params });
  const { id } = await call('run', '--', process.execPath, '-e', String.raw`
    process.stdout.write('\x1b[32m' + 'x'.repeat(65529) + '🚀\x1b[0m\nlast line\n');
    setInterval(() => {}, 1000);
  `);
  try {
    await output(call, id, /last line/);
    const [stats, raw, plain, activity, graph] = await Promise.all([
      read('stats'),
      read('logs', { id, plain: false, cursor: 0 }),
      read('logs', { id, plain: true, cursor: 0 }),
      read('activity'),
      read('graph'),
    ]);
    assert.equal(stats.runs[0].id, id);
    assert.deepEqual(activity, await call('activity'));
    assert.deepEqual(graph, await call('graph'));
    assert.equal(raw.active, true);
    assert.deepEqual(raw.page, await call('logs', id, '--cursor', '0'));
    assert.deepEqual(plain.page, await call('logs', id, '--plain', '--cursor', '0'));
    assert.equal(plain.page.more, true);
    assert.equal(plain.page.text, 'x'.repeat(65529));
    const next = await read('logs', { id, plain: true, cursor: plain.page.next_cursor });
    assert.equal(next.page.text, '🚀\nlast line\n');
    await assert.rejects(read('stop', { id }), /unknown variant/);
    await assert.rejects(read('activity', { extra: true }), /unknown field/);
    await assert.rejects(read('logs', { id: '../other', plain: false }), /invalid run ID/);
    assert.equal((await read('activity'))[0].id, id);
    assert.equal(starts, 1);
    const pending = read('stats');
    reader.close(root);
    await assert.rejects(pending, /closed/);
    await call('stop', id, '--force');
    const final = await read('logs', { id, plain: false });
    assert.equal(final.active, false);
    assert.deepEqual(final.page, await call('logs', id));
    assert.equal(starts, 2);
    await pause(5250);
    assert.deepEqual(await read('activity'), []);
    assert.equal(starts, 3);
  } finally {
    reader.dispose();
  }
  await assert.rejects(read('activity'), /closed/);
});

function mcp(t, f) {
  const proc = spawn(exe, ['--project', f.root, 'mcp'], {
    env: f.env,
    stdio: ['pipe', 'pipe', 'inherit'],
    windowsHide: true,
  });
  const pending = new Map();
  const closed = new Promise((resolve) => proc.once('close', resolve));
  let id = 0;
  const lines = createInterface({ input: proc.stdout });
  lines.on('line', (s) => {
    const msg = JSON.parse(s);
    const p = pending.get(msg.id);
    if (p) {
      pending.delete(msg.id);
      msg.error ? p.reject(Error(msg.error.message)) : p.resolve(msg.result);
    }
  });
  proc.on('close', () => {
    for (const p of pending.values()) p.reject(Error('MCP server exited'));
    pending.clear();
  });
  t.after(() => {
    proc.stdin.end();
    proc.kill();
  });
  function request(method, params) {
    const key = ++id;
    return new Promise((resolve, reject) => {
      pending.set(key, { resolve, reject });
      proc.stdin.write(
        JSON.stringify({ jsonrpc: '2.0', id: key, method, params }) + '\n',
      );
    });
  }
  return {
    request,
    close: () => {
      proc.stdin.end();
      return closed;
    },
    crash: () => {
      proc.kill('SIGKILL');
      return closed;
    },
    init: () =>
      request('initialize', {
        protocolVersion: '2025-11-25',
        clientInfo: { name: 'runtime-test', version: '1' },
        capabilities: {},
      }),
    async tool(name, args) {
      const r = await request('tools/call', { name, arguments: args });
      assert.equal(r.isError, false, r.content[0].text);
      return JSON.parse(r.content[0].text);
    },
  };
}

const idle = [process.execPath, '-e', 'setInterval(()=>{},1000)'];
const lifetimeEnv = { RUNFADER_STOP_GRACE_MS: '120' };

async function fadeFixture(t) {
  const net = require('node:net'), { once } = require('node:events');
  const f = await fixture(t);
  const sockets = [net.createServer(), net.createServer()];
  await Promise.all(sockets.map(s => once(s.listen(0, '127.0.0.1'), 'listening')));
  const [blue, green] = sockets.map(s => s.address().port);
  await Promise.all(sockets.map(s => new Promise(resolve => s.close(resolve))));
  const mark = (key, port) => fs.writeFile(path.join(f.root, key + port), '');
  const wait = async check => {
    const end = Date.now() + 8000;
    while (Date.now() < end) {
      const value = await check();
      if (value) return value;
      await pause(40);
    }
    throw Error('Timed out waiting for crossfade state');
  };
  const candidate = () => wait(async () => (await f.call('ps')).find(r =>
    r.crossfade?.service === 'api' && !r.name && r.status === 'running'));
  const hook = "require('node:fs').writeFileSync('drain'+process.env.PORT,process.env.RUNFADER_RUN_ID)";
  const service = {
    argv: [process.execPath, 'server.cjs'], ready_tcp: blue, crossfade_port: green,
    shutdown: { argv: [process.execPath, '-e', hook], force_after_ms: 'never' },
  };
  await fs.writeFile(path.join(f.root, 'server.cjs'), `
    const fs = require('node:fs'), net = require('node:net'), port = Number(process.env.PORT);
    let server;
    setInterval(() => {
      if (fs.existsSync('crash'+port)) process.exit(17);
      if (fs.existsSync('finish'+port)) process.exit();
      if (!server && fs.existsSync('ready'+port)) {
        server = net.createServer(c => { c.on('error', () => {}); c.end(String(process.pid)); });
        server.listen(port, fs.existsSync('ipv6'+port) ? '::1' : '127.0.0.1');
      }
    }, 20);
  `);
  const manifest = services => fs.writeFile(path.join(f.root, 'runfader.json'), JSON.stringify({ services }));
  await manifest({ api: service, dev: { depends_on: ['api'] } });
  await mark('ready', blue);
  return { ...f, blue, green, mark, wait, candidate, manifest, service };
}

test('crossfade keeps the old listener until readiness, transfers leases and groups and alternates ports', async t => {
  const f = await fadeFixture(t), a = mcp(t, f), b = mcp(t, f);
  await Promise.all([a.init(), b.init()]);
  const [old] = await a.tool('up', { service: 'dev' });
  await assert.rejects(b.tool('crossfade', { target: old.id }), /belongs to session/);
  const swapping = b.tool('crossfade', { target: old.id, override_lease: true, reason: 'reload preview' });
  const warm = await f.candidate();
  assert.equal((await f.call('ps', 'api')).id, old.id);
  const api = (await f.call('graph')).nodes.find(n => n.id === 'api');
  assert.equal(api.run.id, old.id);
  assert.deepEqual((await f.call('ps', old.id)).ports, [f.blue]);
  await assert.rejects(f.call('restart', old.id), /being restarted/);
  await assert.rejects(f.call('pin', warm.id), /warming up/);
  await f.mark('ready', f.green);
  const next = await swapping;
  assert.equal(next.id, warm.id);
  assert.equal(next.crossfade.port, f.green);
  assert.equal(next.reason, 'reload preview');
  assert.notEqual(next.owner, old.owner);
  assert.equal((await f.call('ps', 'api')).id, next.id);
  assert.equal((await f.call('run-task', 'api')).runs[0].id, next.id);
  const before = await f.call('ps', old.id);
  assert.equal(before.status, 'stopping');
  assert.equal(before.lease_history[0].action, 'crossfade');
  const drained = port => fs.readFile(path.join(f.root, 'drain' + port), 'utf8').catch(() => '');
  assert.equal(await f.wait(() => drained(f.blue)), old.id);
  await assert.rejects(f.call('crossfade', next.id), /reserved/);
  await f.call('stop', old.id, '--force');
  assert.ok(!(await f.call('prune', '--keep', '0', '--apply')).includes(old.id));
  const last = await f.call('crossfade', next.id);
  assert.equal(last.crossfade.port, f.blue);
  assert.equal((await f.call('ps', 'api')).id, last.id);
  await f.call('stop', next.id, '--force');
  const closing = f.call('down', 'dev');
  await f.wait(async () => (await drained(f.blue)) === last.id);
  await f.mark('finish', f.blue);
  assert.equal((await closing)[0].id, last.id);
  assert.equal((await f.call('ps', last.id)).stop_method, 'graceful');
});

test('a pinned successor can restart normally while the previous port still drains', async t => {
  const f = await fadeFixture(t);
  const [old] = await f.call('up', 'dev');
  await f.call('pin', old.id);
  await f.manifest({ api: { ...f.service, shutdown: { force_after_ms: 0 } }, dev: { depends_on: ['api'] } });
  await f.mark('ready', f.green);
  const next = await f.call('crossfade', 'api');
  assert.equal(next.pinned, true);
  await assert.rejects(f.call('--agent', 'restart', next.id), /pinned/);
  const restarted = await f.call('restart', next.id);
  assert.equal(restarted.crossfade.port, f.green);
  assert.equal(restarted.crossfade.family, restarted.id);
  assert.equal((await f.call('ps', 'api')).id, restarted.id);
  assert.equal((await f.call('ps', old.id)).status, 'stopping');
  assert.equal((await f.call('down', 'dev'))[0].id, restarted.id);
});

test('crossfade rolls back on a late pin, a crashed candidate, or a disconnected requester', async t => {
  const f = await fadeFixture(t), agent = mcp(t, f);
  await agent.init();
  const [started] = await agent.tool('up', { service: 'api' });
  const old = await f.call('ps', started.id);
  const blocked = assert.rejects(agent.tool('crossfade', { target: old.id }), /pinned/);
  const warm = await f.candidate();
  await f.call('pin', old.id);
  await f.mark('ready', f.green);
  await blocked;
  assert.equal((await f.call('ps', warm.id)).status, 'stopped');
  assert.equal((await f.call('ps', 'api')).pid, old.pid);
  await f.call('unpin', old.id);
  await fs.unlink(path.join(f.root, 'ready'+f.green));
  const crash = assert.rejects(f.call('crossfade', 'api'), /candidate .*failed/);
  await f.candidate();
  await f.mark('crash', f.green);
  await crash;
  await fs.unlink(path.join(f.root, 'crash'+f.green));
  const request = agent.tool('crossfade', { target: old.id }).catch(e => e.message);
  const abandoned = await f.candidate();
  await agent.crash();
  await request;
  const result = await f.call('wait', abandoned.id, '--timeout', '5');
  assert.equal(result.status, 'stopped');
  assert.equal((await f.call('ps', 'api')).pid, old.pid);
});

test('crossfade rejects configuration conflicts and an unrelated loopback listener during warm-up', async t => {
  const f = await fadeFixture(t);
  const dev = { depends_on: ['api', 'other'] };
  await f.manifest({ dev, api: f.service, other: { argv: idle, ports: [f.green] } });
  await assert.rejects(f.call('up', 'dev'), /port/i);
  assert.deepEqual(await f.call('ps'), []);
  await f.manifest({ api: { ...f.service, crossfade_port: f.blue } });
  await assert.rejects(f.call('up', 'api'), /distinct/);
  await f.manifest({ api: f.service });
  const [old] = await f.call('up', 'api');
  const failed = assert.rejects(f.call('crossfade', old.id), /did not become ready/);
  const warm = await f.candidate();
  const outsider = require('node:net').createServer(c => c.end()).listen(f.green, '127.0.0.1');
  await require('node:events').once(outsider, 'listening');
  try {
    await f.mark('ipv6', f.green);
    await f.mark('ready', f.green);
    await failed;
  } finally {
    await new Promise(resolve => outsider.close(resolve));
  }
  assert.equal((await f.call('ps', warm.id)).status, 'stopped');
  assert.equal((await f.call('ps', 'api')).pid, old.pid);
});

test('MCP rejects unknown control arguments before touching a live run', async t => {
  const f = await fixture(t), agent = mcp(t, f);
  await agent.init();
  const run = await agent.tool('run', { argv: idle });
  await assert.rejects(agent.tool('stop', { target: run.id, frce: true }), /frce/);
  await assert.rejects(agent.tool('ps', []), /object/);
  assert.equal((await f.call('ps', run.id)).status, 'running');
});

test('catalog leaf reuse checks updated arguments and cwd without acquiring ownership', async t => {
  const f = await fixture(t), agent = mcp(t, f);
  await agent.init();
  const save = service => fs.writeFile(path.join(f.root, 'runfader.json'), JSON.stringify({ services: { api: service } }));
  const run = await f.call('run', '--name', 'api', '--', ...idle);
  await save({ argv: idle });
  assert.equal((await agent.tool('run_task', { name: 'api' })).runs[0].id, run.id);
  await save({ argv: [process.execPath, '-v'] });
  await assert.rejects(agent.tool('run_task', { name: 'api' }), /different command or directory/);
  await fs.mkdir(path.join(f.root, 'other'));
  await save({ argv: idle, cwd: 'other' });
  await assert.rejects(f.call('run-task', 'api'), /different command or directory/);
  assert.deepEqual(await f.call('groups'), []);
});

test('readiness waits allow control and preserve claims from other groups', async t => {
  const f = await fadeFixture(t);
  await fs.unlink(path.join(f.root, 'ready' + f.blue));
  await f.manifest({ api: f.service, dep: { argv: idle }, worker: { argv: idle, depends_on: ['dep', 'api'] },
    other: { depends_on: ['dep'] } });
  const start = f.call('up', 'worker').then(() => 'ready', e => e.message);
  await f.wait(async () => (await f.call('ps')).find(r => r.name === 'api'));
  await f.call('up', 'other');
  await f.call('stop', 'dep', '--force');
  await f.mark('ready', f.blue);
  assert.match(await start, /dep.*(stopped|changed)/);
  assert.ok(!(await f.call('ps')).some(r => r.name === 'worker'));
  assert.deepEqual((await f.call('groups')).sort(), ['other', 'worker']);
});

test('a warming run can be stopped before its readiness timeout', async t => {
  const f = await fadeFixture(t);
  await fs.unlink(path.join(f.root, 'ready' + f.blue));
  const start = f.call('up', 'dev').then(() => 'ready', e => e.message);
  const run = await f.wait(async () => (await f.call('ps')).find(r => r.name === 'api'));
  await f.call('stop', run.id, '--force');
  assert.match(await start, /before readiness/);
});

test('concurrent group starts converge, preserve shared receipts and leave room for MCP status', async t => {
  const f = await fadeFixture(t), agent = mcp(t, f);
  await agent.init();
  await fs.unlink(path.join(f.root, 'ready' + f.blue));
  await f.manifest({ api: f.service, worker: { argv: idle, depends_on: ['api'] }, other: { depends_on: ['api'] } });
  const starts = Promise.allSettled(Array.from({ length: 16 }, () => agent.tool('up', { service: 'worker' })));
  const shared = f.call('up', 'other');
  const warming = await f.wait(async () => (await agent.tool('ps', { active_only: true })).find(r => r.name === 'api'));
  try {
    await f.call('pin', warming.id);
    await assert.rejects(agent.tool('run_task', { name: 'worker' }), /Too many concurrent requests/);
  } finally {
    await f.mark('ready', f.blue);
  }
  const [api] = await shared;
  assert.equal(api.pinned, true);
  const results = (await starts).map(result => {
    assert.equal(result.status, 'fulfilled', result.reason?.message);
    return result.value;
  });
  assert.ok(results.every(([dep, worker]) => dep.id === api.id && dep.pinned && worker.id === results[0][1].id));
  assert.deepEqual(await f.call('groups'), ['other', 'worker']);
  assert.deepEqual((await f.call('down', 'worker')).map(r => r.name), ['worker']);
  assert.equal((await f.call('ps', api.id)).status, 'running');
});

test('CLI and MCP share the live process map across groups, aliases and generations', async (t) => {
  const f = await fixture(t);
  const agent = mcp(t, f);
  await agent.init();
  const map = () => agent.tool('map', {});
  assert.deepEqual(await map(), { nodes: [], edges: [] });
  const { tools } = await agent.request('tools/list', {});
  assert.ok(tools.some(tool => tool.name === 'map'));
  await assert.rejects(agent.tool('map', { service: 'unknown' }), /takes no arguments/);
  const outsider = await f.call('run', '--name', 'stack', '--', ...idle);
  assert.equal((await map()).nodes[0].id, '@' + outsider.id);
  const services = {
    db: { argv: idle }, api: { argv: idle, depends_on: ['db'] },
    worker: { argv: idle, depends_on: ['db'] }, stack: { depends_on: ['api', 'worker'] },
  };
  await fs.writeFile(path.join(f.root, 'runfader.json'), '\uFEFF' + JSON.stringify({ services }));
  const links = [{ from: 'api', to: 'worker', label: 'dispatch' }, { from: 'worker', to: 'api', label: 'callback' }];
  await fs.writeFile(path.join(f.root, 'runfader.map.json'), '\uFEFF' + JSON.stringify({
    nodes: { stack: { task: 'dev:stack', label: 'Dev stack', description: 'Three processes' } }, links,
  }));
  const db = await agent.tool('run', { name: 'db', argv: idle, reason: 'check map ownership' });
  const partial = await map();
  assert.deepEqual(partial, await f.call('graph'));
  const node = (graph, id) => graph.nodes.find(n => n.id === id);
  const stack = node(partial, 'stack');
  assert.deepEqual([stack.label, stack.description, stack.task, stack.kind, stack.active, stack.total, stack.status],
    ['Dev stack', 'Three processes', 'dev:stack', 'group', 1, 3, 'partial']);
  assert.equal(node(partial, '@' + outsider.id).run.id, outsider.id);
  assert.deepEqual(partial.edges.filter(e => e.type === 'runtime'), links.map(e => ({...e, type: 'runtime'})));
  assert.deepEqual(partial.edges.filter(e => e.type === 'dependency').map(e => [e.from,e.to]).sort(),
    [['api','db'],['stack','api'],['stack','worker'],['worker','db']]);
  assert.deepEqual(await f.call('plan', 'stack'), ['db','api','worker','stack']);
  assert.deepEqual([node(partial, 'db').run.session, node(partial, 'db').run.reason], [db.owner, db.reason]);
  const launch = await agent.tool('run_task', { name: 'dev:stack' });
  assert.equal(launch.runs[0].id, db.id);
  const running = node(await map(), 'stack');
  assert.deepEqual([running.claimed, running.active, running.status], [true, 3, 'running']);
  const next = await f.call('restart', db.id);
  assert.equal(node(await map(), 'db').run.id, next.id);
  await f.call('stop', next.id, '--force');
  await f.call('stop', outsider.id, '--force');
  const stopped = await map();
  assert.deepEqual(stopped, await f.call('graph'));
  assert.equal(node(stopped, 'db').status, 'stopped');
  assert.equal(node(stopped, 'db').run.pid, undefined);
  assert.equal(node(stopped, '@' + outsider.id), undefined);
});

test('map validates launch closures and decorations without touching process state', async (t) => {
  const f = await fixture(t);
  const agent = mcp(t, f);
  await agent.init();
  const manifest = services => fs.writeFile(path.join(f.root, 'runfader.json'), JSON.stringify({ services }));
  const decorate = data => fs.writeFile(path.join(f.root, 'runfader.map.json'), JSON.stringify(data));
  const bad = async pattern => {
    await assert.rejects(f.call('graph'), pattern);
    await assert.rejects(agent.tool('map', {}), pattern);
  };
  const pair = { a: { argv: idle, ports: [3030] }, b: { argv: idle, ports: [3030] } };
  await manifest(pair);
  assert.equal((await f.call('graph')).nodes.length, 2);
  await manifest({ ...pair, both: { depends_on: ['a','b'] } });
  await bad(/port 3030 is declared by both/);
  await assert.rejects(f.call('plan', 'both'), /port 3030 is declared by both/);
  await manifest({ a: { depends_on: ['b'] }, b: { depends_on: ['a'] } });
  await bad(/dependency cycle/);
  await manifest({ a: { depends_on: ['missing'] } });
  await bad(/unknown service missing/);
  await manifest(pair);
  for (const [data, error] of [
    [{ nodes: { missing: {} } }, /unknown map service/],
    [{ nodes: { a: { task: 'same' }, b: { task: 'same' } } }, /duplicate task alias/],
    [{ nodes: { b: { label: 12 } } }, /invalid label/],
    [{ links: [{ from: 'a', to: 'missing', label: 'calls' }] }, /invalid runtime link/],
    [{ links: [{ from: 'a', to: 'b', label: ' ' }] }, /invalid runtime link/],
  ]) {
    await decorate(data);
    await bad(error);
  }
  assert.deepEqual(await f.call('ps'), []);
  assert.deepEqual(await f.call('groups'), []);
});

test('same-client connections get distinct owners; reasons belong to the launched generation', async (t) => {
  const f = await fixture(t, lifetimeEnv);
  const a = mcp(t, f), b = mcp(t, f);
  await Promise.all([a.init(), b.init()]);
  await fs.writeFile(path.join(f.root, 'runfader.json'), JSON.stringify({ services: {
    db: { argv: idle }, api: { argv: idle, depends_on: ['db'] },
  } }));
  const db = await a.tool('run', { name: 'db', argv: idle, reason: '  login e2e  ' });
  assert.match(db.owner, /^mcp-[0-9a-f]{32}$/);
  assert.equal(db.reason, 'login e2e');
  const [shared, api] = await b.tool('up', { service: 'api', reason: 'preview' });
  assert.deepEqual([shared.id, shared.owner, shared.reason], [db.id, db.owner, db.reason]);
  assert.notEqual(api.owner, db.owner);
  assert.equal(api.reason, 'preview');
  for (const invalid of ['', 'a\nb', 'x'.repeat(241), 1]) {
    await assert.rejects(b.tool('restart', { target: api.id, reason: invalid }), /reason/i);
  }
  await assert.rejects(a.tool('restart', { target: api.id, reason: 'verify fix' }), /belongs to session/);
  const next = await a.tool('restart', { target: api.id, override_lease: true, reason: 'verify fix' });
  assert.equal(next.owner, db.owner);
  assert.equal(next.reason, 'verify fix');
  const old = await a.tool('ps', { target: api.id });
  assert.equal(old.reason, 'preview');
  assert.equal(old.owner, api.owner);
  const audited = await a.tool('ps', { target: api.id, detail: true });
  assert.equal(audited.lease_history.length, 1);
  assert.equal(audited.lease_history[0].action, 'restart');
  assert.equal(audited.lease_history[0].session, db.owner);
  const cfgDir = path.join(f.root, '.vscode');
  await fs.mkdir(cfgDir);
  await fs.writeFile(path.join(cfgDir, 'tasks.json'), JSON.stringify({
    version: '2.0.0', tasks: [{ label: 'check', type: 'process', command: process.execPath, args: ['-v'] }],
  }));
  const { runs: [check] } = await b.tool('run_task', { name: 'check', reason: 'check runtime' });
  assert.equal(check.owner, api.owner);
  assert.equal(check.reason, 'check runtime');
  const cli = await f.call('--agent', '--session', 'qa', 'run', '--reason', 'cli test', '--', process.execPath, '-v');
  assert.deepEqual([cli.owner, cli.reason], ['cli-qa', 'cli test']);
  const manual = await f.call('restart', next.id);
  assert.equal(manual.owner, undefined);
  assert.equal(manual.reason, undefined);
  await a.close();
  assert.equal((await b.tool('ps', { target: db.id, detail: true })).status, 'running');
});

test('foreign leases survive disconnect, enforce pins, and audit graceful stop and escalation once', async (t) => {
  const f = await fixture(t, lifetimeEnv);
  const a = mcp(t, f), b = mcp(t, f);
  await Promise.all([a.init(), b.init()]);
  await fs.writeFile(path.join(f.root, 'runfader.json'), JSON.stringify({ services: {
    api: { argv: idle, shutdown: { argv: [process.execPath, '-e', 'console.log("drain")'], force_after_ms: 'never' } },
  } }));
  const [run] = await a.tool('up', { service: 'api' });
  const target = run.id;
  await a.close();
  const override = { target, override_lease: true, reason: 'rotate preview' };
  for (const input of [{ target }, { target, force: true }, { target, reason: 'alone' },
    { target, override_lease: true }, { ...override, reason: ' ' }, { ...override, override_lease: 'true' }]) {
    await assert.rejects(b.tool('stop', input), /session|reason|boolean/);
  }
  await assert.rejects(f.call('--agent', 'stop', target, '--force'), /belongs to session/);
  await f.call('pin', target);
  await assert.rejects(b.tool('stop', { ...override, force: true }), /pinned/);
  const untouched = await f.call('ps', target);
  assert.equal(untouched.status, 'running');
  assert.equal(untouched.lease_history, undefined);
  await f.call('unpin', target);
  await Promise.all([b.tool('stop', override), b.tool('stop', override)]);
  await output(f.call, target, /drain/);
  assert.equal((await f.call('ps', target)).status, 'stopping');
  await b.tool('stop', { target, force: true, reason: 'drain stalled' });
  await f.call('wait', target);
  const stopped = await f.call('ps', target);
  assert.equal(stopped.stop_method, 'forced');
  assert.equal(stopped.owner, run.owner);
  assert.deepEqual(stopped.lease_history.map(e => [e.action, e.reason]), [
    ['stop', 'rotate preview'], ['force_stop', 'drain stalled'],
  ]);
  for (const event of stopped.lease_history) {
    assert.match(event.session, /^mcp-/);
    assert.notEqual(event.session, run.owner);
    assert.equal(event.client, 'runtime-test');
    assert.ok(event.at_ms > 0);
  }
  await b.tool('stop', { target });
  assert.equal((await f.call('ps', target)).lease_history.length, 2);
});

test('group teardown preflights every lease and pin before stopping any member', async (t) => {
  const f = await fixture(t, lifetimeEnv);
  await fs.writeFile(path.join(f.root, 'runfader.json'), JSON.stringify({ services: {
    db: { argv: idle }, worker: { argv: idle, depends_on: ['db'] },
  } }));
  const cli = (session, ...args) => f.call('--agent', '--session', session, ...args);
  // Use a previous owner-aware binary here to exercise already-running supervisors.
  const launch = await execute(process.env.RUNFADER_TEST_PREVIOUS_BINARY || exe,
    ['--project', f.root, '--json', '--agent', '--session', 'alpha', 'up', 'worker'],
    { env: f.env, windowsHide: true });
  const [db] = JSON.parse(launch.stdout);
  const worker = await cli('beta', 'restart', 'worker', '--override-lease', '--reason', 'check new worker');
  await assert.rejects(cli('beta', 'down', 'worker'), /cli-alpha/);
  await f.call('pin', db.id);
  await assert.rejects(cli('beta', 'down', 'worker', '--override-lease', '--reason', 'cleanup'), /pinned/);
  assert.deepEqual(await f.call('groups'), ['worker']);
  assert.equal((await f.call('ps', worker.id)).status, 'running');
  await f.call('unpin', db.id);
  const down = await cli('beta', 'down', 'worker', '--override-lease', '--reason', 'cleanup');
  assert.deepEqual(down.map(r => r.id), [worker.id, db.id]);
  assert.equal((await f.call('ps', worker.id)).lease_history, undefined);
  const history = (await f.call('ps', db.id)).lease_history;
  assert.deepEqual(history.map(e => [e.action, e.session, e.reason]), [['down', 'cli-beta', 'cleanup']]);
  assert.deepEqual(await f.call('groups'), []);
});

test('an unreadable override history blocks the takeover and preserves human control', async (t) => {
  const { call } = await fixture(t, lifetimeEnv);
  const run = await call('--agent', '--session', 'a', 'run', '--', ...idle);
  const dir = path.join(await call('location'), run.id);
  await fs.writeFile(path.join(dir, 'lease-history.json'), 'incomplete history');
  await assert.rejects(call('--agent', '--session', 'b', 'stop', run.id, '--override-lease', '--reason', 'test'));
  const status = await call('ps', run.id);
  assert.equal(status.status, 'running');
  assert.ok(status.lease_history_error);
  assert.equal((await call('stop', run.id)).status, 'stopped');
});

test('wait_any reports one failed generation while other runs and MCP calls continue', async (t) => {
  const f = await fixture(t, lifetimeEnv), s = mcp(t, f);
  await s.init();
  const good = await s.tool('run', { argv: [process.execPath, '-v'] });
  await f.call('wait', good.id);
  const live = await s.tool('run', { name: 'api', argv: idle });
  const fail = await s.tool('run', { argv: [process.execPath, '-e',
    "setInterval(()=>{if(require('fs').existsSync('go')){console.error('fixture failure');process.exit(7)}},30)"] });
  const ids = [good.id, live.id, fail.id];
  assert.deepEqual(await s.tool('wait_any', { ids, timeout: 0 }), { outcome: 'timeout' });
  const waiting = s.tool('wait_any', { ids, timeout: 6 });
  await s.request('ping', {});
  await fs.writeFile(path.join(f.root, 'go'), '');
  const match = await waiting;
  assert.equal(match.outcome, 'matched');
  assert.deepEqual([match.run.id, match.run.status, match.run.exit_code], [fail.id, 'failed', 7]);
  assert.match(match.tail, /fixture failure/);
  assert.equal((await s.tool('wait_any', { ids, event: 'exit', timeout: 0 })).run.id, good.id);
  await f.call('stop', live.id);
  assert.deepEqual(await s.tool('wait_any', { ids: ids.slice(0, 2) }), { outcome: 'all_finished' });
  for (const bad of [[], ['api'], [good.id, good.id], [good.id, 'r-unknown'], Array(33).fill(good.id)]) {
    await assert.rejects(s.tool('wait_any', { ids: bad, event: 'exit', timeout: 0 }));
  }
});

test('an opted-in agent run expires while MCP is still connected', { timeout: 12000 }, async (t) => {
  const f = await fixture(t, lifetimeEnv);
  const { call } = f;
  const s = mcp(t, f);
  await s.init();
  for (const opts of [{ ttl: 0 }, { ttl: 1.5 }, { ttl: -1 }, { stop_with_session: 'true' }]) {
    const result = await s.request('tools/call', { name: 'run', arguments: { argv: idle, ...opts } });
    assert.equal(result.isError, true);
  }
  assert.deepEqual(await call('ps'), []);
  await assert.rejects(call('run', '--ttl', '1', '--', ...idle), /requires --agent/);
  const launch = await s.tool('run', { argv: idle, ttl: 1 });
  const cli = await call('--agent', 'run', '--ttl', '1', '--', ...idle);
  for (const run of [launch, cli]) {
    assert.deepEqual(run.lifetime, { ttl: 1 });
    assert.deepEqual((await s.tool('ps', { target: run.id })).lifetime, run.lifetime);
    const done = await call('wait', run.id, '--timeout', '4');
    assert.equal(done.status, 'stopped');
    assert.equal(done.stopped_by, 'agent');
  }
  await s.request('ping', {});
});

test('MCP EOF stops only that connection’s opted-in generations before draining waits', { timeout: 18000 }, async (t) => {
  const f = await fixture(t, lifetimeEnv);
  const { call } = f;
  const a = mcp(t, f);
  const b = mcp(t, f);
  // Both sessions advertise the same client name.
  await Promise.all([a.init(), b.init()]);
  const human = await call('run', '--name', 'human', '--', ...idle);
  const reused = await a.tool('run', { name: 'human', argv: idle, ttl: 1, stop_with_session: true });
  assert.equal(human.id, reused.id);
  assert.equal(reused.lifetime, undefined);
  const persistent = await a.tool('run', { argv: idle });
  const owned = await a.tool('run', { argv: idle, stop_with_session: true });
  assert.deepEqual(owned.lifetime, { stop_with_session: true });
  const other = await b.tool('run', { argv: idle, stop_with_session: true });
  const prior = await a.tool('run', { name: 'restarted', argv: idle, stop_with_session: true });
  const next = await call('restart', prior.id);
  assert.equal(next.lifetime, undefined);
  assert.equal((await a.tool('ps', { target: next.id, detail: true })).lifetime, undefined);
  const waiting = a.tool('wait', { target: persistent.id, timeout: 10 });
  await a.request('ping', {});
  const closed = a.close();

  assert.equal((await call('wait', owned.id, '--timeout', '4')).status, 'stopped');
  for (const run of [human, persistent, other, next]) {
    assert.equal((await call('ps', run.id)).status, 'running');
  }
  await call('stop', persistent.id, '--force');
  assert.equal((await waiting).status, 'stopped');
  await closed;
  await b.close();
  assert.equal((await call('wait', other.id, '--timeout', '4')).status, 'stopped');
});

test('MCP crash uses configured shutdown and respects pins and shared groups', { timeout: 18000 }, async (t) => {
  const f = await fixture(t, lifetimeEnv);
  const { root, call } = f;
  const s = mcp(t, f);
  await s.init();
  const worker = [
    process.execPath,
    '-e',
    "setInterval(()=>{if(require('node:fs').existsSync('drained'))process.exit(0)},50)",
  ];
  const drain = {
    argv: [process.execPath, '-e', "require('node:fs').writeFileSync('drained','yes')"],
    force_after_ms: 'never',
  };
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services: {
    db: { argv: idle },
    api: { argv: worker, shutdown: drain, depends_on: ['db'] },
    keeper: { depends_on: ['db'] },
    task: { argv: idle },
  } }));
  const [db, api] = await s.tool('up', { service: 'api', stop_with_session: true });
  const [shared] = await call('up', 'keeper');
  assert.equal(db.id, shared.id);
  const { runs: [pinned] } = await s.tool('run_task', { name: 'task', stop_with_session: true });
  await call('pin', pinned.id);
  await s.crash();

  const stopped = await call('wait', api.id, '--timeout', '4');
  assert.equal(stopped.stop_method, 'graceful');
  assert.equal(stopped.stopped_by, 'agent');
  assert.equal(await fs.readFile(path.join(root, 'drained'), 'utf8'), 'yes');
  assert.equal((await call('ps', db.id)).status, 'running');
  assert.ok((await call('groups')).includes('api'));
  assert.equal((await call('ps', pinned.id)).status, 'running');
  await call('unpin', pinned.id);
  await call('down', 'keeper');
  for (const run of [db, pinned]) {
    assert.equal((await call('wait', run.id, '--timeout', '4')).status, 'stopped');
  }
  assert.deepEqual(await call('groups'), []);
});

test('repeated scoped group launches release their expired receipts for pruning', { timeout: 12000 }, async (t) => {
  const f = await fixture(t, lifetimeEnv);
  const { root, call } = f;
  const s = mcp(t, f);
  await s.init();
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services: {
    db: { argv: idle },
    stack: { argv: idle, depends_on: ['db'] },
  } }));
  const expired = [];
  for (let i = 0; i < 2; i++) {
    const runs = await s.tool('up', { service: 'stack', ttl: 1 });
    assert.deepEqual(await call('groups'), ['stack']);
    for (const run of runs) {
      assert.equal((await call('wait', run.id, '--timeout', '4')).status, 'stopped');
      expired.push(run.id);
    }
    assert.deepEqual(await call('groups'), []);
  }
  assert.deepEqual((await call('prune', '--keep', '0')).sort(), expired.sort());
});

test(
  'recovery after supervisor crash checks process identity and respects pins',
  { skip: process.platform !== 'win32' },
  async (t) => {
    const { call } = await fixture(t);
    const argv = [
      process.execPath,
      '-e',
      'console.log(process.ppid);setInterval(()=>{},1000)',
    ];
    const api = await call('--agent', '--session', 'original', 'run', '--name', 'api', '--', ...argv);
    const supervisor = Number((await output(call, api.id, /^\d+/)).trim());
    assert.ok(
      supervisor > 0 && supervisor !== process.pid && supervisor !== api.pid,
    );
    await call('pin', api.id);
    process.kill(supervisor, 'SIGKILL');
    await assert.rejects(
      call('--agent', 'run', '--name', 'api', '--', ...argv),
      /pinned/,
    );
    assert.equal((await call('wait', api.id, '--timeout', '1')).status, 'lost');
    await call('unpin', api.id);
    await assert.rejects(call('--agent', 'run', '--name', 'api', '--', ...argv), /belongs to session cli-original/);
    const newer = await call('run', '--name', 'api', '--', ...argv);
    assert.notEqual(newer.id, api.id);
    assert.equal((await call('wait', api.id)).stop_method, 'recovered');
    const other = Number((await output(call, newer.id, /^\d+/)).trim());
    process.kill(other, 'SIGKILL');
    const stopped = await call('stop', 'api');
    assert.equal(stopped.status, 'stopped');
    const loc = await call('location');
    const state = path.join(loc, stopped.id, 'state.json');
    const old = JSON.parse(await fs.readFile(state, 'utf8'));
    old.status = 'running';
    old.pid = process.pid;
    delete old.process_start;
    await fs.writeFile(state, JSON.stringify(old));
    await assert.rejects(call('stop', 'api'), /PID/); // live PID, legacy record
    old.process_start = 1;
    await fs.writeFile(state, JSON.stringify(old));
    assert.equal((await call('stop', 'api')).status, 'stopped'); // recycled PID, leave it alone
  },
);
test(
  'Linux loss preserves a surviving process until its group ends',
  { skip: process.platform !== 'linux' },
  async (t) => {
    const { call } = await fixture(t);
    const argv = [
      process.execPath,
      '-e',
      'console.log(process.ppid);setInterval(()=>{},1000)',
    ];
    const row = await call('run', '--name', 'orphan', '--', ...argv);
    const parent = Number((await output(call, row.id, /^\d+/)).trim());
    assert.ok(parent > 0 && parent !== process.pid && parent !== row.pid);
    process.kill(parent, 'SIGKILL');
    try {
      await assert.rejects(call('stop', 'orphan'), /PID|process group/);
      await assert.rejects(
        call('run', '--name', 'orphan', '--', ...argv),
        /PID|process group/,
      );
    } finally {
      process.kill(row.pid, 'SIGKILL');
    }
    await pause(100);
    assert.equal((await call('stop', 'orphan')).stop_method, 'recovered');
  },
);
test('stop delivers a catchable signal, waits for cleanup and bounds an ignored signal', async (t) => {
  const { root, call } = await fixture(t, { RUNFADER_STOP_GRACE_MS: '600' });
  const sig = process.platform === 'win32' ? 'SIGINT' : 'SIGTERM';
  const marker = path.join(root, 'cleanup');
  const run = await call(
    'run',
    '--',
    process.execPath,
    '-e',
    "process.on(process.argv[1],()=>setTimeout(()=>{require('node:fs').writeFileSync(process.argv[2],'clean');process.exit(0)},120));console.log('ready');setInterval(()=>{},1000)",
    sig,
    marker,
  );
  await output(call, run.id, /ready/);
  const stopped = await call('stop', run.id);
  assert.equal(stopped.stop_method, 'graceful');
  assert.equal(await fs.readFile(marker, 'utf8'), 'clean');
  const ignore = await call(
    'run',
    '--',
    process.execPath,
    '-e',
    "process.on(process.argv[1],()=>{});console.log('ready');setInterval(()=>{},1000)",
    sig,
  );
  await output(call, ignore.id, /ready/);
  const start = performance.now();
  assert.equal((await call('stop', ignore.id)).stop_method, 'forced');
  const elapsed = performance.now() - start;
  assert.ok(elapsed >= 550, `ignored signal escalated after ${elapsed} ms`);
});
test('stop-agent-runs requests normal shutdown only for unpinned agent generations in this project', { timeout: 20000 }, async (t) => {
  const { call, root, env } = await fixture(t);
  const argv = [process.execPath, '-e', 'setInterval(() => {}, 1000)'];
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({
    services: { worker: { argv, shutdown: {
      argv: [process.execPath, '-e', 'console.log("panic-drain")'], force_after_ms: 'never',
    } } },
  }));
  const [worker] = await call('--agent', 'up', 'worker');
  const pinned = await call('--agent', 'run', '--name', 'pinned', '--', ...argv);
  await call('pin', pinned.id);
  const human = await call('run', '--name', 'manual', '--', ...argv);
  const agent = await call('--agent', 'run', '--', ...argv);
  const other = path.join(root, 'another-project');
  await fs.mkdir(other);
  const otherCli = (...args) => execute(exe, ['--project', other, '--json', ...args], { env, windowsHide: true });
  const foreign = JSON.parse((await otherCli('--agent', 'run', '--name', 'worker', '--', ...argv)).stdout);
  try {
    await assert.rejects(call('--agent', 'stop-agent-runs'), /only humans/);
    assert.deepEqual(await call('stop-agent-runs'), { requested: 2 });
    assert.deepEqual(await call('stop-agent-runs'), { requested: 0 });
    assert.equal((await call('ps', worker.id)).status, 'stopping');
    await output(call, worker.id, /panic-drain/);
    const ended = await call('wait', agent.id);
    assert.equal(ended.status, 'stopped');
    assert.equal(ended.stopped_by, 'human');
    assert.equal((await call('ps', human.id)).status, 'running');
    const protectedRun = await call('ps', pinned.id);
    assert.equal(protectedRun.pinned, true);
    assert.equal(protectedRun.status, 'running');
    assert.equal(JSON.parse((await otherCli('ps', foreign.id)).stdout).status, 'running');
  } finally {
    await otherCli('stop', foreign.id, '--force');
  }
});

test('a worker drains once, remains observable and allows escalation during restart', { timeout: 20000 }, async (t) => {
  const f = await fixture(t, { RUNFADER_STOP_GRACE_MS: '80', RUNFADER_DRAIN_CHECK: 'original' });
  const { call, root } = f, server = mcp(t, f);
  await server.init();
  const script = [
    "const fs = require('node:fs');",
    "fs.appendFileSync('requests', process.env.RUNFADER_RUN_ID + ' ' + process.env.RUNFADER_PID + ' ' + process.env.RUNFADER_DRAIN_CHECK + '\\n');",
    "console.log('draining worker');",
  ].join('\n');
  await fs.mkdir(path.join(root, 'work'));
  const worker = {
    cwd: 'work',
    argv: [process.execPath, '-e', 'console.log("ready");setInterval(()=>{},1000)'],
    shutdown: { argv: [process.execPath, '-e', script], force_after_ms: 'never' },
  };
  const manifest = path.join(root, 'runfader.json');
  await fs.writeFile(manifest, JSON.stringify({ services: { worker, stack: { depends_on: ['worker'] } } }));
  const [run] = await call('up', 'stack');
  const pending = await server.tool('stop', { target: run.id });
  assert.equal(pending.status, 'stopping');
  assert.ok(pending.stop_requested_ms);
  await output(call, run.id, /draining worker/);
  await server.tool('stop', { target: run.id });
  const still = await server.tool('wait', { target: run.id, timeout: 1 });
  assert.equal(still.status, 'stopping');
  assert.equal((await server.tool('ps', { active_only: true }))[0].id, run.id);
  await assert.rejects(call('run-task', 'worker'), /stopping/);
  assert.equal(await fs.readFile(path.join(root, 'work', 'requests'), 'utf8'), run.id + ' ' + run.pid + ' original\n');
  const side = await call('run', '--name', 'side', '--', process.execPath, '-e', 'console.log(123)');
  assert.equal((await call('wait', side.id)).exit_code, 0);
  await call('pin', run.id);
  const denied = await server.request('tools/call', { name: 'stop', arguments: { target: run.id, force: true } });
  assert.match(denied.content[0].text, /pinned/);
  await call('unpin', run.id);

  // This generation keeps its original rule. Its successor picks up the edited manifest.
  worker.shutdown = { force_after_ms: 0 };
  await fs.writeFile(manifest, JSON.stringify({ services: { worker, stack: { depends_on: ['worker'] } } }));
  const restarting = server.tool('restart', { target: run.id });
  await pause(100);
  await server.tool('stop', { target: run.id, force: true });
  const next = await restarting;
  assert.notEqual(next.id, run.id);
  assert.equal((await call('wait', run.id)).stop_method, 'forced');
  assert.equal((await server.tool('ps', { target: next.id, detail: true })).previous, run.id);
  assert.equal((await call('down', 'stack'))[0].id, next.id);
  assert.equal((await call('wait', next.id)).stop_method, 'forced');
});

test('group shutdown preserves dependency order while a helper fails and a worker drains', { timeout: 20000 }, async (t) => {
  const { root, call } = await fixture(t);
  const idle = [process.execPath, '-e', 'setInterval(()=>{},1000)'];
  const services = {
    db: { argv: idle },
    worker: { argv: idle, depends_on: ['db'], shutdown: { argv: [process.execPath, '-e', 'process.exit(13)'], force_after_ms: 'never' } },
    second: { argv: idle },
  };
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services }));
  const [db, worker] = await call('up', 'worker');
  const down = call('down', 'worker');
  let waiting;
  for (let i = 0; i < 60; i++) {
    waiting = await call('wait', worker.id, '--timeout', '0');
    if (waiting.error) break;
    await pause(50);
  }
  assert.match(waiting.error, /13/);
  assert.equal(waiting.status, 'stopping');
  assert.equal((await call('wait', db.id, '--timeout', '0')).status, 'running');
  await assert.rejects(call('up', 'worker'), /changing/);
  await assert.rejects(call('restart', db.id), /taken down/);
  const [other] = await call('up', 'second');
  await call('stop', worker.id, '--force');
  assert.deepEqual((await down).map((r) => r.id), [worker.id, db.id]);
  assert.deepEqual(await call('groups'), ['second']);
  assert.equal((await call('down', 'second'))[0].id, other.id);
});

test('a surviving descendant keeps its generation stopping after its parent exits', { timeout: 12000 }, async (t) => {
  const { root, call } = await fixture(t, { RUNFADER_TEST_NODE: process.execPath });
  await fs.writeFile(path.join(root, 'draining-listener.cjs'), `
    const server = require('node:net').createServer().listen(0, '127.0.0.1', () => {
      console.log('port=' + server.address().port);
    });
  `);
  const parent = [
    "const child=require('node:child_process').spawn(process.execPath, ['draining-listener.cjs'], {stdio:'inherit'});",
    "console.log('child=' + child.pid);",
    "setInterval(()=>{if(require('node:fs').existsSync('exit-parent'))process.exit(0)},40);",
  ].join('\n');
  // libuv's own Windows job can end a Node launcher's children when it exits.
  // Use a foreground launcher that deliberately leaves its descendant running.
  const argv = process.platform === 'win32' ? [
    'powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
    "$p = [Diagnostics.ProcessStartInfo]::new($env:RUNFADER_TEST_NODE, 'draining-listener.cjs'); $p.UseShellExecute = $false; $c = [Diagnostics.Process]::Start($p); Write-Output ('child=' + $c.Id); while (!(Test-Path -LiteralPath 'exit-parent')) { Start-Sleep -Milliseconds 40 }",
  ] : [process.execPath, '-e', parent];
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services: { tree: {
    argv,
    shutdown: { argv: [process.execPath, '-e', "require('node:fs').writeFileSync('exit-parent','yes')"], force_after_ms: 'never' },
  } } }));
  const [r] = await call('up', 'tree');
  const child = Number((await output(call, r.id, /child=\d+/)).match(/child=(\d+)/)[1]);
  const port = Number((await output(call, r.id, /port=\d+/)).match(/port=(\d+)/)[1]);
  await call('stop', r.id, '--no-wait');
  assert.equal((await call('wait', r.id, '--timeout', '1')).status, 'stopping');
  assert.throws(() => process.kill(r.pid, 0), { code: 'ESRCH' });
  assert.doesNotThrow(() => process.kill(child, 0));
  if (['win32', 'linux'].includes(process.platform)) {
    assert.deepEqual((await call('ps', r.id)).ports, [port]);
  }
  assert.equal((await call('stop', r.id, '--force')).stop_method, 'forced');
  if (process.platform === 'linux') {
    const stat = await fs.readFile('/proc/' + child + '/stat', 'utf8').catch(() => '');
    assert.ok(!stat || /\) [ZX] /.test(stat));
  } else {
    assert.throws(() => process.kill(child, 0), { code: 'ESRCH' });
  }
});

test('custom shutdown finishes gracefully only when the service actually exits', async (t) => {
  const { root, call } = await fixture(t);
  const worker = {
    argv: [process.execPath, '-e', "setInterval(()=>{if(require('node:fs').existsSync('drain'))process.exit(0)},100)"],
    shutdown: { argv: [process.execPath, '-e', "require('node:fs').writeFileSync('drain','yes')"], force_after_ms: 'never' },
  };
  await fs.writeFile(path.join(root, 'runfader.json'), JSON.stringify({ services: { worker } }));
  const [run] = await call('up', 'worker');
  await call('stop', run.id, '--no-wait');
  const final = await call('wait', run.id, '--timeout', '5');
  assert.equal(final.stop_method, 'graceful');
  assert.equal(final.exit_code, 0);
});

test('restart restores original environment and cwd across clients, legacy paths resolve to the same store', async (t) => {
  const { root, env, invoke, call } = await fixture(t);
  const initial = {
    ...env,
    VIRTUAL_ENV: 'original venv',
    RUNFADER_TEST_CUSTOM: 'original-secret-canary',
  };
  delete initial.RUNFADER_TEST_ADDED;
  const r = await invoke(
    initial,
    'run',
    '--name',
    'env',
    '--',
    process.execPath,
    '-e',
    "console.log([process.env.VIRTUAL_ENV,process.env.RUNFADER_TEST_CUSTOM==='original-secret-canary',!!process.env.RUNFADER_TEST_ADDED].join('|'))",
  );
  await call('wait', r.id);
  const result = await invoke(
    { ...env, VIRTUAL_ENV: 'other', RUNFADER_TEST_ADDED: '1' },
    '--agent',
    'restart',
    r.id,
  );
  await call('wait', result.id);
  assert.equal(
    (await call('logs', result.id)).text.trim(),
    'original venv|true|false',
  );
  assert.equal(result.cwd, root);
  assert.equal(result.previous, r.id);
  if (process.platform === 'win32') {
    const dir = path.join(await call('location'), result.id);
    const blob = await fs.readFile(path.join(dir, 'environment.bin'));
    assert.ok(!blob.includes(Buffer.from('original-secret-canary')));
    const state = JSON.parse(
      await fs.readFile(path.join(dir, 'state.json'), 'utf8'),
    );
    state.cwd = '\\\\?\\' + root;
    await fs.writeFile(path.join(dir, 'state.json'), JSON.stringify(state));
    assert.equal((await call('wait', 'env')).cwd, root);
  }
});
test('MCP remains responsive during wait, plain byte cursors survive split ANSI and rotation', async (t) => {
  const f = await fixture(t, { RUNFADER_LOG_SEGMENT_BYTES: '4096' });
  const { call } = f,
    s = mcp(t, f);
  await s.init();
  const runner = await call(
    'run',
    '--',
    process.execPath,
    '-e',
    "console.log('ready');setInterval(()=>{},9999)",
  );
  const wait = s.tool('wait', { target: runner.id, timeout: 10 });
  await pause(80);
  const start = Date.now();
  await s.request('ping', {});
  await s.tool('ps', { target: runner.id });
  assert.ok(Date.now() - start < 2000);
  await s.tool('stop', { target: runner.id });
  assert.equal((await wait).status, 'stopped');
  const text =
    'z'.repeat(8188) +
    '\x1b]0;supersensitive title\x07' +
    'AB\x1b[32mready\x1b[0mC🚀D';
  const row = await call(
    'run',
    '--',
    process.execPath,
    '-e',
    'process.stdout.write(' + JSON.stringify(text) + ')',
  );
  await call('wait', row.id);
  let page = await s.tool('logs', { target: row.id, cursor: 0, max_bytes: 4 });
  assert.equal(page.cursor, 4096);
  assert.equal(page.truncated_before, 4096);
  let cursor = 8188,
    got = '';
  do {
    page = await s.tool('logs', { target: row.id, cursor, max_bytes: 4 });
    assert.ok(page.next_cursor > cursor);
    cursor = page.next_cursor;
    got += page.text;
  } while (page.more);
  assert.equal(got, 'ABreadyC🚀D');
  assert.equal(cursor, Buffer.byteLength(text));
  assert.match((await call('logs', row.id)).text, /\x1b\[32m/);
  const dir = path.join(await call('location'), row.id);
  const segs = (await fs.readdir(dir)).filter(
    (n) => n === 'output.log' || n.startsWith('segment-'),
  );
  assert.equal(segs.length, 2);
  const bytes = (
    await Promise.all(
      segs.map(async (n) => (await fs.stat(path.join(dir, n))).size),
    )
  ).reduce((a, b) => a + b);
  assert.ok(bytes <= 8192);
});
test('automatic retention includes legacy records and keeps pinned legacy runs', async (t) => {
  const { call } = await fixture(t, { RUNFADER_HISTORY_LIMIT: '0' });
  const loc = await call('location');
  const cmd = [process.execPath, '-e', 'console.log("done")'];
  const old = await call('run', '--name', 'old', '--', ...cmd);
  await call('wait', old.id);
  const legacy = await call('run', '--name', 'legacy', '--', ...cmd);
  await call('wait', legacy.id);
  await fs.unlink(path.join(loc, legacy.id, 'environment.bin'));
  const pinned = await call('run', '--name', 'kept', '--', ...cmd);
  await call('wait', pinned.id);
  await fs.unlink(path.join(loc, pinned.id, 'environment.bin'));
  await call('pin', pinned.id);
  await fs.utimes(
    path.join(loc, 'lookup', 'retention'),
    new Date(0),
    new Date(0),
  );
  const r = await call(
    'run',
    '--name',
    'indexed',
    '--',
    process.execPath,
    '-e',
    'setInterval(()=>{},1000)',
  );
  assert.deepEqual((await call('ps')).map(s => s.id).sort(), [pinned.id, r.id].sort());
  await assert.rejects(fs.stat(path.join(loc, old.id)), { code: 'ENOENT' });
  await assert.rejects(fs.stat(path.join(loc, legacy.id)), { code: 'ENOENT' });
  const history = path.join(loc, pinned.id, 'state.json'),
    saved = await fs.readFile(history);
  try {
    await fs.writeFile(history, 'broken unrelated history');
    assert.equal((await call('wait', 'indexed', '--timeout', '0')).id, r.id);
  } finally {
    await fs.writeFile(history, saved);
  }
});
test('history preview and apply keep live, pinned and recorded group runs', async (t) => {
  const { root, env, call } = await fixture(t);
  const cmd = [process.execPath, '-e', 'console.log(42)'];
  const first = await call('run', '--name', 'one', '--', ...cmd);
  await call('wait', first.id);
  const pinned = await call('run', '--name', 'two', '--', ...cmd);
  await call('wait', pinned.id);
  await call('pin', pinned.id);
  await fs.writeFile(
    path.join(root, 'runfader.json'),
    JSON.stringify({ services: { owned: { argv: cmd } } }),
  );
  const [owned] = await call('up', 'owned');
  await call('wait', owned.id);
  const live = await call(
    'run',
    '--',
    process.execPath,
    '-e',
    'setInterval(()=>{},9999)',
  );
  const laterPinned = await call('run', '--', ...cmd);
  await call('wait', laterPinned.id);
  const preview = await call('prune', '--keep', '0');
  assert.deepEqual(preview.sort(), [first.id, laterPinned.id].sort());
  await call('pin', laterPinned.id);
  const newer = await call('run', '--', ...cmd);
  await call('wait', newer.id);
  assert.equal((await call('wait', 'one')).id, first.id);
  const applying = execute(exe, ['--project', root, '--json', 'prune', '--keep', '0', '--apply', '--ids-stdin'], {
    env, windowsHide: true,
  });
  applying.child.stdin.end(JSON.stringify(preview));
  assert.deepEqual(JSON.parse((await applying).stdout), [first.id]);
  assert.deepEqual(await call('prune', '--keep', '0', '--apply'), [newer.id]);
  assert.deepEqual(
    (await call('ps')).map((r) => r.id).sort(),
    [live.id, pinned.id, owned.id, laterPinned.id].sort(),
  );
  await assert.rejects(call('logs', 'one'), /no run named/);
});

test(
  'MCP disconnect cancels a successor while the old worker is draining',
  { timeout: 14000 },
  async (t) => {
    const f = await fixture(t),
      agent = mcp(t, f);
    await agent.init();
    await fs.writeFile(
      path.join(f.root, 'runfader.json'),
      JSON.stringify({
        services: {
          worker: {
            argv: idle,
            shutdown: {
              argv: [process.execPath, '-e', 'console.log("draining")'],
              force_after_ms: 'never',
            },
          },
        },
      }),
    );
    const [worker] = await agent.tool('up', { service: 'worker', stop_with_session: true });
    const request = agent.tool('restart', { target: worker.id }).then(
      () => null,
      (e) => e,
    );
    await output(f.call, worker.id, /draining/);
    const closed = agent.close();
    assert.match((await request)?.message || '', /cancelled/);
    await closed;
    assert.equal((await f.call('ps', worker.id)).status, 'stopping');
    await f.call('stop', worker.id, '--force');
    assert.deepEqual(
      (await f.call('ps')).map((r) => r.id),
      [worker.id],
    );
  },
);

test('MCP exposes diagnostics and lease-aware previews; adopted runs outlive unpin, TTL and EOF', async (t) => {
  const f = await fixture(t),
    agent = mcp(t, f),
    other = mcp(t, f);
  await Promise.all([agent.init(), other.init()]);
  await fs.writeFile(
    path.join(f.root, 'runfader.json'),
    JSON.stringify({ services: { api: { argv: idle }, dev: { depends_on: ['api'] } } }),
  );
  const [api] = await agent.tool('up', {
    service: 'dev',
    ttl: 1,
    stop_with_session: true,
    reason: 'demo',
  });
  assert.equal((await agent.tool('explain', { target: api.id })).run.reason, 'demo');
  assert.equal((await agent.tool('doctor', {})).ok, true);
  assert.equal((await agent.tool('health', { target: api.id })).ready, null);
  const blocked = await other.tool('down', { service: 'dev', plan: true });
  assert.equal(blocked.can_apply, false);
  assert.match(blocked.steps[0].blocked, /belongs to session/);
  const allowed = await agent.tool('down', { service: 'dev', plan: true });
  assert.equal(allowed.steps[0].action, 'stop');
  await f.call('adopt', api.id);
  await assert.rejects(
    agent.tool('down', { service: 'dev', expect: allowed.token }),
    /plan changed/,
  );
  await f.call('unpin', api.id);
  await agent.close();
  await pause(1350);
  const run = await f.call('ps', api.id);
  assert.equal(run.status, 'running');
  assert.equal(run.lifetime, undefined);
  assert.equal(run.actor, 'human');
  assert.equal(run.adopted.owner, api.owner);
  assert.deepEqual(await f.call('stop-agent-runs', '--owner', api.owner), { requested: 0 });
  assert.deepEqual(await other.tool('down', { service: 'dev' }), []);
});

test('MCP temporary runs never automatically retry a failed child', async (t) => {
  const f = await fixture(t),
    agent = mcp(t, f);
  await agent.init();
  const argv = [process.execPath, '-e', 'process.exit(20)'];
  await fs.writeFile(
    path.join(f.root, 'runfader.json'),
    JSON.stringify({ services: { test: { argv, restart_on_failure: { delay_ms: 100 } } } }),
  );
  const [run] = await agent.tool('up', { service: 'test', ttl: 15 });
  const done = await f.call('wait', run.id);
  assert.equal(done.status, 'failed');
  assert.equal(done.recovery, undefined);
});

test('discovery is passive, shared by MCP and CLI, and keeps explicit tasks and services', async (t) => {
  const f = await fixture(t);
  const agent = mcp(t, f);
  await agent.init();
  const put = (name, data) =>
    fs.writeFile(path.join(f.root, name), typeof data === 'string' ? data : JSON.stringify(data));
  await fs.mkdir(path.join(f.root, '.vscode'));
  await put('.vscode/tasks.json', {
    tasks: [{ type: 'process', command: process.execPath, args: ['-v'], label: 'npm: covered' }],
  });
  await put('runfader.json', { services: { web: { argv: idle } } });
  await put('runfader.map.json', { nodes: { web: { task: 'npm: start' } } });
  await put('package.json', {
    scripts: {
      'dev:ui': 'node -v',
      covered: 'exit 2',
      start: 'exit 3',
      '--help': 'echo ignored',
      'a&b': 'echo ignored',
    },
  });
  await put(
    'pyproject.toml',
    '[project.scripts]\nhello = "app:main"\n[tool.poetry.scripts]\ncli = "app:run"\n[tool.poe.tasks]\ncheck = "pytest"',
  );
  await put(
    'Makefile',
    'DANGER := $(shell touch DONT_RUN)\n.PHONY: clean\nall build: deps\n\t@echo ignored: label\n%.o: %.c\n.SECONDARY:\n',
  );
  await put(
    'compose.yaml',
    'name: example\nservices:\n  web: &common\n    image: nginx\n  "worker":\n    <<: *common\n    command: echo hello\n',
  );
  await put('compose.override.yml', 'services: { db: {image: postgres} }');
  const page = await f.call('list-tasks');
  const { tasks } = page;
  assert.equal(page.warning, undefined);
  assert.deepEqual((await agent.tool('list_tasks', {})).tasks, tasks);
  const find = (name) => tasks.find((t) => t.name === name);
  assert.equal(find('npm: covered').source, 'tasks.json');
  assert.equal(find('npm: start').service, 'web');
  assert.equal(find('npm: dev:ui').source, 'package.json');
  assert.equal(find('npm: --help'), undefined);
  assert.equal(find('npm: a&b'), undefined);
  assert.deepEqual(find('python: hello').argv.slice(-3), ['hello', 'app', 'main']);
  assert.deepEqual(find('poetry: cli').argv, ['poetry', 'run', 'cli']);
  assert.deepEqual(find('poe: check').argv, ['poe', 'check']);
  assert.deepEqual(
    tasks.filter((t) => t.name.startsWith('make: ')).map((t) => t.name),
    ['make: all', 'make: build', 'make: clean'],
  );
  for (const id of ['worker', 'web', 'db'])
    assert.deepEqual(find('compose: ' + id).argv, [
      'docker',
      'compose',
      '-f',
      'compose.yaml',
      '-f',
      'compose.override.yml',
      'up',
      id,
    ]);
  assert.equal((await f.call('list-tasks', '--query', 'pyproject.toml')).total, 3);
  assert.deepEqual(await f.call('ps'), []);
  await assert.rejects(fs.access(path.join(f.root, 'DONT_RUN')));
  await put('package.json', { packageManager: 'pnpm@9.0.0', scripts: { build: 'echo hello' } });
  assert.ok((await f.call('list-tasks')).tasks.some((t) => t.name === 'pnpm: build'));
});
test('discovered commands run in the project root and expose logs through MCP', async (t) => {
  const f = await fixture(t),
    agent = mcp(t, f);
  await agent.init();
  await fs.writeFile(
    path.join(f.root, 'package.json'),
    JSON.stringify({ scripts: { smoke: 'node smoke.cjs' } }),
  );
  await fs.writeFile(path.join(f.root, 'smoke.cjs'), "console.log('package-ok')");
  await fs.writeFile(
    path.join(f.root, 'pyproject.toml'),
    '[project.scripts]\nhello = "app:main"\n',
  );
  await fs.mkdir(path.join(f.root, 'src'));
  await fs.writeFile(path.join(f.root, 'src', 'app.py'), "def main():\n    print('python-ok')\n");
  await fs.writeFile(path.join(f.root, 'Makefile'), 'verify:\n\t@echo make-ok\n');
  const cases = [
    ['npm: smoke', 'package-ok'],
    ['python: hello', 'python-ok'],
  ];
  if (process.platform === 'linux') cases.push(['make: verify', 'make-ok']);
  for (const [name, marker] of cases) {
    const {
      runs: [r],
    } = await agent.tool('run_task', { name });
    const done = await f.call('wait', r.id, '--timeout', '6');
    const text = (await f.call('logs', r.id)).text;
    assert.equal(done.exit_code, 0, text);
    assert.ok(text.includes(marker), text);
  }
});
test('discovery isolates parse failures without echoing private manifest contents', async (t) => {
  const f = await fixture(t);
  await fs.writeFile(path.join(f.root, 'pyproject.toml'), '[broken-private-token');
  await fs.writeFile(path.join(f.root, 'package.json'), '{bad');
  await fs.writeFile(path.join(f.root, 'docker-compose.yml'), 'services: [');
  await fs.writeFile(path.join(f.root, 'Makefile'), 'help:\n\t@echo hello\n');
  const result = await f.call('list-tasks');
  assert.match(result.warning, /package.json/);
  assert.match(result.warning, /pyproject.toml/);
  assert.match(result.warning, /Compose/);
  assert.doesNotMatch(result.warning, /private-token/);
  assert.equal(result.tasks[0].name, 'make: help');
});

test(
  'stats samples the verified process tree without counting the supervisor, excludes history and respects IDs',
  { skip: !['win32', 'linux'].includes(process.platform) },
  async (t) => {
    const f = await fixture(t);
    const agent = mcp(t, f);
    await agent.init();
    assert.deepEqual((await f.call('stats')).runs, []);
    const hog =
      "global.data=Buffer.alloc(24*1024*1024, 3);console.log('child-ready');const until=Date.now()+15000;while(Date.now()<until){Math.sqrt(Date.now())}";
    const parent =
      "require('child_process').spawn(process.execPath,['-e'," +
      JSON.stringify(hog) +
      "],{stdio:'inherit'});setTimeout(()=>{},18000)";
    const busy = await f.call('run', '--name', 'api', '--', process.execPath, '-e', parent);
    const quiet = await f.call('run', '--name', 'web', '--', ...idle);
    await output(f.call, busy.id, /child-ready/);
    const stats = await agent.tool('stats', {});
    assert.ok(stats.sample_ms >= 200 && stats.sample_ms < 5000);
    const api = stats.runs.find((r) => r.id === busy.id);
    assert.equal(api.processes, 2);
    assert.equal(api.pid, busy.pid);
    assert.ok(api.cpu_percent > 0, JSON.stringify(api));
    assert.ok(api.rss_bytes > 24 * 1024 * 1024, JSON.stringify(api));
    assert.equal(stats.runs.find((r) => r.id === quiet.id).processes, 1);
    const single = await f.call('stats', 'api');
    assert.equal(single.runs.length, 1);
    assert.equal(single.runs[0].id, busy.id);
    await f.call('stop', busy.id, '--force');
    const done = await agent.tool('stats', { target: busy.id });
    assert.equal(done.runs[0].cpu_percent, null);
    assert.equal(done.runs[0].rss_bytes, null);
    assert.deepEqual(
      (await f.call('stats')).runs.map((r) => r.id),
      [quiet.id],
    );
    await assert.rejects(agent.tool('stats', { target: 'unknown' }));
  },
);

test('check returns one bounded result, keeps the full log and never launches invalid requests', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  const hello = await s.init();
  const specs = await s.request('tools/list', {});
  assert.deepEqual(
    specs.tools.map((t) => t.name).sort(),
    require('../mcpb/manifest.json')
      .tools.map((t) => t.name)
      .sort(),
  );
  assert.equal(hello.serverInfo.version, require('../mcpb/manifest.json').version);
  assert.ok(hello.instructions.length < 300);
  await fs.writeFile(
    path.join(f.root, 'runfader.json'),
    JSON.stringify({ services: { api: { argv: idle } } }),
  );
  for (const args of [
    {},
    { argv: idle, timeout: 121 },
    { task: 'api' },
    { argv: idle, task: 'api' },
    { argv: idle, cwd: '..' },
    { argv: idle, unknown: true },
  ]) {
    await assert.rejects(s.tool('check', args));
  }
  assert.deepEqual(await f.call('ps'), []);
  const ok = await s.tool('check', {
    argv: [process.execPath, '-e', 'console.log("done")'],
    reason: 'check ok',
  });
  assert.deepEqual(ok, { id: ok.id, exit_code: 0 });
  assert.equal((await f.call('ps', ok.id)).reason, 'check ok');
  const msg = 'ERROR cart.test.js:42 expected 3 items, got 2';
  const failed = await s.tool('check', {
    argv: [
      process.execPath,
      '-e',
      "console.log('" + msg + "');console.log('PASS next\\n'.repeat(500));process.exitCode=7",
    ],
  });
  assert.deepEqual(failed, { id: failed.id, exit_code: 7, error: msg });
  assert.ok((await f.call('logs', failed.id)).text.includes('PASS next'));
  const long = await s.tool('check', {
    argv: [process.execPath, '-e', "console.log('😃'.repeat(5000));process.exitCode=11"],
  });
  assert.ok(Buffer.byteLength(long.error) <= 515);
  const timeout = await s.tool('check', { argv: idle, timeout: 0 });
  assert.equal(timeout.timeout, true);
  assert.equal((await f.call('ps', timeout.id)).status, 'running');
  await f.call('stop', timeout.id, '--force');
  await fs.writeFile(
    path.join(f.root, 'package.json'),
    JSON.stringify({ scripts: { smoke: 'node -v' } }),
  );
  const task = await s.tool('check', { task: 'npm: smoke' });
  assert.equal(task.exit_code, 0);
  assert.equal((await f.call('check', '--task', 'npm: smoke')).exit_code, 0);
  await assert.rejects(
    execute(
      exe,
      [
        '--project',
        f.root,
        '--json',
        'check',
        '--',
        process.execPath,
        '-e',
        "console.log('plain failure');process.exitCode=9",
      ],
      { env: f.env, windowsHide: true },
    ),
    (err) => err.code === 9 && JSON.parse(err.stdout).error === 'plain failure',
  );
});
test('summary counts live runs, suppresses superseded failures and exposes unreadable records', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  await s.init();
  assert.deepEqual(await s.tool('summary', {}), { active: 0, failed: 0 });
  const bad = await f.call(
    'run',
    '--name',
    'worker',
    '--',
    process.execPath,
    '-e',
    'process.exit(6)',
  );
  await f.call('wait', bad.id);
  assert.equal((await s.tool('summary', {})).failed, 1);
  const good = await s.tool('run', { name: 'worker', argv: idle });
  await f.call('pin', good.id);
  const pending = await s.tool('summary', {});
  assert.deepEqual(pending, {
    active: 1,
    failed: 0,
    runs: [{ id: good.id, name: 'worker', agent: true, status: 'running', pinned: true }],
  });
  await s.tool('run', { name: 'api', argv: idle });
  const broken = path.join(await f.call('location'), 'r-1-broken');
  await fs.mkdir(broken);
  await fs.writeFile(path.join(broken, 'state.json'), '{bad');
  const page = await s.tool('summary', { limit: 1 });
  assert.deepEqual(page, await f.call('summary', '--limit', '1'));
  assert.equal(page.unreadable, 1);
  assert.equal(page.omitted, 1);
  assert.equal(page.runs.length, 1);
  await assert.rejects(s.tool('summary', { limit: 0 }));
});
test('wait_group watches recorded IDs after manifest edits and up can wait in one call', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  await s.init();
  const file = path.join(f.root, 'runfader.json');
  const definition = {
    services: {
      worker: { argv: idle },
      tests: {
        argv: [
          process.execPath,
          '-e',
          "setTimeout(()=>{console.log('ERROR bad import');console.log('PASS\\n'.repeat(600));process.exitCode=3},350)",
        ],
      },
      dev: { depends_on: ['worker', 'tests'] },
    },
  };
  await fs.writeFile(file, JSON.stringify(definition));
  await assert.rejects(s.tool('wait_group', { group: 'missing' }), /no recorded/);
  await assert.rejects(s.tool('up', { service: 'dev', wait: 121 }), /wait/);
  assert.deepEqual(await f.call('ps'), []);
  const result = await s.tool('up', { service: 'dev', wait: 8 });
  assert.equal(result.outcome, 'matched');
  assert.equal(result.run.error, 'ERROR bad import');
  assert.equal(result.run.exit_code, 3);
  assert.equal(result.run.name, 'tests');
  assert.equal(result.tail, undefined);
  await fs.writeFile(file, '{}');
  assert.deepEqual(await s.tool('wait_group', { group: 'dev', timeout: 0 }), result);
  assert.equal((await f.call('ps', 'worker')).status, 'running');
  await f.call('down', 'dev');
  await assert.rejects(s.tool('wait_group', { group: 'dev' }), /no recorded/);
  await fs.writeFile(file, JSON.stringify({ services: { worker: { argv: idle } } }));
  assert.deepEqual(await s.tool('up', { service: 'worker', wait: 0 }), { outcome: 'timeout' });
  const first = await f.call('ps', 'worker');
  const waiting = s.tool('wait_group', { group: 'worker', timeout: 8, event: 'exit' });
  await pause(250);
  const next = await f.call('restart', first.id);
  assert.equal((await waiting).run.id, first.id);
  assert.notEqual(first.id, next.id);
  assert.deepEqual(await s.tool('wait_group', { group: 'worker', timeout: 0 }), {
    outcome: 'timeout',
  });
  await f.call('stop', next.id, '--force');
  assert.deepEqual(await s.tool('wait_group', { group: 'worker' }), { outcome: 'all_finished' });
});

test('terminal snapshot strips control codes, shows remarks and does not change run state', async (t) => {
  const f = await fixture(t);
  const run = await f.call(
    '--agent',
    '--session',
    'owner',
    '--reason',
    'Check checkout',
    'run',
    '--name',
    'api',
    '--',
    process.execPath,
    '-e',
    "console.log('\\x1b[31mERROR sample\\x1b[0m\\x1b]0;injection\\x07');setInterval(()=>{},1000)",
  );
  await output(f.call, run.id, /ERROR sample/);
  await f.call('pin', run.id);
  const options = { env: f.env, windowsHide: true, timeout: 14000 };
  const prefix = ['--project', f.root];
  const { stdout } = await execute(exe, [...prefix, 'tui', '--once'], options);
  for (const value of [
    'RUNFADER',
    'Live processes',
    'api',
    'Check checkout',
    'cli-owner',
    'PINNED',
    'ERROR sample',
    'CPU',
    'RAM',
  ])
    assert.ok(stdout.includes(value), value);
  assert.doesNotMatch(stdout, /\x1b|injection/);
  await assert.rejects(execute(exe, [...prefix, 'tui'], options), /interactive terminal/);
  await assert.rejects(execute(exe, [...prefix, '--agent', 'tui'], options), /developer/);
  await assert.rejects(execute(exe, [...prefix, '--json', 'ui'], options), /summary or ps/);
  const kept = await f.call('ps', run.id);
  assert.equal(kept.pid, run.pid);
  assert.ok(kept.pinned);
});
test('terminal demo stays isolated from the selected project and retires its own processes', async (t) => {
  const f = await fixture(t);
  const real = await f.call('run', '--name', 'worker', '--', ...idle);
  const dir = path.join(f.root, 'temp');
  await fs.mkdir(dir);
  const options = {
    env: { ...f.env, TMPDIR: dir, TMP: dir, TEMP: dir },
    windowsHide: true,
    timeout: 25000,
  };
  const unchanged = await fs.readdir(f.root);
  const { stdout } = await execute(exe, ['--project', f.root, 'tui', '--demo', '--once'], options);
  for (const value of ['2 active', 'worker', 'preview', 'DEMO', 'heartbeat'])
    assert.ok(stdout.includes(value), stdout);
  assert.deepEqual(await fs.readdir(dir), []);
  assert.deepEqual(await fs.readdir(f.root), unchanged);
  assert.deepEqual(
    (await f.call('ps', '--active-only')).map((r) => r.id),
    [real.id],
  );
  assert.equal((await f.call('ps', real.id)).pid, real.pid);
});

test(
  'deep compound tasks are iterative during discovery, validation and execution',
  { timeout: 30000 },
  async (t) => {
    const f = await fixture(t),
      s = mcp(t, f);
    await s.init();
    const file = path.join(f.root, '.vscode', 'tasks.json');
    await fs.mkdir(path.dirname(file));
    const tasks = Array.from({ length: 1600 }, (_, i) => ({
      label: 'dep' + i,
      dependsOn: 'dep' + (i + 1),
    }));
    tasks.push({
      label: 'dep1600',
      type: 'process',
      command: process.execPath,
      args: ['-e', "console.log('deep-ok')"],
    });
    await fs.writeFile(file, JSON.stringify({ tasks }));
    const listed = await s.tool('list_tasks', { query: 'dep0' });
    assert.equal(listed.tasks.length, 1);
    assert.equal(listed.tasks[0].unavailable, undefined);
    const end = await s.tool('check', { task: 'dep0', timeout: 12 });
    assert.equal(end.exit_code, 0, JSON.stringify(end));
    assert.match((await f.call('logs', end.id)).text, /deep-ok/);
    tasks[1599].dependsOn = 'dep100';
    await fs.writeFile(file, JSON.stringify({ tasks }));
    assert.match((await s.tool('list_tasks', { query: 'dep0' })).tasks[0].unavailable, /cycle/);
    await assert.rejects(s.tool('check', { task: 'dep0' }), /cycle/);
    await s.request('ping', {});
  },
);

test('compound tasks share a single dependency, drain parallel siblings and stop a failed sequence', async (t) => {
  const f = await fixture(t);
  await fs.mkdir(path.join(f.root, '.vscode'));
  const step = (label, script, deps = []) => ({
    label,
    dependsOn: deps,
    type: 'process',
    command: process.execPath,
    args: ['-e', script],
  });
  const tasks = [
    step('shared', "require('fs').appendFileSync('calls','S')"),
    step('first', "require('fs').appendFileSync('calls','A');process.exitCode=9", ['shared']),
    step('second', "setTimeout(()=>require('fs').appendFileSync('calls','B'),250)", ['shared']),
    step('skipped', "require('fs').appendFileSync('calls','C')"),
    { label: 'parallel', dependsOn: ['first', 'second', 'shared'] },
    { label: 'gate', dependsOn: ['parallel', 'skipped'], dependsOrder: 'sequence' },
  ];
  await fs.writeFile(path.join(f.root, '.vscode', 'tasks.json'), JSON.stringify({ tasks }));
  const [run] = (await f.call('run-task', 'gate')).runs;
  const done = await f.call('wait', run.id, '--timeout', '10');
  assert.equal(done.exit_code, 9);
  assert.match(await fs.readFile(path.join(f.root, 'calls'), 'utf8'), /^S(AB|BA)$/);
});

test('the documented npm command works through the CLI, MCP and task recipes', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  await s.init();
  await fs.mkdir(path.join(f.root, '.vscode'));
  await fs.writeFile(
    path.join(f.root, 'package.json'),
    JSON.stringify({ scripts: { test: 'node -v' } }),
  );
  await fs.writeFile(
    path.join(f.root, '.vscode', 'tasks.json'),
    JSON.stringify({
      tasks: [{ type: 'process', label: 'npm-direct', command: 'npm', args: ['test'] }],
    }),
  );
  for (const check of [
    await f.call('check', '--', 'npm', 'test'),
    await s.tool('check', { argv: ['npm', 'test'] }),
    await s.tool('check', { task: 'npm-direct' }),
  ]) {
    assert.equal(check.exit_code, 0, JSON.stringify(check));
    assert.match((await f.call('logs', check.id)).text, /v\d+\.\d+/);
  }
});

test('up with wait reports an early failure before readiness and skips its dependents', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  await s.init();
  const server = require('node:net').createServer().listen(0, '127.0.0.1');
  await require('node:events').once(server, 'listening');
  const port = server.address().port;
  await new Promise((resolve) => server.close(resolve));
  await fs.writeFile(
    path.join(f.root, 'runfader.json'),
    JSON.stringify({
      services: {
        api: {
          argv: [process.execPath, '-e', "console.log('ERROR setup failed');process.exitCode=19"],
          ready_tcp: port,
          ports: [port],
        },
        app: { depends_on: ['api'], argv: idle },
      },
    }),
  );
  const result = await s.tool('up', { service: 'app', wait: 2 });
  assert.equal(result.outcome, 'matched');
  assert.equal(result.run.name, 'api');
  assert.equal(result.run.exit_code, 19);
  assert.match(result.run.error, /setup failed/);
  assert.deepEqual(
    (await f.call('ps')).map((r) => r.id),
    [result.run.id],
  );
  assert.deepEqual(await s.tool('wait_group', { group: 'app', timeout: 0 }), result);
  await f.call('down', 'app');
});

test('summary favors active runs and resolves the same unnamed check after a successful retry', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  await s.init();
  const live = await s.tool('run', { name: 'preview', argv: idle });
  const args = {
    argv: [process.execPath, '-e', "process.exitCode=require('fs').existsSync('fixed')?0:8"],
  };
  assert.equal((await s.tool('check', args)).exit_code, 8);
  const page = await s.tool('summary', { limit: 1 });
  assert.equal(page.runs[0].id, live.id);
  assert.equal(page.failed, 1);
  assert.equal(page.omitted, 1);
  await fs.writeFile(path.join(f.root, 'fixed'), '');
  assert.equal((await s.tool('check', args)).exit_code, 0);
  assert.equal((await s.tool('summary', {})).failed, 0);
  assert.equal((await f.call('ps')).length, 3);
});

test('bad log offsets fail a single read without hanging or dropping the MCP connection', async (t) => {
  const f = await fixture(t),
    s = mcp(t, f);
  await s.init();
  const r = await s.tool('check', { argv: [process.execPath, '-v'] });
  const dir = path.join(await f.call('location'), r.id);
  await fs.writeFile(path.join(dir, 'segment-18446744073709551615-0-0.log'), 'fragment');
  await assert.rejects(s.tool('logs', { target: r.id }), /invalid archived log offset/);
  await s.request('ping', {});
  assert.equal((await s.tool('ps', { target: r.id })).status, 'exited');
});
