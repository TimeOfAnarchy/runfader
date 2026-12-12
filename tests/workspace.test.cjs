const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const { promisify } = require('node:util');
const exec = promisify(require('node:child_process').execFile);
const { combine, resolveTarget, folderKey, formatUsage } = require('../extension/workspace-map');
const { newDemo, advance, tutorial, disposeDemo } = require('../extension/onboarding');
const exe =
  process.env.RUNFADER_TEST_BINARY ||
  path.resolve('target/release/runfader' + (process.platform === 'win32' ? '.exe' : ''));
function project(fsPath, name = 'app') {
  return { name, uri: { fsPath, toString: () => fsPath } };
}
test('workspace map scopes identical node IDs, tolerates failed folders and rejects stale actions', () => {
  const first = project('/a'),
    second = project('/b'),
    third = project('/c', 'other');
  const graph = {
    nodes: [
      { id: 'dev', kind: 'group' },
      { id: 'web', kind: 'service', run: { id: 'r-1' } },
    ],
    edges: [{ from: 'dev', to: 'web', type: 'dependency' }],
  };
  const snapshot = combine([
    { folder: first, graph },
    { folder: second, graph },
    { folder: third, error: 'unavailable' },
  ]);
  assert.equal(snapshot.graph.projects.length, 3);
  assert.equal(snapshot.graph.warnings[0].error, 'unavailable');
  assert.notEqual(snapshot.graph.projects[0].name, snapshot.graph.projects[1].name);
  assert.equal(new Set(snapshot.graph.nodes.map((n) => n.id)).size, 4);
  for (const folder of [first, second]) {
    const scope = folderKey(folder) + ':';
    const edge = snapshot.graph.edges.find((e) => e.from === scope + 'dev');
    assert.equal(edge.to, scope + 'web');
    const message = { id: edge.to, runId: 'r-1', folderKey: folderKey(third) };
    const target = resolveTarget(snapshot.targets, [second, first], message);
    assert.equal(target.folder, folder);
    assert.equal(target.node.id, 'web');
    assert.equal(resolveTarget(snapshot.targets, [third], message), undefined);
    assert.equal(
      resolveTarget(snapshot.targets, [first, second], { ...message, runId: 'r-previous' }),
      undefined,
    );
  }
  assert.equal(graph.nodes[1].id, 'web');
  assert.deepEqual(combine([]).graph.nodes, []);
});
test('metrics distinguish zero, partial and unobserved values', () => {
  assert.equal(formatUsage(), '');
  assert.equal(formatUsage({ cpu: 0, ram: 0 }), 'CPU 0.0% · 0.0 MiB');
  assert.equal(formatUsage({ cpu: 112.4, ram: 1048576 }), 'CPU 112.4% · 1.0 MiB');
  assert.match(formatUsage({ cpu: null, ram: null, partial: true }), /^≈ CPU — · —$/);
});
test('walkthrough and commands are bundled and translated', () => {
  const manifest = require('../extension/package.json'),
    entries = manifest.contributes;
  const commands = entries.commands.map((c) => c.command);
  const locales = [
    require('../extension/package.nls.json'),
    require('../extension/package.nls.ru.json'),
  ];
  const ignore = require('node:fs').readFileSync(path.resolve('extension/.vscodeignore'), 'utf8');
  for (const step of entries.walkthroughs[0].steps) {
    assert.equal(require('node:fs').existsSync(path.resolve('extension', step.media.image)), true);
    for (const locale of locales) {
      const content = locale[step.description.slice(1, -1)];
      assert.ok(content);
      for (const [, command] of content.matchAll(/\(command:([\w.]+)\)/g))
        assert.ok(commands.includes(command), command);
    }
  }
  for (const file of ['workspace-map.js', 'onboarding.js', 'peers.js', 'media/start-*.svg'])
    assert.ok(ignore.includes('!' + file));
});
test(
  'the live demo survives cancelled teardown and cleans up on every step',
  { timeout: 30000 },
  async (t) => {
    const cli = async (folder, ...args) => {
      const cwd = folder.uri.fsPath;
      return JSON.parse(
        (
          await exec(exe, ['--project', cwd, '--json', ...args], {
            cwd,
            env: { ...process.env, RUNFADER_STATE_DIR: path.join(cwd, '.state') },
            windowsHide: true,
            timeout: 14000,
          })
        ).stdout,
      );
    };
    const folder = project(await newDemo(exe, (s) => s));
    t.after(() => disposeDemo(folder, cli));
    const state = {};
    const current = async () => tutorial(await cli(folder, 'graph'), state);
    const next = () =>
      advance(folder, state, cli, async (folder, name) => {
        const plan = await cli(folder, 'down', name, '--plan');
        assert.deepEqual(
          plan.steps.map((step) => step.action),
          ['stop', 'shared'],
        );
        await cli(folder, 'down', name, '--expect', plan.token);
      });
    assert.equal((await current()).step, 'start');
    await next();
    const { pid, port, step } = await current();
    assert.equal(step, 'share');
    assert.match(await (await fetch('http://127.0.0.1:' + port)).text(), new RegExp(String(pid)));
    await next();
    assert.equal((await current()).step, 'release');
    await advance(folder, state, cli, async () => {});
    assert.equal((await current()).step, 'release');
    await next();
    assert.deepEqual(await current(), { pid, port, step: 'check' });
    await next();
    assert.equal((await current()).step, 'cleanup');
    await next();
    assert.equal((await current()).step, 'done');
    assert.deepEqual(await cli(folder, 'ps', '--active-only'), []);
    await next();
    const worker = await cli(folder, 'ps', 'worker');
    await cli(folder, 'stop', worker.id, '--force');
    assert.equal((await current()).step, 'reset');
    await next();
    assert.equal((await current()).step, 'start');
    assert.deepEqual(await cli(folder, 'ps', '--active-only'), []);
    await next();
    const active = await cli(folder, 'ps', '--active-only');
    assert.equal(active.length, 2);
    await disposeDemo(folder, cli);
    await assert.rejects(fs.access(folder.uri.fsPath));
    for (const r of active) {
      if (process.platform === 'linux') {
        const stat = await fs.readFile('/proc/' + r.pid + '/stat', 'utf8').catch(() => '');
        assert.ok(!stat || /\) [ZX]/.test(stat));
      } else if (process.platform === 'win32')
        assert.throws(() => process.kill(r.pid, 0), { code: 'ESRCH' });
    }
  },
);

test('other windows need a live matching provider and the same project storage', async (t) => {
  const net = require('node:net');
  const { once } = require('node:events');
  const peers = require('../extension/peers');
  const root = await fs.mkdtemp(path.join(require('node:os').tmpdir(), 'rf-open-'));
  const storage = path.join(root, 'state');
  const folder = project(path.join(root, 'folder'));
  const challenge = peers.presence();
  const server = net.createServer((socket) => {
    socket.on('error', () => socket.destroy());
    socket.once('data', (data) => {
      socket.end(data.toString() === challenge.question ? challenge.answer : 'unrelated\n');
    });
  });
  t.after(async () => {
    server.close();
    await fs.rm(root, { recursive: true, maxRetries: 4, retryDelay: 120 });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = server.address().port;
  const announce = (proof) => peers.announce(root, folder, storage, port, proof);
  const discover = (folders = [], data = storage) =>
    peers.discover(
      root,
      folders,
      (p) => project(p.root, p.name),
      () => data,
    );
  await fs.writeFile(path.join(root, 'f'.repeat(32) + '.json'), '{incomplete');
  const invalid = await announce(peers.presence());
  assert.deepEqual(await discover(), []);
  const close = await announce(challenge);
  const duplicate = await announce(challenge);
  assert.deepEqual(await discover([folder]), []);
  assert.deepEqual(await discover([], root), []);
  assert.deepEqual(
    (await discover()).map((f) => f.uri.fsPath),
    [folder.uri.fsPath],
  );
  await close();
  assert.equal((await discover()).length, 1);
  await duplicate();
  assert.deepEqual(await discover(), []);
  await invalid();
});
