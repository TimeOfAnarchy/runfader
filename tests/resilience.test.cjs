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
