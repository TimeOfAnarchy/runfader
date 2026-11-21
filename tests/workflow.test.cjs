const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { execFile, spawn } = require('node:child_process');
const { promisify } = require('node:util');
const { createInterface } = require('node:readline');
const run = promisify(execFile);
const binary =
  process.env.RUNFADER_TEST_BINARY ||
  path.resolve(
    __dirname,
    '../target/release',
    process.platform === 'win32' ? 'runfader.exe' : 'runfader',
  );
const sleeper = [process.execPath, '-e', 'setInterval(()=>{},1000)'];

async function fixture(t) {
  const folder = await fs.mkdtemp(
    path.join(os.tmpdir(), 'Runfader integration '),
  );
  const env = {
    ...process.env,
    RUNFADER_STATE_DIR: path.join(folder, 'state'),
  };
  const call = async (...args) =>
    JSON.parse(
      (
        await run(binary, ['--json', '--project', folder, ...args], {
          env,
          windowsHide: true,
        })
      ).stdout,
    );
  t.after(async () => {
    for (const r of await call('ps'))
      if (r.status === 'running') await call('stop', r.id);
    await fs.rm(folder, {
      recursive: true,
      force: true,
      maxRetries: 6,
      retryDelay: 100,
    });
  });
  return { folder, env, call };
}

test('detached command, exact arguments, stderr, exit status and cursor survive CLI exit', async (t) => {
  const { call } = await fixture(t);
  const arg = 'путь c пробелами & $x';
  const r = await call(
    'run',
    '--',
    process.execPath,
    '-e',
    'console.log(process.argv[1]);console.error("stderr");setTimeout(()=>process.exit(7),80)',
    arg,
  );
  const end = await call('wait', r.id);
  assert.equal(end.exit_code, 7);
  const page = await call('logs', r.id, '--cursor', '0');
  assert.match(page.text, /путь c пробелами & \$x/);
  assert.match(page.text, /stderr/);
  assert.equal(
    (await call('logs', r.id, '--cursor', String(page.next_cursor))).text,
    '',
  );
  await assert.rejects(
    call('run', '--', 'no-such-runfader-test-executable'),
    /starting/,
  );
  assert.ok((await call('ps')).some((r) => r.status === 'failed' && r.error));
});

test('concurrent launches converge; restart respects pin and preserves previous run; stop kills descendants', async (t) => {
  const { call } = await fixture(t);
  const argv = [
    process.execPath,
    '-e',
    'const {spawn}=require("node:child_process");const c=spawn(process.execPath,["-e","setInterval(()=>{},1000)"]);console.log(c.pid);setInterval(()=>{},1000)',
  ];
  const both = await Promise.all([
    call('run', '--name', 'worker', '--', ...argv),
    call('run', '--name', 'worker', '--', ...argv),
  ]);
  assert.equal(both[0].id, both[1].id);
  await call('pin', 'worker');
  await assert.rejects(call('--agent', 'restart', 'worker'), /pinned/);
  await call('unpin', 'worker');
  let pid;
  for (let i = 0; i < 30; i++) {
    pid = Number((await call('logs', 'worker')).text.trim());
    if (pid) break;
    await new Promise((r) => setTimeout(r, 40));
  }
  assert.ok(pid);
  const next = await call('--agent', 'restart', 'worker');
  assert.equal(next.previous, both[0].id);
  assert.equal(next.actor, 'agent');
  const old = await call('wait', both[0].id);
  assert.equal(old.stopped_by, 'agent');
  assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
  assert.equal((await call('stop', next.id)).status, 'stopped');
});

test('groups handle existing services, shared dependencies, restarts, cycles and read-only plans', async (t) => {
  const { folder, call } = await fixture(t);
  const service = { argv: sleeper };
  await fs.writeFile(
    path.join(folder, 'runfader.json'),
    JSON.stringify({
      services: {
        external: service,
        worker: service,
        shared: service,
        core: { depends_on: ['external', 'shared', 'worker'] },
        second: { depends_on: ['shared'] },
        cycle: { depends_on: ['cycle'] },
      },
    }),
  );
  await assert.rejects(call('up', 'cycle'), /cycle/);
  assert.deepEqual(await call('plan', 'core'), [
    'external',
    'shared',
    'worker',
    'core',
  ]);
  assert.deepEqual(await call('ps'), []);
  const ext = await call('run', '--name', 'external', '--', ...sleeper);
  await call('up', 'core');
  await call('up', 'second');
  await call('--agent', 'restart', 'worker');
  assert.deepEqual(await call('groups'), ['core', 'second']);
  const stopped = await call('down', 'core');
  assert.deepEqual(
    stopped.map((r) => r.name),
    ['worker'],
  );
  const live = (await call('ps')).filter((r) => r.status === 'running');
  assert.deepEqual(live.map((r) => r.name).sort(), ['external', 'shared']);
  await call('down', 'second');
  assert.equal(
    (await call('wait', ext.id, '--timeout', '0')).status,
    'running',
  );
});

test('stdio MCP creates runs visible to CLI and enforces human pins', async (t) => {
  const { folder, env, call } = await fixture(t);
  const server = spawn(binary, ['--project', folder, 'mcp'], {
    env,
    stdio: ['pipe', 'pipe', 'inherit'],
    windowsHide: true,
  });
  const lines = createInterface({ input: server.stdout })[
    Symbol.asyncIterator
  ]();
  t.after(() => {
    server.stdin.end();
    server.kill();
  });
  let id = 0;
  async function request(method, params = {}) {
    server.stdin.write(
      JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n',
    );
    const line = await lines.next();
    assert.equal(line.done, false);
    return JSON.parse(line.value);
  }
  const hello = await request('initialize', {
    protocolVersion: '2025-11-25',
    clientInfo: { name: 'agent integration' },
  });
  assert.equal(hello.result.serverInfo.name, 'runfader');
  server.stdin.write(
    '{"jsonrpc":"2.0","method":"notifications/initialized"}\n',
  );
  const { result } = await request('tools/list');
  assert.ok(result.tools.some((tool) => tool.name === 'logs'));
  const launch = await request('tools/call', {
    name: 'run',
    arguments: { name: 'mcp-task', argv: sleeper },
  });
  const record = JSON.parse(launch.result.content[0].text);
  assert.equal(record.client, 'agent integration');
  assert.equal((await call('ps'))[0].id, record.id);
  const invoke = async (name, args) => {
    const reply = await request('tools/call', { name, arguments: args });
    assert.equal(reply.result.isError, false, reply.result.content[0].text);
    return JSON.parse(reply.result.content[0].text);
  };
  assert.equal(record.log_path, undefined);
  assert.equal(
    (await invoke('ps', { target: 'mcp-task', detail: true })).argv[0],
    process.execPath,
  );
  const printable = 'abcd'.repeat(1000) + '🔊';
  const printed = await invoke('run', {
    argv: [
      process.execPath,
      '-e',
      'process.stdout.write(' + JSON.stringify(printable) + ')',
    ],
  });
  await invoke('wait', { target: printed.id });
  const tail = await invoke('logs', { target: printed.id });
  assert.equal(Buffer.byteLength(tail.text), 2048);
  assert.ok(tail.text.endsWith('🔊'));
  const chunk = await invoke('logs', {
    target: printed.id,
    cursor: 3998,
    max_bytes: 4,
  });
  assert.equal(chunk.text, 'cd');
  const last = await invoke('logs', {
    target: printed.id,
    cursor: chunk.next_cursor,
    max_bytes: 4,
  });
  assert.equal(last.text, '🔊');
  assert.equal(
    (await invoke('logs', { target: printed.id, cursor: last.next_cursor }))
      .text,
    '',
  );
  assert.deepEqual(
    (await invoke('ps', { active_only: true, limit: 1 })).map((r) => r.id),
    [record.id],
  );
  assert.equal(
    (await invoke('ps', { active_only: true, offset: 1 })).length,
    0,
  );
  const invalid = await request('tools/call', {
    name: 'logs',
    arguments: { target: printed.id, max_bytes: 1 },
  });
  assert.equal(invalid.result.isError, true);
  const tasksDir = path.join(folder, '.vscode');
  await fs.mkdir(tasksDir);
  const spec = {
    version: '2.0.0',
    inputs: [{ id: 'word', type: 'pickString', options: ['hello', 'world'] }],
    tasks: [
      {
        label: 'echo input',
        type: 'process',
        command: process.execPath,
        args: ['-e', 'console.log(process.argv[1])', '${input:word}'],
      },
      { label: 'compound', dependsOn: ['echo input'] },
      { label: 'interactive', type: 'custom' },
      {
        label: 'pinned task',
        type: 'process',
        command: sleeper[0],
        args: sleeper.slice(1),
      },
    ],
  };
  const writeTasks = () =>
    fs.writeFile(
      path.join(tasksDir, 'tasks.json'),
      '// JSONC\n' + JSON.stringify(spec).replace(/]}$/, '],}'),
    );
  await writeTasks();
  const catalog = await invoke('list_tasks', {});
  assert.deepEqual(catalog, await call('list-tasks'));
  assert.equal(
    catalog.tasks.find((t) => t.name === 'compound').inputs[0].id,
    'word',
  );
  assert.ok(catalog.tasks.find((t) => t.name === 'interactive').unavailable);
  assert.equal((await invoke('list_tasks', { limit: 1 })).next_offset, 1);
  assert.deepEqual(
    (await invoke('list_tasks', { query: 'ECHO' })).tasks.map((t) => t.name),
    ['echo input'],
  );
  for (const args of [
    { name: 'missing' },
    { name: 'compound' },
    { name: 'compound', inputs: { word: 'invalid' } },
    { name: 'interactive' },
  ]) {
    assert.equal(
      (await request('tools/call', { name: 'run_task', arguments: args }))
        .result.isError,
      true,
    );
  }
  const compound = (
    await invoke('run_task', { name: 'compound', inputs: { word: 'world' } })
  ).runs[0];
  assert.equal(compound.actor, 'agent');
  assert.equal((await invoke('wait', { target: compound.id })).exit_code, 0);
  assert.match((await invoke('logs', { target: compound.id })).text, /world/);
  const live = (await invoke('run_task', { name: 'pinned task' })).runs[0];
  await call('pin', live.id);
  const reuse = (await call('run-task', 'pinned task')).runs[0];
  assert.equal(reuse.id, live.id);
  assert.equal(reuse.pinned, true);
  spec.tasks.pop();
  await writeTasks();
  assert.equal((await invoke('list_tasks', { query: 'pinned task' })).total, 0);
  await call('pin', record.id);
  const stop = await request('tools/call', {
    name: 'stop',
    arguments: { target: record.id },
  });
  assert.equal(stop.result.isError, true);
  assert.match(stop.result.content[0].text, /pinned/);
});
