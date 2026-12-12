// Optional interactive test. Set NODE_PATH to a directory with node-pty and @xterm/headless.
const pty = require('node-pty'),
  { Terminal } = require('@xterm/headless');
const fs = require('node:fs/promises'),
  path = require('node:path');
const exec = require('node:util').promisify(require('node:child_process').execFile);
const check = require('node:assert/strict'),
  sleep = require('node:timers/promises').setTimeout;
const exe = path.resolve(
  process.env.RUNFADER_TEST_BINARY ||
    'target/release/runfader' + (process.platform === 'win32' ? '.exe' : ''),
);
(async () => {
  const base = await fs.mkdtemp(path.join(require('node:os').tmpdir(), 'rf-pty-'));
  console.log(base);
  const cwd = path.join(base, 'orchard');
  await fs.mkdir(cwd);
  const env = {
    ...process.env,
    RUNFADER_STATE_DIR: path.join(base, 'state'),
    TERM: 'xterm-256color',
  };
  const cli = async (...args) =>
    JSON.parse(
      (
        await exec(exe, ['--json', '--project', cwd, ...args], {
          env,
          cwd,
          timeout: 14000,
          windowsHide: true,
        })
      ).stdout,
    );
  const worker = [exe, 'demo-process', 'worker', '1234'];
  await fs.writeFile(
    path.join(cwd, 'runfader.json'),
    JSON.stringify({
      services: {
        dev: { depends_on: ['queue', 'scheduler'] },
        queue: { argv: worker },
        scheduler: { argv: worker },
      },
    }),
  );
  const term = new Terminal({ cols: 118, rows: 30, allowProposedApi: true });
  const screen = () =>
    Array.from(
      { length: term.rows },
      (_, i) => term.buffer.active.getLine(i)?.translateToString(true) || '',
    ).join('\n');
  const app = pty.spawn(exe, ['--project', cwd, 'tui'], {
    cwd,
    env,
    cols: 118,
    rows: 30,
    name: 'xterm-256color',
  });
  let ended;
  app.onExit((e) => (ended = e));
  app.onData((chunk) => {
    term.write(chunk);
  });
  term.onData((b) => app.write(b));
  const until = async (check, label) => {
    const deadline = Date.now() + 10000;
    while (Date.now() < deadline) {
      if (await check()) return;
      if (ended) throw Error('early exit ' + JSON.stringify(ended));
      await sleep(95);
    }
    throw Error('timeout ' + label);
  };
  const has = (msg) => until(() => screen().includes(msg), msg);
  const key = async (v) => {
    app.write(v);
    await sleep(180);
  };
  const resize = async (cols, rows) => {
    term.resize(cols, rows);
    app.resize(cols, rows);
    await sleep(450);
  };
  try {
    await has('No active runs');
    await key('?');
    await has('Keyboard shortcuts');
    await key('x');
    await key('t');
    await has('Task details');
    await key('/dev\r');
    await has('dev');
    await key('\r');
    await until(
      async () => (await cli('ps', '--active-only')).length === 2,
      'two active processes',
    );
    await has('heartbeat');
    await has('2 active');
    await key('p');
    await has('Reserve this run');
    await key('y');
    await has('PINNED');
    await key('p');
    await has('Allow agent control');
    await key('y');
    await has('0 pinned');
    await key('s');
    await has('Stop this run');
    await resize(35, 12);
    await has('resize');
    await key('y');
    await resize(118, 30);
    await has('Stop this run');
    await key('n');
    check.equal((await cli('ps', '--active-only')).length, 2);
    await key('\r');
    await until(() => !screen().includes('Live processes'), 'fullscreen');
    await key('\x1b[5~');
    await has('PAUSED');
    await key('\x1b[F');
    await has('LIVE');
    await key('\x1b');
    await has('Live processes');
    await resize(74, 21);
    await has('heartbeat');
    await resize(35, 12);
    await has('resize');
    await resize(118, 30);
    await has('heartbeat');
    await key('g');
    await has('Recorded members');
    await key('\r');
    await has('Shutdown plan');
    await key('y');
    await until(async () => (await cli('ps', '--active-only')).length === 0, 'group down');
    await key('4');
    await has('stopped');
    await key(':');
    await has('New shell command');
    await key('echo QATerminal\r');
    await has('Run a shell command');
    await key('y');
    await until(async () => (await cli('ps')).length === 3, 'shell command created');
    await has('QATerminal');
    await fs.mkdir(path.join(cwd, '.vscode'));
    await fs.writeFile(
      path.join(cwd, '.vscode/tasks.json'),
      JSON.stringify({
        tasks: [
          {
            type: 'process',
            label: 'Interactive',
            command: process.execPath,
            args: [
              '-e',
              "console.log('inputs',process.argv.slice(1).join('-'))",
              '${input:choice}',
              '${input:label}',
              '${relativeFile}',
            ],
          },
        ],
        inputs: [
          { type: 'pickString', id: 'choice', options: ['first', 'second'] },
          { type: 'promptString', id: 'label', description: 'Label' },
        ],
      }),
    );
    await key('t');
    await has('Interactive');
    await key('/Interactive\r');
    await key('\r');
    await has('choose');
    await key('\x1b[B');
    await has('second');
    await key('\r');
    await has('Label');
    await key('hello\r');
    await has('File path');
    await key('foo.js\r');
    await has('second-hello-foo.js');
    // Completing a delayed launch must not override a newer tab selection.
    const portSource = require('node:net').createServer().listen(0, '127.0.0.1');
    await require('node:events').once(portSource, 'listening');
    const port = portSource.address().port;
    await new Promise((resolve) => portSource.close(resolve));
    const late = {
      argv: [
        process.execPath,
        '-e',
        "setTimeout(()=>{require('net').createServer(c=>c.end()).listen(+process.argv[1],'127.0.0.1');console.log('BEGIN'+'x'.repeat(3600)+'END-LINE')},1600)",
        String(port),
      ],
      ready_tcp: port,
    };
    await fs.writeFile(path.join(cwd, 'runfader.json'), JSON.stringify({ services: { late } }));
    await key('t');
    await has('late');
    await key('/late\r');
    await key('\r');
    await until(async () => (await cli('ps', '--active-only')).length === 1, 'delayed task');
    await key('4');
    await has('Run history');
    await until(async () => (await cli('health', 'late')).ready, 'delayed readiness');
    await sleep(900);
    check.ok(screen().includes('Run history'), 'a late action changed the selected tab');
    await key('1');
    await has('END-LINE');
    await key('\r');
    await has('END-LINE');
    for (let i = 0; i < 5 && !screen().includes('BEGIN'); i++) await key('\x1b[5~');
    await has('BEGIN');
    await key('\x1b[F');
    await has('END-LINE');
    await key('\x1b');
    await cli('down', 'late');
    await has('No active runs');
    const survivor = await cli(
      '--agent',
      '--session',
      'test-session',
      'run',
      '--name',
      'worker',
      '--',
      ...worker,
    );
    await key('1');
    await has('worker');
    await has('1 agent');
    await key('a');
    await has('Take over this agent');
    await key('y');
    await has('PINNED');
    await key('q');
    await until(() => !!ended, 'exit');
    check.equal(ended.exitCode, 0);
    const current = await cli('ps', survivor.id);
    check.equal(current.status, 'running');
    check.ok(current.pinned && current.adopted && current.actor === 'human');
    const example = pty.spawn(exe, ['tui', '--demo'], {
      cwd,
      env: { ...env, TEMP: base, TMP: base, TMPDIR: base },
      cols: 118,
      rows: 30,
      name: 'xterm-256color',
    });
    const demo = new Terminal({ cols: 118, rows: 30, allowProposedApi: true });
    example.onData((chunk) => demo.write(chunk));
    demo.onData((chunk) => example.write(chunk));
    let demoExit;
    example.onExit((event) => (demoExit = event));
    const waitForDemo = async (label) => {
      const deadline = Date.now() + 12000;
      while (Date.now() < deadline) {
        const text = Array.from({ length: demo.rows }, (_, i) =>
          demo.buffer.active.getLine(i)?.translateToString(true),
        ).join('\n');
        if (text.includes(label)) return;
        if (demoExit) throw Error('Demo exited early');
        await sleep(100);
      }
      throw Error('Demo did not show ' + label);
    };
    try {
      await waitForDemo('heartbeat');
      example.write('3\r');
      await waitForDemo('Shutdown plan');
      await waitForDemo('shared with review');
      example.write('y');
      await waitForDemo('1 active');
      example.write('1h');
      await waitForDemo('Health check passed');
      example.write('hq');
      for (let i = 0; i < 100 && !demoExit; i++) await sleep(100);
      check.equal(demoExit?.exitCode, 0);
      check.equal((await cli('ps', survivor.id)).status, 'running');
      check.ok(!(await fs.readdir(base)).some((p) => p.startsWith('runfader-tui-')));
    } finally {
      if (!demoExit) example.kill();
      demo.dispose();
    }
    console.log(
      'PASS ' +
        process.platform +
        ' PTY: tasks, pin, cancel, zoom, scroll, resize, group shutdown, shell, inputs, adoption, detach, demo',
    );
  } catch (e) {
    console.error(screen());
    throw e;
  } finally {
    if (!ended) app.kill();
    for (const run of await cli('ps', '--active-only')) await cli('stop', run.id, '--force');
    term.dispose();
    await fs.rm(base, { recursive: true, maxRetries: 5, retryDelay: 120 });
  }
})().then(
  () => process.exit(0),
  (err) => {
    console.error(err);
    process.exit(1);
  },
);
