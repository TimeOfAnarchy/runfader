const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { execFile } = require('node:child_process');
const { once } = require('node:events');
const { setTimeout: delay } = require('node:timers/promises');
const execute = require('node:util').promisify(execFile);
const windows = process.platform === 'win32';
const exe =
  process.env.RUNFADER_TEST_BINARY ||
  path.resolve('target/release/runfader' + (windows ? '.exe' : ''));
const node = (code) => [process.execPath, '-e', code];
const idle = node('setTimeout(()=>{},30000)');
const drain = { argv: node("require('fs').appendFileSync('drains','1')"), force_after_ms: 'never' };

async function until(get, timeout = 5000) {
  const end = Date.now() + timeout;
  do {
    const result = await get();
    if (result) return result;
    await delay(35);
  } while (Date.now() < end);
  throw Error('Timed out waiting for fixture');
}

async function fixture(t, services) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'runfader-check-'));
  const env = {
    ...process.env,
    RUNFADER_STATE_DIR: path.join(root, 'state'),
    RUNFADER_STOP_GRACE_MS: '180',
    RUNFADER_LOG_SEGMENT_BYTES: '4096',
  };
  const write = (file, value = '') => fs.writeFile(path.join(root, file), value);
  const opts = { env, cwd: root, windowsHide: true, timeout: 16000 };
  const call = async (...args) =>
    JSON.parse((await execute(exe, ['--json', '--project', root, ...args], opts)).stdout);
  const dir = await call('location');
  const current = (id) => call('wait', id, '--timeout', '0');
  t.after(async () => {
    for (const id of await fs.readdir(dir)) {
      if (!id.startsWith('r-')) continue;
      const r = await current(id).catch(() => null);
      if (r && ['starting', 'running', 'stopping'].includes(r.status))
        await call('stop', id, '--force');
    }
    await fs.rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 120 });
  });
  if (services) await write('runfader.json', JSON.stringify({ services }));
  const exists = (file) => fs.stat(path.join(root, file)).catch(() => null);
  async function withReader(file, action) {
    const holder = execute(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        "$ErrorActionPreference='Stop'; $f=[IO.File]::Open($env:RF_FILE,'Open','Read','ReadWrite'); try { [IO.File]::WriteAllText((Join-Path $PWD 'locked'),'yes'); $end=[DateTime]::UtcNow.AddSeconds(10); while (!(Test-Path -LiteralPath 'release') -and [DateTime]::UtcNow -lt $end) {Start-Sleep -Milliseconds 50} } finally { $f.Dispose() }",
      ],
      { ...opts, env: { ...env, RF_FILE: file } },
    );
    try {
      await until(() => exists('locked'));
      await action();
    } finally {
      await write('release');
      await holder;
    }
  }
  return { root, dir, env, call, current, write, withReader, exists };
}
test(
  'a busy state file never turns a drain into a kill, including the final receipt',
  { skip: !windows },
  async (t) => {
    const { call, dir, root, withReader, exists, current } = await fixture(t, {
      worker: { argv: idle, shutdown: drain },
    });
    const [r] = await call('up', 'worker');
    await withReader(path.join(dir, r.id, 'state.json'), async () => {
      await call('stop', r.id, '--no-wait');
      await until(() => exists('drains'));
      await delay(1650);
      assert.equal((await current(r.id)).status, 'stopping');
      assert.equal(await fs.readFile(path.join(root, 'drains'), 'utf8'), '1');
      assert.doesNotThrow(() => process.kill(r.pid, 0));
      assert.equal((await call('stop', r.id, '--force')).stop_method, 'forced');
    });
    assert.equal((await current(r.id)).status, 'stopped');
  },
);
test(
  'a locked previous segment does not break rotation or termination',
  { skip: !windows },
  async (t) => {
    const { call, dir, withReader, write, current } = await fixture(t);
    const r = await call(
      'run',
      '--',
      ...node(
        "const fs=require('fs');process.stdout.write('a'.repeat(4097));const t=setInterval(()=>{if(fs.existsSync('next')){clearInterval(t);process.stdout.write('b'.repeat(4096)+'ok')}},30);setTimeout(()=>{},25000)",
      ),
    );
    const segment = path.join(dir, r.id, 'segment-0-0-0.log');
    await until(() => fs.stat(segment).catch(() => null));
    await withReader(segment, async () => {
      await write('next');
      const page = await until(async () => {
        const p = await call('logs', r.id, '--cursor', '0');
        return p.text.endsWith('ok') && p;
      });
      assert.equal(page.truncated_before, 4096);
      assert.equal(page.next_cursor, 8195);
      assert.equal((await current(r.id)).status, 'running');
    });
    assert.equal((await call('stop', r.id, '--force')).status, 'stopped');
  },
);
test('failed timestamp index leaves raw output and child intact', async (t) => {
  const { call, dir, write, current } = await fixture(t);
  const r = await call(
    'run',
    '--',
    ...node(
      "const t=setInterval(()=>{if(require('fs').existsSync('next')){clearInterval(t);console.log('hello')}},25);setTimeout(()=>{},20000)",
    ),
  );
  await fs.mkdir(path.join(dir, r.id, 'ingest-0.idx'));
  await write('next');
  await until(async () => (await current(r.id)).log_warning);
  assert.equal((await current(r.id)).status, 'running');
  assert.match((await call('logs', r.id)).text, /hello/);
  const stopped = await call('stop', r.id, '--force');
  assert.equal(stopped.log_warning.dropped_bytes, 0);
});
test('failure writing output drains the pipe, counts skipped bytes and resumes', async (t) => {
  const { call, dir, write, current, exists } = await fixture(t);
  const r = await call(
    'run',
    '--',
    ...node(
      "const fs=require('fs');let n=0;setInterval(()=>{if(n===0 && fs.existsSync('next')){n++;process.stdout.write('x'.repeat(262144),()=>fs.writeFileSync('done',''))}if(n===1 &&fs.existsSync('resume')){n++;console.log('recovered')}},25);setTimeout(()=>process.exit(0),20000)",
    ),
  );
  const log = path.join(dir, r.id, 'output.log');
  await fs.unlink(log);
  await fs.mkdir(log);
  await write('next');
  await until(() => exists('done'));
  assert.equal((await current(r.id)).status, 'running');
  await fs.rmdir(log);
  await delay(350);
  await write('resume');
  await until(() => fs.stat(log).catch(() => null));
  await until(async () => (await call('logs', r.id)).text.includes('recovered'));
  const done = await call('stop', r.id, '--force');
  assert.equal(done.log_warning.dropped_bytes, 262144);
  assert.match((await call('logs', r.id)).text, /skipped 262144 bytes/);
});

test('a failed restart preflight leaves the original tree and receipts intact', async (t) => {
  const { call, dir, current } = await fixture(t, {
    db: { argv: idle },
    dev: { depends_on: ['db'] },
  });
  const [db] = await call('up', 'dev');
  const file = path.join(dir, 'groups.json');
  const bytes = await fs.readFile(file);
  await fs.appendFile(file, '?');
  await assert.rejects(call('restart', db.id), /groups.json/);
  assert.equal((await current(db.id)).status, 'running');
  assert.equal((await call('ps')).length, 1);
  await fs.writeFile(file, bytes);
  assert.deepEqual(
    (await call('down', 'dev')).map((r) => r.id),
    [db.id],
  );
});
test(
  'a groups file locked by a reader cannot orphan a replacement',
  { skip: !windows },
  async (t) => {
    const { call, dir, current, withReader } = await fixture(t, {
      db: { argv: idle },
      dev: { depends_on: ['db'] },
    });
    const [db] = await call('up', 'dev');
    await withReader(path.join(dir, 'groups.json'), async () => {
      await assert.rejects(call('restart', db.id), /groups.json/);
      assert.equal((await current(db.id)).status, 'running');
    });
    assert.deepEqual(
      (await call('down', 'dev')).map((r) => r.id),
      [db.id],
    );
    assert.ok((await call('ps')).every((r) => r.status === 'stopped'));
  },
);
test('repairing a dependency restores shutdown order and releases stale IDs', async (t) => {
  const { call } = await fixture(t, {
    db: { argv: idle },
    worker: { argv: idle, depends_on: ['db'] },
    dev: { depends_on: ['worker'] },
  });
  const [db, worker] = await call('up', 'dev');
  await call('stop', db.id, '--force');
  const [replacement, reused] = await call('up', 'dev');
  assert.equal(reused.id, worker.id);
  assert.notEqual(replacement.id, db.id);
  assert.deepEqual(await call('prune', '--keep', '0'), [db.id]);
  assert.deepEqual(
    (await call('down', 'dev')).map((r) => r.id),
    [worker.id, replacement.id],
  );
});
test('overlapping shutdown preserves the database until the last worker exits', async (t) => {
  const { call, current } = await fixture(t, {
    db: { argv: idle },
    alpha: { argv: idle, depends_on: ['db'], shutdown: drain },
    beta: { argv: idle, depends_on: ['db'] },
    third: { depends_on: ['db'] },
  });
  const [db, a] = await call('up', 'alpha');
  const [, b] = await call('up', 'beta');
  const down = call('down', 'alpha');
  await until(async () => (await current(a.id)).status === 'stopping');
  assert.deepEqual(
    (await call('down', 'beta')).map((r) => r.id),
    [b.id],
  );
  assert.equal((await current(db.id)).status, 'running');
  assert.equal((await call('up', 'third'))[0].id, db.id);
  assert.deepEqual(await call('down', 'third'), []);
  await call('stop', a.id, '--force');
  assert.deepEqual(
    (await down).map((r) => r.id),
    [a.id, db.id],
  );
  assert.deepEqual(await call('groups'), []);
});
test('two last owners stop exactly one copy of their shared database', async (t) => {
  const { call } = await fixture(t, {
    db: { argv: idle },
    alpha: { depends_on: ['db'] },
    beta: { depends_on: ['db'] },
  });
  const [db] = await call('up', 'alpha');
  await call('up', 'beta');
  const all = await Promise.all([call('down', 'alpha'), call('down', 'beta')]);
  assert.deepEqual(
    all.flat().map((r) => r.id),
    [db.id],
  );
});
async function ports() {
  const servers = [net.createServer(), net.createServer()];
  await Promise.all(servers.map((s) => once(s.listen(0, '127.0.0.1'), 'listening')));
  const ports = servers.map((s) => s.address().port);
  await Promise.all(servers.map((s) => new Promise((r) => s.close(r))));
  return ports;
}
test('up checks earlier listeners again when the next service becomes ready', async (t) => {
  const [a, b] = await ports();
  const pre =
    "const fs=require('fs'),s=require('net').createServer(c=>c.end());setTimeout(()=>process.exit(0),20000);";
  const { call } = await fixture(t, {
    db: {
      argv: node(
        pre +
          's.listen(' +
          a +
          ",'127.0.0.1');const t=setInterval(()=>{if(fs.existsSync('close')){clearInterval(t);s.close(()=>fs.writeFileSync('closed',''))}},25);",
      ),
      ports: [a],
      ready_tcp: a,
    },
    api: {
      argv: node(
        pre +
          "fs.writeFileSync('close','');const t=setInterval(()=>{if(fs.existsSync('closed')){clearInterval(t);s.listen(" +
          b +
          ",'127.0.0.1')}},25);",
      ),
      ports: [b],
      ready_tcp: b,
      depends_on: ['db'],
    },
    worker: { argv: idle, depends_on: ['api'] },
  });
  await assert.rejects(call('up', 'worker'), /db lost readiness/);
  assert.ok(!(await call('ps')).some((r) => r.name === 'worker'));
});
test(
  'a managed IPv6 listener does not prove readiness for a foreign IPv4 endpoint',
  { skip: !['win32', 'linux'].includes(process.platform) },
  async (t) => {
    const [port] = await ports();
    const { call, exists } = await fixture(t, {
      api: {
        argv: node(
          "const s=require('net').createServer(c=>c.end()).listen(" +
            port +
            ",'::1',()=>require('fs').writeFileSync('ready',''));setTimeout(()=>process.exit(0),20000)",
        ),
        ports: [port],
        ready_tcp: port,
      },
      worker: { argv: idle, depends_on: ['api'] },
    });
    const starting = call('up', 'worker').then(
      () => null,
      (e) => e,
    );
    await until(() => exists('ready'));
    const other = net.createServer((c) => c.end()).listen(port, '127.0.0.1');
    t.after(() => other.close());
    await once(other, 'listening');
    await delay(650);
    await call('stop', 'api', '--force');
    assert.match((await starting)?.message || '', /before readiness/);
    assert.ok(!(await call('ps')).some((r) => r.name === 'worker'));
  },
);

test('corrupt history is diagnosed and protected without hiding other processes', async (t) => {
  const { call, dir, current } = await fixture(t);
  const worker = await call('--agent', 'run', '--name', 'worker', '--', ...idle);
  const bad = 'r-1000000000000-damaged';
  await fs.mkdir(path.join(dir, bad));
  await fs.writeFile(path.join(dir, bad, 'state.json'), '{');
  assert.deepEqual(
    (await call('ps')).map((r) => r.id),
    [worker.id],
  );
  const graph = await call('graph');
  assert.equal(graph.warnings[0].id, bad);
  assert.equal(graph.nodes[0].run.id, worker.id);
  const stopped = await call('stop-agent-runs');
  assert.equal(stopped.requested, 1);
  assert.equal(stopped.skipped[0].id, bad);
  assert.equal((await call('wait', worker.id)).status, 'stopped');
  assert.deepEqual(await call('prune', '--keep', '0', '--apply'), [worker.id]);
  assert.equal(await fs.readFile(path.join(dir, bad, 'state.json'), 'utf8'), '{');
});
test('a live inventory observes new generations, stops and damaged cache files', async (t) => {
  const { call, dir } = await fixture(t);
  const active = async () => (await call('ps', '--active-only')).map((r) => r.id).sort();
  const r = await call('run', '--', ...idle);
  assert.deepEqual(await active(), [r.id]);
  assert.deepEqual(await active(), [r.id]);
  const x = await call('run', '--', ...idle);
  assert.deepEqual(await active(), [x.id, r.id].sort());
  await fs.writeFile(path.join(dir, 'lookup', 'active.json'), '{');
  assert.deepEqual(await active(), [x.id, r.id].sort());
  await call('stop', r.id, '--force');
  assert.deepEqual(await active(), [x.id]);
  await call('stop', x.id, '--force');
  assert.deepEqual(await active(), []);
});
test('prune collects only the final reference to a task recipe', async (t) => {
  const { call, root, write, dir } = await fixture(t);
  await fs.mkdir(path.join(root, '.vscode'));
  await write(
    '.vscode/tasks.json',
    JSON.stringify({
      tasks: [{ label: 'check', type: 'process', command: process.execPath, args: ['-v'] }],
    }),
  );
  const run = async () => {
    const {
      runs: [r],
    } = await call('run-task', 'check');
    assert.equal((await call('wait', r.id)).status, 'exited');
    return r;
  };
  const a = await run(),
    b = await run();
  const recipes = () => fs.readdir(path.join(dir, 'tasks'));
  assert.equal((await recipes()).length, 1);
  assert.deepEqual(await call('prune', '--keep', '1', '--apply'), [a.id]);
  assert.equal((await recipes()).length, 1);
  const c = await call('restart', b.id);
  assert.equal((await call('wait', c.id)).status, 'exited');
  await call('prune', '--keep', '0', '--apply');
  assert.deepEqual(await recipes(), []);
});
test('bulk stop can cancel only a chosen session’s pending restart', async (t) => {
  const { call, current } = await fixture(t, { worker: { argv: idle, shutdown: drain } });
  const agent = (...args) => call('--agent', '--session', 'a', ...args);
  const [worker] = await agent('up', 'worker');
  const restarting = agent('restart', worker.id).then(
    () => null,
    (e) => e,
  );
  await until(async () => (await current(worker.id)).status === 'stopping');
  assert.deepEqual(await call('stop-agent-runs', '--owner', 'cli-b'), { requested: 0 });
  assert.deepEqual(await call('stop-agent-runs', '--owner', 'cli-a'), {
    requested: 0,
    cancelled_restarts: 1,
  });
  assert.match((await restarting)?.message || '', /cancelled by developer/);
  assert.equal((await current(worker.id)).status, 'stopping');
  await call('stop', worker.id, '--force');
  assert.equal((await call('ps')).length, 1);
});

test('reviewing a shutdown reports independent and shared members and guards stale plans', async (t) => {
  const { call, current } = await fixture(t, {
    db: { argv: idle },
    cache: { argv: idle },
    api: { argv: idle, depends_on: ['db', 'cache'] },
    stack: { depends_on: ['api'] },
    tests: { depends_on: ['db'] },
  });
  const cache = await call('run', '--name', 'cache', '--', ...idle);
  const [db, , api] = await call('up', 'stack');
  await call('up', 'tests');
  const plan = await call('down', 'stack', '--plan');
  assert.equal(plan.can_apply, true);
  assert.deepEqual(
    plan.steps.map((s) => [s.name, s.action]),
    [
      ['api', 'stop'],
      ['cache', 'independent'],
      ['db', 'shared'],
    ],
  );
  assert.equal((await current(api.id)).status, 'running');
  const info = await call('explain', 'db');
  assert.deepEqual(info.run.groups, ['stack', 'tests']);
  assert.deepEqual(info.dependents, ['api', 'stack', 'tests']);
  const next = await call('restart', api.id);
  await assert.rejects(call('down', 'stack', '--expect', plan.token), /plan changed/);
  assert.equal((await current(next.id)).status, 'running');
  const latest = await call('explain', 'stack');
  assert.deepEqual(
    (await call('down', 'stack', '--expect', latest.down.token)).map((r) => r.id),
    [next.id],
  );
  for (const r of [db, cache]) assert.equal((await current(r.id)).status, 'running');
});
test('a preview never authorizes a newly exclusive dependency during a long drain', async (t) => {
  const { call, current } = await fixture(t, {
    db: { argv: idle },
    alpha: { argv: idle, depends_on: ['db'], shutdown: drain },
    beta: { depends_on: ['db'] },
  });
  const [db, a] = await call('up', 'alpha');
  await call('up', 'beta');
  const plan = await call('down', 'alpha', '--plan');
  const pending = call('down', 'alpha', '--expect', plan.token).then(
    () => null,
    (e) => e,
  );
  await until(async () => (await current(a.id)).status === 'stopping');
  await call('down', 'beta');
  await call('stop', a.id, '--force');
  assert.match((await pending).message, /plan changed/);
  assert.equal((await current(db.id)).status, 'running');
  assert.deepEqual(
    (await call('down', 'alpha')).map((r) => r.id),
    [db.id],
  );
});
test('HTTP health gates dependents, ignores redirects, bounds slow responses and distinguishes an unprobed process', async (t) => {
  const [port] = await ports();
  const server = node(
    "const fs=require('fs');require('http').createServer((req,res)=>{if(req.url!='/ready'){fs.writeFileSync('wrong','');res.end();return}if(fs.existsSync('slow'))return;res.writeHead(fs.existsSync('ready')?204:302,{Location:'/wrong'});res.end()}).listen(" +
      port +
      ",'127.0.0.1');setTimeout(()=>process.exit(0),25000)",
  );
  const { call, write, exists } = await fixture(t, {
    api: { argv: server, ready_tcp: port, ready_http: { path: '/ready', status: 204 } },
    worker: { argv: idle, depends_on: ['api'] },
  });
  const start = call('up', 'worker');
  const probe = await until(async () => {
    const r = (await call('ps')).find((r) => r.name === 'api');
    if (!r) return;
    const h = await call('health', r.id);
    return h.http_status === 302 && h;
  });
  assert.equal(probe.ready, false);
  assert.equal((await call('ps')).length, 1);
  assert.equal(await exists('wrong'), null);
  await write('ready');
  const [api, worker] = await start;
  assert.deepEqual(api.reserved_ports, [port]);
  const healthy = await call('health', 'api');
  assert.equal(healthy.ready, true);
  assert.equal(healthy.url, 'http://127.0.0.1:' + port);
  assert.equal((await call('health', worker.id)).ready, null);
  await write('slow');
  const slow = await call('health', api.id);
  assert.equal(slow.ready, false);
  assert.ok(slow.elapsed_ms < 2500);
  assert.equal(slow.status, 'running');
});
test('HTTP checks reject non-local targets and invalid status before starting anything', async (t) => {
  for (const ready_http of [
    { path: 'http://example.test/' },
    { path: '//remote' },
    { path: '/ready\r\nHost: test' },
    { path: '/', status: 600 },
  ]) {
    const { call } = await fixture(t, { api: { argv: idle, ready_tcp: 1234, ready_http } });
    await assert.rejects(call('up', 'api'), /ready_http/);
    assert.deepEqual(await call('ps'), []);
  }
});
test('doctor localizes invalid history, manifest directory and conflicting ports without starting services', async (t) => {
  const probe = net.createServer().listen(0, '127.0.0.1');
  t.after(() => probe.close());
  await once(probe, 'listening');
  const { call, dir } = await fixture(t, {
    api: { argv: idle, cwd: 'does-not-exist', ports: [probe.address().port] },
  });
  const bad = path.join(dir, 'r-1000000000000-damaged');
  await fs.mkdir(bad);
  await fs.writeFile(path.join(bad, 'state.json'), '{');
  const result = await call('doctor');
  assert.equal(result.ok, false);
  assert.equal(result.active, 0);
  assert.deepEqual(result.issues.map((i) => i.code).sort(), [
    'missing_cwd',
    'port_unavailable',
    'unreadable_record',
  ]);
  assert.equal(await fs.readFile(path.join(bad, 'state.json'), 'utf8'), '{');
});
test('adoption pins the same generation, preserves history and releases group ownership', async (t) => {
  const { call, current } = await fixture(t, { api: { argv: idle }, dev: { depends_on: ['api'] } });
  const [api] = await call('--agent', '--session', 'a', 'up', 'dev');
  await assert.rejects(call('--agent', 'adopt', api.id), /only humans/);
  const kept = await call('adopt', api.id);
  assert.equal(kept.pid, api.pid);
  assert.equal(kept.adopted.owner, 'cli-a');
  assert.equal(kept.pinned, true);
  assert.equal(kept.actor, 'human');
  await assert.rejects(call('--agent', 'stop', api.id), /pinned/);
  assert.equal((await call('down', 'dev', '--plan')).steps[0].action, 'independent');
  assert.deepEqual(await call('down', 'dev'), []);
  assert.equal((await current(api.id)).status, 'running');
});

test('opt-in recovery preserves identity, output and ports across a failed attempt', async (t) => {
  const [port] = await ports();
  const argv = node(
    "const fs=require('fs');if(!fs.existsSync('once')){fs.writeFileSync('once','');console.log('first attempt');process.exit(7)} const s=require('net').createServer(c=>c.end()).listen(" +
      port +
      ",'127.0.0.1',()=>console.log('second attempt'));setTimeout(()=>process.exit(0),20000)",
  );
  const { call, current } = await fixture(t, {
    worker: { argv, ports: [port], restart_on_failure: { max_retries: 2, delay_ms: 900 } },
    dev: { depends_on: ['worker'] },
  });
  const [first] = await call('--agent', '--session', 'a', 'up', 'dev');
  const gap = await until(async () => {
    const r = await current(first.id);
    return r.recovery.next_retry_ms && r;
  });
  assert.equal(gap.status, 'starting');
  assert.equal(gap.pid, null);
  await assert.rejects(
    call('run', '--name', 'other', '--port', String(port), '--', ...idle),
    /reserved/,
  );
  const live = await until(async () => {
    const r = await call('ps', 'worker');
    return r.ports?.includes(port) && r;
  });
  assert.equal(live.id, first.id);
  assert.equal(live.owner, 'cli-a');
  assert.equal(live.recovery.retries, 1);
  assert.equal(live.recovery.last_exit_code, 7);
  const logs = await call('logs', first.id);
  assert.match(logs.text, /first attempt[\s\S]+Retry 1\/2[\s\S]+second attempt/);
  assert.equal((await call('down', 'dev'))[0].id, first.id);
  assert.equal((await call('ps')).length, 1);
});
test('recovery is bounded and ignores successful exits, rejects invalid policies', async (t) => {
  const argv = node("console.log('start');process.exit(3)");
  const policy = { max_retries: 2, delay_ms: 100 };
  const { call } = await fixture(t, {
    fail: { argv, restart_on_failure: policy },
    ok: { argv: node('process.exit(0)'), restart_on_failure: {} },
    invalid: { argv, ready_tcp: 8010, crossfade_port: 8011, restart_on_failure: {} },
    bad: { argv, restart_on_failure: { max_retries: 100 } },
  });
  const [fail] = await call('up', 'fail');
  const stopped = await call('wait', fail.id, '--timeout', '6');
  assert.equal(stopped.status, 'failed');
  assert.equal(stopped.exit_code, 3);
  assert.equal(stopped.recovery.retries, 2);
  assert.equal((await call('logs', fail.id)).text.match(/^start/gm).length, 3);
  const [ok] = await call('up', 'ok');
  assert.equal((await call('wait', ok.id)).recovery.retries, 0);
  await assert.rejects(call('up', 'invalid'), /without crossfade/);
  await assert.rejects(call('up', 'bad'), /max_retries/);
});
test('stops, group teardown, and pins suppress scheduled attempts', async (t) => {
  const argv = node("require('fs').appendFileSync('starts','x');process.exit(42)");
  for (const action of ['stop', 'down', 'pin']) {
    const { call, current, root } = await fixture(t, {
      worker: { argv, restart_on_failure: { delay_ms: 700 } },
    });
    const [run] = await call('up', 'worker');
    await until(async () => (await current(run.id)).recovery?.next_retry_ms);
    await call(action, 'worker');
    const done = await call('wait', run.id, '--timeout', '3');
    assert.equal(done.status, action === 'pin' ? 'failed' : 'stopped');
    assert.equal(done.recovery.retries, 0);
    assert.equal(await fs.readFile(path.join(root, 'starts'), 'utf8'), 'x');
  }
});
test('HTTP startup waits through a retry and uses the new listener PID', async (t) => {
  const [port] = await ports();
  const argv = node(
    "const fs=require('fs');if(!fs.existsSync('once')){fs.writeFileSync('once','');process.exit(2)}require('http').createServer((req,res)=>res.end('ok')).listen(" +
      port +
      ",'127.0.0.1');setTimeout(()=>process.exit(0),20000)",
  );
  const { call } = await fixture(t, {
    api: {
      argv,
      ready_tcp: port,
      ready_http: { path: '/' },
      restart_on_failure: { delay_ms: 150 },
    },
    ui: { argv: idle, depends_on: ['api'] },
  });
  const [api, ui] = await call('up', 'ui');
  assert.equal(api.recovery.retries, 1);
  assert.equal(ui.status, 'running');
  assert.equal((await call('health', api.id)).ready, true);
});

test('a known unstarted claim can be retired without guessing at a live process', async (t) => {
  const { dir, call } = await fixture(t, { api: { argv: idle } });
  const [old] = await call('up', 'api');
  await call('stop', old.id, '--force');
  const id = 'r-' + Date.now() + '-staged';
  const staging = path.join(dir, id);
  const intent = JSON.parse(await fs.readFile(path.join(dir, old.id, 'intent.json'), 'utf8'));
  await fs.mkdir(staging);
  await fs.writeFile(
    path.join(staging, 'intent.json'),
    JSON.stringify({ ...intent, id, log_path: path.join(staging, 'output.log') }),
  );
  await fs.writeFile(path.join(staging, 'preparing'), '');
  await fs.writeFile(
    path.join(dir, 'groups.json'),
    JSON.stringify({ api: [{ id, owned: true, service: 'api' }] }),
  );
  assert.equal((await call('doctor')).ok, false);
  assert.deepEqual(await call('down', 'api'), []);
  assert.equal((await call('ps', id)).status, 'failed');
  await assert.rejects(call('supervise', id), /already supervised/);
  assert.equal((await call('up', 'api'))[0].status, 'running');
});
test(
  'a busy state file during retry does not kill a healthy replacement',
  { skip: !windows },
  async (t) => {
    const argv = node(
      "const fs=require('fs');if(!fs.existsSync('once')){fs.writeFileSync('once','');process.exit(2)}fs.writeFileSync('pid',String(process.pid));setTimeout(()=>{},18000)",
    );
    const { call, root, dir, current, withReader, exists } = await fixture(t, {
      api: { argv, restart_on_failure: { delay_ms: 1800 } },
    });
    const [first] = await call('up', 'api');
    await until(async () => (await current(first.id)).recovery?.next_retry_ms);
    let pid;
    await withReader(path.join(dir, first.id, 'state.json'), async () => {
      await until(() => exists('pid'));
      pid = Number(await fs.readFile(path.join(root, 'pid'), 'utf8'));
      await delay(1050);
      assert.ok(pid > 0);
      assert.doesNotThrow(() => process.kill(pid, 0));
    });
    await until(async () => (await current(first.id)).pid === pid);
    assert.equal((await call('stop', first.id, '--force')).status, 'stopped');
  },
);

test('the map refreshes cached IDs, newly declared services and damaged group warnings', async (t) => {
  const { call, dir, write } = await fixture(t, { dev: { argv: idle } });
  const [old] = await call('up', 'dev');
  const archived = await call('run', '--name', 'second', '--', ...idle);
  await call('stop', archived.id, '--force');
  const map = () => call('graph');
  assert.equal((await map()).nodes[0].run.id, old.id);
  assert.equal((await map()).nodes.length, 1);
  await write(
    'runfader.json',
    JSON.stringify({ services: { dev: { argv: idle }, second: { argv: idle } } }),
  );
  const expanded = await map();
  assert.equal(expanded.nodes.find((n) => n.id === 'second').run.id, archived.id);
  const next = await call('restart', old.id);
  assert.equal((await map()).nodes.find((n) => n.id === 'dev').run.id, next.id);
  await fs.appendFile(path.join(dir, 'groups.json'), '?');
  const partial = await map();
  assert.equal(partial.nodes.find((n) => n.id === 'dev').run.id, next.id);
  assert.ok(partial.warnings.some((w) => w.id === 'groups.json'));
  assert.ok((await call('doctor')).issues.some((i) => i.code === 'invalid_groups'));
});

test(
  'Linux verifies the private session when a retry survives with a stale PID record',
  { skip: process.platform !== 'linux' },
  async (t) => {
    const argv = node(
      "const fs=require('fs');if(!fs.existsSync('once')){fs.writeFileSync('once','');process.exit(4)}fs.writeFileSync('replacement',JSON.stringify({pid:process.pid,parent:process.ppid}));setInterval(()=>{if(fs.existsSync('leave'))process.exit(0)},40);setTimeout(()=>process.exit(1),20000)",
    );
    const { call, dir, root, write, exists, current } = await fixture(t, {
      worker: { argv, restart_on_failure: { delay_ms: 600 } },
    });
    const [first] = await call('up', 'worker');
    const waiting = await until(async () => {
      const r = await current(first.id);
      return r.recovery.next_retry_ms && r;
    });
    try {
      await until(() => exists('replacement'));
      const child = JSON.parse(await fs.readFile(path.join(root, 'replacement'), 'utf8'));
      const supervisor = JSON.parse(
        await fs.readFile(path.join(dir, first.id, 'socket-scope.json'), 'utf8'),
      );
      assert.equal(child.parent, supervisor.pid);
      assert.ok(child.parent > 1 && child.parent !== process.pid);
      process.kill(child.parent, 'SIGKILL');
      await until(async () => (await current(first.id)).status === 'lost');
      // Simulate the last durable state being either side of the failed attempt.
      for (const stale of [waiting, first]) {
        await fs.writeFile(path.join(dir, first.id, 'state.json'), JSON.stringify(stale));
        await assert.rejects(call('stop', first.id), /recovery session/);
        await assert.rejects(call('up', 'worker'), /recovery session/);
        assert.doesNotThrow(() => process.kill(child.pid, 0));
      }
    } finally {
      await write('leave');
    }
    await until(
      async () => (await call('stop', first.id).catch(() => null))?.stop_method === 'recovered',
    );
  },
);
