const assert = require('node:assert/strict');
const { execFile, spawn } = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { createInterface } = require('node:readline');
const test = require('node:test');
const { promisify } = require('node:util');

const exe = process.env.RUNFADER_TEST_BINARY || path.resolve(
  'target/release/runfader' + (process.platform === 'win32' ? '.exe' : ''),
);
const exec = promisify(execFile);
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function fixture(t, segmentBytes = 32768) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'runfader-logs-'));
  const env = {
    ...process.env,
    RUNFADER_STATE_DIR: path.join(root, 'state'),
    RUNFADER_LOG_SEGMENT_BYTES: String(segmentBytes),
  };
  const prefix = ['--project', root];
  const call = async (...args) => JSON.parse((await exec(
    exe, [...prefix, '--json', ...args], { env, windowsHide: true },
  )).stdout);
  const mcp = spawn(exe, [...prefix, 'mcp'], {
    env, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'],
  });
  const pending = new Map();
  let nextId = 0;
  createInterface({ input: mcp.stdout }).on('line', (s) => {
    const message = JSON.parse(s);
    const { resolve, reject } = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) reject(new Error(message.error.message));
    else resolve(message.result);
  });
  mcp.on('exit', () => {
    for (const { reject } of pending.values()) reject(new Error('MCP server exited'));
  });
  const request = (method, params) => new Promise((resolve, reject) => {
    const id = ++nextId;
    pending.set(id, { resolve, reject });
    mcp.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
  const tool = async (name, args) => {
    const result = await request('tools/call', { name, arguments: args });
    if (result.isError) throw new Error(result.content[0].text);
    return JSON.parse(result.content[0].text);
  };
  t.after(async () => {
    mcp.stdin.end();
    mcp.kill();
    for (const run of await call('ps')) {
      if (['running', 'starting', 'stopping'].includes(run.status)) {
        await call('stop', run.id, '--force');
      }
    }
    await fs.rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 100 });
  });
  await request('initialize', { protocolVersion: '2025-11-25' });
  return {
    call,
    request,
    tool,
    run: async (code) => (await tool('run', { argv: [process.execPath, '-e', code] })).id,
    signal: (marker) => fs.writeFile(path.join(root, marker), ''),
    async logWhen(target, pattern) {
      for (let tries = 0; tries < 80; tries++) {
        const log = await tool('logs', { target });
        if (pattern.test(log.text)) return log;
        await pause(35);
      }
      throw new Error('Timed out waiting for test log ' + pattern);
    },
  };
}

test('wait_for validates conditions and uses complete plain lines with resumable cursors', async (t) => {
  const f = await fixture(t);
  const target = await f.run(String.raw`
    const fs = require('node:fs');
    console.log('startup READY');
    const timer = setInterval(() => {
      if (!fs.existsSync('build-line')) return;
      clearInterval(timer);
      const rocket = Buffer.from('🚀');
      process.stdout.write('\x1b[32mHELLO');
      process.stdout.write(rocket.subarray(0, 2));
      const rest = setInterval(() => {
        if (!fs.existsSync('finish-bytes')) return;
        clearInterval(rest);
        process.stdout.write(rocket.subarray(2));
        const final = setInterval(() => {
          if (!fs.existsSync('finish-line')) return;
          clearInterval(final);
          process.stdout.write('\x1b[0m\r\n');
        }, 15);
      }, 15);
    }, 15);
  `);
  const startup = await f.logWhen(target, /startup READY/);
  const specs = await f.request('tools/list');
  const schema = specs.tools.find(({ name }) => name === 'wait_for').inputSchema;
  assert.deepEqual(schema.required, ['target']);
  for (const key of ['pattern', 'port', 'exit']) assert.ok(schema.properties[key]);
  await assert.rejects(f.tool('wait_for', { target }), /exactly one/);
  await assert.rejects(f.tool('wait_for', { target, exit: false }), /exactly one/);
  await assert.rejects(f.tool('wait_for', { target, exit: true, port: 4321 }), /exactly one/);
  await assert.rejects(f.tool('wait_for', { target, exit: true, cursor: 0 }), /requires pattern/);
  await assert.rejects(f.tool('wait_for', { target, pattern: '[' }), /invalid pattern regex/);
  await assert.rejects(f.tool('wait_for', { target, exit: true, timeout: 121 }), /at most 120/);
  await assert.rejects(f.tool('wait_for', { target, exit: true, tail_lines: 21 }), /between 1 and 20/);
  assert.equal((await f.tool('wait_for', { target, pattern: 'READY', timeout: 0 })).outcome, 'timeout');
  const early = await f.tool('wait_for', { target, pattern: 'READY', cursor: 0, timeout: 0 });
  assert.equal(early.outcome, 'matched');
  assert.equal(early.line, 'startup READY');
  assert.equal(early.next_cursor, startup.next_cursor);

  const pending = f.tool('wait_for', { target, pattern: '^HELLO🚀$', cursor: early.next_cursor, timeout: 5 });
  await f.signal('build-line');
  await f.logWhen(target, /HELLO/);
  await pause(150); // Ensure a poll sees only the initial UTF-8 bytes.
  await f.signal('finish-bytes');
  await f.logWhen(target, /HELLO🚀/);
  const partial = await f.tool('wait_for', { target, pattern: '^HELLO🚀$', cursor: early.next_cursor, timeout: 0 });
  assert.equal(partial.outcome, 'timeout');
  assert.equal(partial.next_cursor, early.next_cursor);
  await f.signal('finish-line');
  const ready = await pending;
  assert.equal(ready.outcome, 'matched');
  assert.equal(ready.line, 'HELLO🚀');
});

test('wait_for handles fast failure and bounds the log tail', async (t) => {
  const f = await fixture(t);
  const target = await f.run("console.log('first\\nsecond');process.stdout.write('terminal');process.exitCode=17");
  const failed = await f.tool('wait_for', { target, exit: true, timeout: 5, tail_lines: 2 });
  assert.equal(failed.outcome, 'matched');
  assert.equal(failed.status, 'failed');
  assert.equal(failed.exit_code, 17);
  assert.equal(failed.tail, 'second\nterminal\n');
  const terminal = await f.tool('wait_for', { target, pattern: '^terminal$', cursor: 0 });
  assert.equal(terminal.line, 'terminal');
  const missed = await f.tool('wait_for', { target, pattern: 'never', cursor: 0, tail_lines: 1 });
  assert.equal(missed.outcome, 'exited');
  assert.equal(missed.tail, 'terminal\n');
});

test('line logs filter actual ingestion times and provide error context', async (t) => {
  const f = await fixture(t);
  const target = await f.run(String.raw`
    const fs = require('node:fs');
    console.log('OLD ERROR test');
    const timer = setInterval(() => {
      if (!fs.existsSync('write-log')) return;
      clearInterval(timer);
      console.log('info before\n\x1b[31mTraceback (most recent call last):\x1b[0m');
      console.log('  File "demo.py", line 2\n    example()\nValueError: example');
      console.log('info after');
    }, 15);
  `);
  await f.logWhen(target, /OLD ERROR/);
  const since = Date.now() + 1;
  await pause(20);
  await f.signal('write-log');
  await f.tool('wait_for', { target, exit: true, timeout: 5 });
  const errors = await f.tool('logs', { target, level: 'error', since, lines: 8, context: 2 });
  assert.equal(errors.text, 'info before\nTraceback (most recent call last):\n  File "demo.py", line 2\n    example()\nValueError: example\ninfo after\n');
  assert.equal(errors.timestamps_missing, false);
  assert.equal((await f.tool('logs', { target, grep: '^ValueError:', since })).text, 'ValueError: example\n');
  assert.equal((await f.tool('logs', { target, lines: 1 })).text, 'info after\n');
  const page = await f.tool('logs', { target, cursor: 0, lines: 2 });
  assert.equal(page.text, 'OLD ERROR test\ninfo before\n');
  assert.equal(page.more, true);
  assert.match((await f.tool('logs', { target, cursor: page.next_cursor, lines: 2 })).text, /^Traceback/);
  await assert.rejects(f.tool('logs', { target, grep: 'x', level: 'error' }), /either/);
  await assert.rejects(f.tool('logs', { target, since, max_bytes: 50 }), /byte mode/);

  const index = path.join(await f.call('location'), target, 'ingest-0.idx');
  await fs.rename(index, index + '.test-legacy');
  const legacy = await f.tool('logs', { target, since: 0 });
  assert.equal(legacy.timestamps_missing, true);
  assert.equal(legacy.text, '');
  assert.match((await f.tool('logs', { target, grep: 'ValueError' })).text, /ValueError/);
  assert.match((await f.tool('logs', { target })).text, /OLD ERROR/);
});

test('line reads survive rotation and report skipped oversized records', async (t) => {
  const f = await fixture(t, 4096);
  const rotated = await f.run("console.log('a'.repeat(4095));console.log('\\x1b[32mREADY🚀\\x1b[0m');console.log('z'.repeat(4200));");
  await f.tool('wait_for', { target: rotated, exit: true });
  const ready = await f.tool('wait_for', { target: rotated, pattern: '^READY🚀$', cursor: 0 });
  assert.equal(ready.line, 'READY🚀');
  assert.equal(ready.truncated_before, 4096);
  assert.equal((await f.tool('logs', { target: rotated, grep: '^READY🚀$', cursor: 0, since: 0 })).text, 'READY🚀\n');

  const larger = await fixture(t, 32768);
  const target = await larger.run("console.log('x'.repeat(17000));console.log('after')");
  await larger.tool('wait_for', { target, exit: true });
  const after = await larger.tool('wait_for', { target, pattern: '^after$', cursor: 0 });
  assert.equal(after.line, 'after');
  assert.equal(after.omitted_long_lines, 1);
  const log = await larger.tool('logs', { target, lines: 10 });
  assert.equal(log.text, 'after\n');
  assert.equal(log.omitted_long_lines, 1);
});

test('plain line tails match a full scan across ANSI, chunk boundaries and oversized lines', async (t) => {
  const f = await fixture(t, 2 * 1024 * 1024);
  const target = await f.run(String.raw`
    process.stdout.write('prefix\n'.repeat(160000) + 'x'.repeat(16384) + '\n' +
      'y'.repeat(16385) + '\n' + 'z'.repeat(70000) + '\n' +
      '\x1b]title\n' + 'hidden\n'.repeat(600) + '\x07visible\n' +
      'oversized'.repeat(3000) + '\nlast 🚀\r\nfragment');
  `);
  await f.tool('wait_for', { target, exit: true });
  for (const lines of [1, 3, 100]) {
    const tail = await f.tool('logs', { target, lines });
    const full = await f.tool('logs', { target, lines, grep: '.*' });
    assert.deepEqual(tail, full);
    assert.equal(tail.omitted_long_lines, 3);
    assert.equal(tail.scan_limited, true);
    assert.doesNotMatch(tail.text, /hidden/);
    if (lines === 3) assert.equal(tail.text, 'visible\nlast 🚀\nfragment\n');
  }
});

test('error filtering honors explicit structured severity over message text', async (t) => {
  const f = await fixture(t);
  const json = [
    { level: 'error', msg: 'broken' },
    { level: 'info', msg: 'saw ERROR in sample' },
    { levelname: 'ERROR', message: 'python failure' },
    { severity: 'WARN', msg: ' ERROR in sample' },
    { severity: 'Critical', message: 'database down' },
    { level: 50, severity: 'fatal', msg: 'server down' },
  ].map((line) => JSON.stringify(line));
  const traceback = 'Traceback (most recent call last):';
  const output = [...json, traceback].join('\n');
  const target = await f.run('console.log(' + JSON.stringify(output) + ')');
  await f.tool('wait_for', { target, exit: true });
  const errors = await f.tool('logs', { target, level: 'error', context: 0 });
  assert.deepEqual(errors.text.trimEnd().split('\n'), [
    json[0], json[2], json[4], json[5], traceback,
  ]);
});
