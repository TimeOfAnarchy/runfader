const assert = require('node:assert/strict');
const path = require('node:path');
const { execFile } = require('node:child_process');
const { promisify } = require('node:util');
const vscode = require('vscode');
const fs = require('node:fs/promises');
const execute = promisify(execFile);
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function eventually(check) {
  const end = Date.now() + 12000;
  while (Date.now() < end) {
    const value = await check();
    if (value) return value;
    await pause(100);
  }
  throw Error('Timed out waiting for extension state');
}

exports.run = async () => {
  const ext = vscode.extensions.getExtension('timeofanarchy.runfader');
  assert.ok(ext);
  const api = await ext.activate();
  await api.ready;
  const folder = vscode.workspace.workspaceFolders[0];
  const definitions = api.mcpProvider.provideMcpServerDefinitions();
  assert.deepEqual(
    definitions.map((d) => d.args),
    [['--project', folder.uri.fsPath, 'mcp']],
  );
  assert.equal(definitions[0].cwd.fsPath, folder.uri.fsPath);
  assert.ok((await fs.stat(definitions[0].command)).isFile());
  const cli = async (...args) =>
    JSON.parse(
      (
        await execute(
          path.join(ext.extensionPath, 'bin', 'runfader.exe'),
          ['--json', '--project', folder.uri.fsPath, ...args],
          { windowsHide: true },
        )
      ).stdout,
    );
  const find = async (id, kind) => {
    const group = (await api.provider.getChildren()).find(
      (g) => g.kind === kind,
    );
    if (!group) return;
    const items = await api.provider.getChildren(group);
    const rows = kind === 'history'
      ? (await Promise.all(items.map(task => api.provider.getChildren(task)))).flat()
      : items;
    return rows.find(n => n.run.id === id);
  };
  const probe = require('node:net').createServer().listen(0, '127.0.0.1');
  await require('node:events').once(probe, 'listening');
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const task = await cli(
    '--agent', '--session', 'editor-original',
    'run',
    '--name',
    'live-check',
    '--port', String(port),
    '--',
    'powershell.exe',
    '-NoProfile',
    '-Command',
    'Write-Output ("view-log-" + $PID); Start-Sleep -Seconds 1; Write-Output ("tail-log-" + $PID); Start-Sleep -Seconds 60',
  );
  // Deliberately collide with the built-in service "stack".
  const detected = 'fixture: stack';
  const provider = vscode.tasks.registerTaskProvider('runfaderFixture', {
    provideTasks: () => [
      new vscode.Task(
        { type: 'runfaderFixture', id: 'example' },
        folder,
        'stack',
        'fixture',
        new vscode.ProcessExecution('powershell.exe', [
          '-NoProfile',
          '-Command',
          'Write-Output provider-discovery',
        ]),
      ),
    ],
    resolveTask: () => undefined,
  });
  async function mcp(name, args) {
    const packets = [
      {
        method: 'initialize',
        id: 1,
        params: {
          protocolVersion: '2025-06-18',
          clientInfo: { name: 'editor parity test', version: '1' },
          capabilities: {},
        },
      },
      { method: 'notifications/initialized' },
      { method: 'tools/call', id: 2, params: { name, arguments: args } },
    ];
    const raw = await new Promise((resolve, reject) => {
      const child = execFile(
        definitions[0].command,
        definitions[0].args,
        { windowsHide: true },
        (err, stdout) => (err ? reject(err) : resolve(stdout)),
      );
      child.stdin.end(
        packets
          .map((m) => JSON.stringify({ jsonrpc: '2.0', ...m }))
          .join('\n') + '\n',
      );
    });
    const result = JSON.parse(raw.trim().split(/\r?\n/).at(-1)).result;
    assert.equal(result.isError, false, result.content[0].text);
    return JSON.parse(result.content[0].text);
  }
  try {
    await fs.writeFile(
      path.join(folder.uri.fsPath, 'runfader.json'),
      JSON.stringify({
        services: {
          probe: {
            shutdown: { argv: ['powershell.exe', '-NoProfile', '-Command', 'exit 0'], force_after_ms: 'never' },
            argv: [
              'powershell.exe',
              '-NoProfile',
              '-Command',
              'Start-Sleep 30',
            ],
          },
          stack: { depends_on: ['probe'] },
        },
      }),
    );
    await fs.writeFile(
      path.join(folder.uri.fsPath, 'runfader.map.json'),
      JSON.stringify({
        nodes: { probe: { label: 'Probe', task: 'dev:service' } },
      }),
    );
    const entries = await api.listTasks(folder);
    assert.equal(entries.find((e) => e.name === 'stack').service, 'stack');
    assert.deepEqual(entries, (await mcp('list_tasks', { limit: 100 })).tasks);
    assert.ok(
      entries.some((e) => e.name === detected),
      'provider task should appear in catalog: ' + JSON.stringify(entries),
    );
    const providerRun = (await mcp('run_task', { name: detected })).runs[0];
    assert.equal((await cli('wait', providerRun.id)).exit_code, 0);
    assert.match(
      (await cli('logs', providerRun.id)).text,
      /provider-discovery/,
    );
    const data = { catalog: new Map(entries.map((e) => [e.name, e])) };
    assert.ok(
      data.catalog.has('compound'),
      'Configured compound task missing: ' + [...data.catalog.keys()],
    );
    const terminals = vscode.window.terminals.length;
    const quoted = await api.launchTask(
      folder,
      data.catalog.get('shell-args'),
      data,
    );
    assert.equal((await cli('wait', quoted.id)).exit_code, 0);
    assert.match((await cli('logs', quoted.id)).text, /a b & c's \$literal/);
    const compound = await api.launchTask(
      folder,
      data.catalog.get('compound'),
      data,
    );
    assert.equal((await cli('wait', compound.id)).exit_code, 0);
    const output = (await cli('logs', compound.id)).text;
    assert.equal(output.split('fixture value').length, 2);
    assert.match(output, /dir with spaces/);
    const rerun = await cli('--agent', 'restart', compound.id);
    assert.equal((await cli('wait', rerun.id)).exit_code, 0);
    const fail = await api.launchTask(
      folder,
      data.catalog.get('failure'),
      data,
    );
    assert.equal((await cli('wait', fail.id)).exit_code, 4);
    assert.doesNotMatch((await cli('logs', fail.id)).text, /fixture value/);
    const [probe] = await cli('up', 'stack');
    try {
      const [same] = await api.launchTask(
        folder,
        data.catalog.get('dev:service'),
        data,
      );
      assert.equal(same.id, probe.id);
      assert.equal(
        (await mcp('run_task', { name: 'dev:service' })).runs[0].id,
        probe.id,
      );
      assert.deepEqual(await cli('groups'), ['stack']);
      const graph = await cli('graph');
      assert.deepEqual(await mcp('map', {}), graph);
      assert.equal(graph.nodes.find((n) => n.id === 'stack').active, 1);
      const panel = await vscode.commands.executeCommand(
        'runfader.map',
        folder,
      );
      assert.ok(
        panel?.webview.html.includes('runfader') ||
          panel?.webview.html.includes('Runfader'),
      );
      assert.ok(panel.webview.html.includes('id="stop-agent-runs"'));
      let rendered;
      const post = panel.webview.postMessage.bind(panel.webview);
      panel.webview.postMessage = message => {
        if (message.type === 'state') rendered = message.graph;
        return post(message);
      };
      await vscode.commands.executeCommand('runfader.refresh');
      assert.deepEqual(await eventually(() => rendered), graph);
      panel.dispose();
      const activeProbe = await eventually(() => find(probe.id, 'active'));
      await vscode.commands.executeCommand('runfader.stop', activeProbe);
      const draining = await eventually(async () => {
        const row = await find(probe.id, 'active');
        return row?.run.status === 'stopping' && row;
      });
      assert.match(api.provider.getTreeItem(draining).contextValue, /stopping-force/);
      const stoppingMap = await mcp('map', {});
      assert.equal(stoppingMap.nodes.find((n) => n.id === 'stack').status, 'stopping');
      assert.ok(stoppingMap.nodes.find((n) => n.id === 'probe').run.stoppingSince);
      await vscode.commands.executeCommand('runfader.logs', draining);
      await vscode.commands.executeCommand('runfader.forceStop', draining);
      assert.equal((await cli('wait', probe.id)).stop_method, 'forced');
    } finally {
      await cli('stop', probe.id, '--force');
    }
    assert.equal(vscode.window.terminals.length, terminals);
    const row = await eventually(() => find(task.id, 'active'));
    assert.ok(api.provider.getTreeItem(row).tooltip.includes(String(port)));
    assert.match(api.provider.getTreeItem(row).description, /running/);
    const explained = await vscode.commands.executeCommand('runfader.explain', row);
    assert.equal(explained.run.id, task.id);
    assert.equal(explained.run.owner, 'cli-editor-original');
    assert.ok((await vscode.commands.executeCommand('runfader.doctor')).records > 0);
    await vscode.commands.executeCommand('runfader.logs', row);
    const logged = (pid) =>
      vscode.workspace.textDocuments.some(
        (d) =>
          d.uri.scheme === 'output' && d.getText().includes('view-log-' + pid),
      );
    await eventually(() => logged(task.pid));
    await eventually(() =>
      vscode.workspace.textDocuments.some(
        (d) =>
          d.uri.scheme === 'output' &&
          d.getText().includes('tail-log-' + task.pid),
      ),
    );
    await vscode.commands.executeCommand('runfader.pin', row);
    await assert.rejects(cli('--agent', 'restart', 'live-check'), /pinned/);
    await vscode.commands.executeCommand('runfader.unpin', row);
    const newer = await cli('--agent', '--session', 'editor-qa', 'restart', 'live-check', '--override-lease', '--reason', 'verify log follow');
    const original = await eventually(() => find(task.id, 'history'));
    assert.match(api.provider.getTreeItem(original).tooltip, /restart.*cli-editor-qa.*verify log follow/);
    const next = await eventually(() => find(newer.id, 'active'));
    const agentRow = api.provider.getTreeItem(next);
    assert.match(agentRow.description, /cli-editor-qa.*verify log follow/);
    assert.match(agentRow.tooltip, /cli-editor-qa/);
    const mapped = (await cli('graph')).nodes.find(n => n.run?.id === newer.id);
    assert.deepEqual([mapped.run.session, mapped.run.reason], ['cli-editor-qa', 'verify log follow']);
    await eventually(() => logged(newer.pid));
    await vscode.commands.executeCommand('runfader.stopAgentRuns');
    const stopped = await eventually(() => find(newer.id, 'history'));
    const stoppedRow = api.provider.getTreeItem(stopped);
    assert.doesNotMatch(stoppedRow.description, /(?:exit|код) -?\d/i);
    assert.match(stoppedRow.description, /\d/);
    assert.match(stoppedRow.tooltip, /(?:exit|код) -?\d+/i);
    const failure = await find(fail.id, 'history');
    assert.match(api.provider.getTreeItem(failure).description, /(?:exit|код) 4/i);
    const history = (await api.provider.getChildren()).find(n => n.kind === 'history');
    const generations = (await api.provider.getChildren(history)).filter(n => n.label === 'live-check');
    assert.equal(generations.length, 1);
    const historyRows = await api.provider.getChildren(generations[0]);
    assert.deepEqual(historyRows.map(n => n.run.id), [newer.id, task.id]);
    for (const generation of historyRows) {
      const { command, arguments: args } = api.provider.getTreeItem(generation).command;
      await vscode.commands.executeCommand(command, ...args);
      await eventually(() => logged(generation.run.pid));
    }
    assert.equal((await cli('ps', newer.id)).stopped_by, 'human');
    const { sgrFilter } = require(path.join(ext.extensionPath, 'color-log.js'));
    const ansi = sgrFilter();
    assert.equal(
      ansi('one\x1b[') +
        ansi('32mgreen\x1b]0;title') +
        ansi('\x07\x1b[2J\x1b[0m\n'),
      'one\x1b[32mgreen\x1b[0m\r\n',
    );
    await vscode.commands.executeCommand('runfader.logsColor', next);
    const viewer = await eventually(() =>
      vscode.window.terminals.find((t) => t.name === 'Runfader · Color Log'),
    );
    viewer.dispose();
    const slots = [require('node:net').createServer(), require('node:net').createServer()];
    await Promise.all(slots.map(s => require('node:events').once(s.listen(0, '127.0.0.1'), 'listening')));
    const [blue, green] = slots.map(s => s.address().port);
    await Promise.all(slots.map(s => new Promise(resolve => s.close(resolve))));
    const manifest = path.join(folder.uri.fsPath, 'runfader.json');
    const config = JSON.parse(await fs.readFile(manifest, 'utf8'));
    config.services.preview = {
      argv: ['powershell.exe', '-NoProfile', '-Command',
        '$s=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,[int]$env:PORT); $s.Start(); Start-Sleep 45'],
      ready_tcp: blue, crossfade_port: green, shutdown: { force_after_ms: 0 },
    };
    await fs.writeFile(manifest, JSON.stringify(config));
    const [first] = await cli('up', 'preview');
    try {
      const preview = await eventually(() => find(first.id, 'active'));
      assert.match(api.provider.getTreeItem(preview).contextValue, /-crossfade-/);
      assert.match(api.provider.getTreeItem(preview).contextValue, /-probe-/);
      assert.equal((await cli('health', first.id)).ready, true);
      assert.equal((await cli('down', 'preview', '--plan')).steps[0].action, 'stop');
      await vscode.commands.executeCommand('runfader.crossfade', preview);
      const active = await cli('ps', 'preview');
      assert.notEqual(active.id, first.id);
      assert.equal(active.crossfade.port, green);
      assert.equal((await cli('wait', first.id)).status, 'stopped');
      // Palette commands receive no tree item. The newest eligible run is preview.
      for (const [command, done] of [
        ['pin', r => r.pinned], ['unpin', r => !r.pinned], ['stop', r => r.status === 'stopped'],
      ]) {
        const action = vscode.commands.executeCommand('runfader.' + command);
        try {
          await eventually(async () => {
            await vscode.commands.executeCommand('workbench.action.acceptSelectedQuickOpenItem');
            return done(await cli('ps', active.id));
          });
        } finally {
          await vscode.commands.executeCommand('workbench.action.closeQuickOpen');
          await action;
        }
      }
    } finally {
      await cli('stop', 'preview', '--force');
    }
    await cli(
      'run',
      '--name',
      'editor-survivor',
      '--',
      'powershell.exe',
      '-NoProfile',
      '-Command',
      'Write-Output "independent"; Start-Sleep -Seconds 60',
    );
    await fs.writeFile(process.env.RUNFADER_TEST_RESULT, 'passed', 'utf8');
  } finally {
    provider.dispose();
    await cli('stop', 'live-check');
  }
};
