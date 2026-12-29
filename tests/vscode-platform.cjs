const vscode = require('vscode');
const fs = require('node:fs/promises');
const path = require('node:path');
const exec = require('node:util').promisify(require('node:child_process').execFile);
const check = require('node:assert/strict');
const wait = require('node:timers/promises').setTimeout;
async function until(get) {
  const deadline = Date.now() + 12000;
  while (Date.now() < deadline) {
    const v = await get();
    if (v) return v;
    await wait(100);
  }
  throw Error('Timed out waiting for VS Code data');
}
exports.run = async () => {
  const ext = vscode.extensions.getExtension('timeofanarchy.runfader');
  check.ok(ext);
  const api = await ext.activate();
  await api.ready;
  const folders = vscode.workspace.workspaceFolders;
  const [client, server] = folders;
  const root = path.dirname(process.env.RUNFADER_TEST_RESULT);
  check.match(path.basename(root), /^rf-platform-[a-zA-Z0-9]{6}$/);
  check.equal(process.env.RUNFADER_STATE_DIR, path.join(root, 'state'));
  check.deepEqual(
    folders.map((f) => f.uri.fsPath),
    ['client', 'server'].map((x) => vscode.Uri.file(path.join(root, x)).fsPath),
  );
  const command = (name, ...args) => vscode.commands.executeCommand('runfader.' + name, ...args);
  const definitions = api.mcpProvider.provideMcpServerDefinitions();
  check.equal(definitions.length, 2);
  const bin = definitions[0].command;
  check.equal(path.basename(bin), process.platform === 'win32' ? 'runfader.exe' : 'runfader');
  const cli = async (folder, ...args) =>
    JSON.parse(
      (await exec(bin, ['--json', '--project', folder.uri.fsPath, ...args], { windowsHide: true }))
        .stdout,
    );
  const roots = await api.provider.getChildren();
  check.ok(roots.some((row) => row.command === 'mapAll'));
  check.equal(roots.filter((row) => row.kind === 'folder').length, 2);
  for (const folder of folders) {
    await fs.writeFile(
      path.join(folder.uri.fsPath, 'runfader.json'),
      JSON.stringify({ services: { worker: { argv: [bin, 'demo-process', 'worker', '1234'] } } }),
    );
  }
  await fs.writeFile(
    path.join(client.uri.fsPath, 'package.json'),
    JSON.stringify({ scripts: { smoke: 'node -v' } }),
  );
  await fs.writeFile(
    path.join(client.uri.fsPath, 'pyproject.toml'),
    '[project.scripts]\ncheck = "app:main"\n',
  );
  await fs.writeFile(path.join(client.uri.fsPath, 'Makefile'), 'test:\n\t@echo test\n');
  await fs.writeFile(
    path.join(client.uri.fsPath, 'compose.yaml'),
    'services:\n  web:\n    image: nginx\n',
  );
  const tasks = await api.listTasks(client);
  for (const name of ['npm: smoke', 'python: check', 'make: test', 'compose: web'])
    check.ok(
      tasks.some((t) => t.discovered && t.name === name),
      name,
    );
  const codex = await command('connectCodex', client);
  const claude = await command('connectClaude', server);
  check.ok(codex.changed && claude.changed);
  check.equal((await command('connectCodex', client)).changed, false);
  check.ok((await fs.readFile(codex.file, 'utf8')).includes('[mcp_servers.runfader]'));
  check.equal(
    JSON.parse(await fs.readFile(claude.file, 'utf8')).mcpServers.runfader.command,
    claude.command,
  );
  await check.rejects(fs.access(path.join(server.uri.fsPath, '.codex/config.toml')));
  await check.rejects(fs.access(path.join(client.uri.fsPath, '.mcp.json')));
  const localConfig = vscode.Uri.joinPath(client.uri, '.mcp.json');
  await fs.writeFile(localConfig.fsPath, '{}', { flag: 'wx' });
  const document = await vscode.workspace.openTextDocument(localConfig);
  const edit = new vscode.WorkspaceEdit();
  edit.insert(localConfig, new vscode.Position(0, 1), '"editing": true');
  check.ok(await vscode.workspace.applyEdit(edit));
  check.ok(document.isDirty);
  check.equal(await command('connectClaude', client), undefined);
  check.equal(await fs.readFile(localConfig.fsPath, 'utf8'), '{}');
  check.equal(document.getText(), '{"editing": true}');
  check.ok(await document.save());
  const commands = await vscode.commands.getCommands(true);
  check.ok(commands.includes('runfader.getStarted'));
  await command('getStarted');
  const sibling = {
    name: 'other window',
    uri: vscode.Uri.file(path.join(root, 'sibling')),
  };
  await fs.mkdir(sibling.uri.fsPath);
  const polling = {
    name: 'polling',
    uri: vscode.Uri.file(path.join(root, 'polling')),
  };
  await fs.mkdir(polling.uri.fsPath);
  const registry = path.join(
    process.env.RUNFADER_TEST_PROFILE,
    'User',
    'globalStorage',
    ext.id.toLowerCase(),
    'open-folders',
  );
  const { provide } = require(path.join(ext.extensionPath, 'catalog-provider.js'));
  let panel, demo, peer;
  try {
    const [a] = await cli(client, 'up', 'worker');
    const [b] = await cli(server, 'up', 'worker');
    await api.refresh();
    // Disposing the PTY must release its file watcher even while the worker
    // continues to print. Closing an older PTY must not detach a plain log.
    const native = require('node:fs');
    const watchFile = native.watchFile, unwatchFile = native.unwatchFile;
    const subscriptions = new Set();
    try {
      native.watchFile = function (file, options, listener) {
        if (file === a.log_path) subscriptions.add(listener);
        return watchFile.call(this, file, options, listener);
      };
      native.unwatchFile = function (file, listener) {
        subscriptions.delete(listener);
        return unwatchFile.call(this, file, listener);
      };
      const item = { folder: client, run: a };
      const viewer = () => vscode.window.terminals.find((t) => t.name === 'Runfader · Color Log');
      await command('logsColor', item);
      const first = await until(viewer);
      check.equal(subscriptions.size, 1);
      first.dispose();
      await until(() => !viewer());
      await until(() => !subscriptions.size);
      await command('logsColor', item);
      const second = await until(viewer);
      await command('logs', item);
      second.dispose();
      await until(() => !viewer());
      check.equal(subscriptions.size, 1);
      await command('logs', { folder: server, run: b });
      check.equal(subscriptions.size, 0);
    } finally {
      native.watchFile = watchFile;
      native.unwatchFile = unwatchFile;
    }
    panel = await command('mapAll');
    check.ok(panel.webview.html.includes('id="projects"'));
    let graph, readings, guide;
    const capture = (p) => {
      const original = p.webview.postMessage.bind(p.webview);
      p.webview.postMessage = (m) => {
        if (m.type === 'state') {
          graph = m.graph;
          guide = m.demo;
        }
        if (m.type === 'metrics' && m.readings?.length) readings = m.readings;
        return original(m);
      };
    };
    capture(panel);
    await api.refresh();
    await until(() => graph?.projects?.length === 2);
    check.equal(graph.nodes.length, 2);
    check.equal(new Set(graph.nodes.map((n) => n.id)).size, 2);
    check.deepEqual(graph.nodes.map((n) => n.run.id).sort(), [a.id, b.id].sort());
    await until(() => readings?.length === 2);
    const sampledProcesses = readings.length;
    check.ok(readings.every((m) => m.ram > 0 && m.cpu >= 0));
    // Use a third live provider with the same service name. It is intentionally
    // outside this window's two workspace folders.
    const remote = await cli(
      sibling,
      'run',
      '--name',
      'worker',
      '--',
      bin,
      'demo-process',
      'worker',
      '1234',
    );
    peer = await provide(sibling, await cli(sibling, 'location'), registry);
    await api.refresh();
    await until(() => graph.projects?.length === 3);
    check.ok(graph.nodes.some((node) => node.run?.id === remote.id));
    await until(() => readings?.some((row) => row.runId === remote.id && row.ram > 0));
    await peer.dispose();
    peer = undefined;
    await api.refresh();
    await until(() => graph.projects?.length === 2);
    check.ok(!graph.nodes.some((node) => node.run?.id === remote.id));
    check.equal((await cli(sibling, 'ps', remote.id)).status, 'running');
    await cli(client, 'down', 'worker');
    await api.refresh();
    await until(() => graph.nodes.some((n) => n.run.id === a.id && n.status === 'stopped'));
    check.equal((await cli(server, 'ps', b.id)).status, 'running');
    demo = await command('demo');
    capture(demo);
    await api.refresh();
    await until(() => guide?.step === 'start');
    check.equal(graph.nodes.length, 4);
    check.ok(demo.webview.html.includes('id="next-step"'));
    // Restrict the simulated failure to this new test folder's own state path.
    const watch = native.watch;
    const storage = await cli(polling, 'location');
    let attempts = 0;
    try {
      native.watch = function (file, ...args) {
        if (file !== storage) return watch.call(this, file, ...args);
        attempts++;
        throw Error('Recursive watcher unavailable in test');
      };
      check.ok(vscode.workspace.updateWorkspaceFolders(2, 0, polling));
      await until(() => attempts > 0);
      const observed = await cli(
        polling,
        'run',
        '--name',
        'observed',
        '--',
        bin,
        'demo-process',
        'worker',
        '1234',
      );
      await until(() =>
        api.provider
          .getChildren({ kind: 'folder', folder: polling })
          .some((row) => row.kind === 'active' && row.items.some((r) => r.id === observed.id)),
      );
      await cli(polling, 'stop', observed.id, '--force');
      await until(() =>
        api.provider
          .getChildren({ kind: 'folder', folder: polling })
          .some((row) => row.kind === 'history' && row.items.some((r) => r.id === observed.id)),
      );
      check.equal(attempts, 1);
    } finally {
      native.watch = watch;
    }
    await fs.writeFile(
      process.env.RUNFADER_TEST_RESULT,
      JSON.stringify({
        platform: process.platform,
        version: ext.packageJSON.version,
        projects: graph.projects?.length || folders.length,
        metrics: sampledProcesses,
        siblingWindow: true,
        polling: true,
        guide: guide.step,
        clients: 2,
      }),
    );
  } finally {
    await peer?.dispose();
    demo?.dispose();
    panel?.dispose();
    for (const folder of [...folders, sibling, polling])
      for (const run of await cli(folder, 'ps', '--active-only'))
        await cli(folder, 'stop', run.id, '--force');
  }
};
