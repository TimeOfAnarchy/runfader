const vscode = require('vscode');
const fs = require('node:fs');
const path = require('node:path');
const { execFile } = require('node:child_process');
const { parameters } = require('./task-catalog');
const { provide } = require('./catalog-provider');
const { runLabel, live: isLive } = require('./project-map');
const { colorLog } = require('./color-log');
const { observers } = require('./observer');
const { runStatus } = require('./run-status');
const { historyTasks, runCount, clearHistory } = require('./history');
const { dashboards } = require('./dashboard');
const { formatUsage } = require('./workspace-map');
const { planLines, explainLines, doctorLines, describeHealth } = require('./diagnostics');
const ru = vscode.env.language.startsWith('ru');
const ui = (en, translated) => (ru ? translated : en);
const pickTitle = ui('Run a task…', 'Запустить задачу…');
const mapTitle = ui('Process map', 'Карта процессов');
const runActions = {
  explain: [ui('Explain run', 'Владелец и зависимости')],
  health: [ui('Check service health', 'Проверить готовность'), r => isLive(r.status) && r.probe],
  adopt: [ui('Take over agent run', 'Забрать процесс агента'), r => r.actor === 'agent' && r.status === 'running' && (!r.crossfade || r.name)],
  cancelRestart: [ui('Cancel pending restart', 'Отменить перезапуск'), r => r.pending_restart],
  stop: [ui('Stop', 'Остановить'), r => ['starting', 'running', 'lost'].includes(r.status)],
  forceStop: [ui('Force stop', 'Завершить принудительно'), r => isLive(r.status) && r.shutdown],
  restart: [ui('Restart', 'Перезапустить'), (r, latest) => latest && (!r.crossfade || r.name)],
  crossfade: [ui('Crossfade', 'Кроссфейд'), (r, latest) => latest && r.crossfade && r.name && r.status === 'running'],
  pin: [ui('Pin', 'Закрепить'), r => !r.pinned && (!r.crossfade || r.name || !isLive(r.status))],
  unpin: [ui('Unpin', 'Открепить'), r => r.pinned],
  logs: [ui('Open run log', 'Открыть журнал')],
  logsColor: [ui('Open color log', 'Открыть цветной журнал')],
};
const historyTime = new Intl.DateTimeFormat(vscode.env.language, {
  day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit',
});
const historyStatus = {
  stopped: ui('Stopped', 'Остановлен'),
  exited: ui('Completed', 'Завершён'),
  failed: ui('Failed', 'Сбой'),
  lost: ui('Supervisor lost', 'Связь потеряна'),
};

let deactivate;
function activate(context) {
  const binary = context.asAbsolutePath(
    path.join(
      'bin',
      process.platform === 'win32' ? 'runfader.exe' : 'runfader',
    ),
  );
  const changed = new vscode.EventEmitter();
  const watched = new Map();
  const retryWatchAfter = new Map();
  const demos = new WeakSet();
  const peerDirectory = path.join(context.globalStorageUri.fsPath, 'open-folders');
  const metrics = new Map();
  function getMetrics(folder, run) {
    const reading = metrics.get(folder.uri.toString())?.get(run.id);
    if (reading && run.pid && reading.pid === run.pid && isLive(run.status)) return reading;
  }
  const cache = new Map();
  const warnings = new Map();
  const retryFolders = new Set();
  const channel = vscode.window.createOutputChannel('Runfader');
  const diagnostics = vscode.window.createOutputChannel('Runfader · ' + ui('Diagnostics', 'Диагностика'));
  const colors = colorLog(() => {
    if (logSession?.color) closeLog();
  });
  const status = runStatus(vscode, ui, (item) => showLog(item, { follow: false }), reportError);
  const workspaces = () =>
    (vscode.workspace.workspaceFolders || []).filter(
      (folder) =>
        folder.uri.scheme === 'file' ||
        (folder.uri.scheme === 'vscode-remote' &&
          vscode.env.remoteName &&
          context.extension.extensionKind === vscode.ExtensionKind.Workspace),
    );
  let refreshTimer;
  const pendingFolders = new Set();
  let loading, refreshAll = false, probing = false;
  let logSession;
  let closed = false;

  const mcpProvider = {
    onDidChangeMcpServerDefinitions:
      vscode.workspace.onDidChangeWorkspaceFolders,
    provideMcpServerDefinitions() {
      return workspaces().map((folder) => {
        const server = new vscode.McpStdioServerDefinition(
          'Runfader · ' + folder.name,
          binary,
          ['--project', folder.uri.fsPath, 'mcp'],
          {},
          context.extension.packageJSON.version,
        );
        server.cwd = folder.uri;
        return server;
      });
    },
  };
  if (vscode.lm?.registerMcpServerDefinitionProvider) {
    context.subscriptions.push(
      vscode.lm.registerMcpServerDefinitionProvider(
        'runfader.local',
        mcpProvider,
      ),
    );
  }

  function optionsFor(folder) {
    return {
      cwd: folder.uri.fsPath,
      env: demos.has(folder)
        ? { ...process.env, RUNFADER_STATE_DIR: path.join(folder.uri.fsPath, '.state') }
        : undefined,
    };
  }
  const observer = observers(binary, optionsFor);

  function cliInput(folder, args, input) {
    return new Promise((resolve, reject) => {
      const child = execFile(
        binary,
        ['--json', '--project', folder.uri.fsPath, ...args],
        {
          ...optionsFor(folder),
          windowsHide: true,
          encoding: 'utf8',
          maxBuffer: 16 * 1024 * 1024,
          timeout: ['location', 'graph', 'ps', 'activity', 'stats', 'connect'].includes(args[0])
            ? 10000
            : 0,
        },
        (err, stdout, stderr) => {
          if (err) {
            err.stderr = stderr;
            reject(err);
            return;
          }
          try {
            const result = JSON.parse(stdout);
            if (args[0] === 'ps' && args.length === 1) {
              const id = folder.uri.toString();
              if (stderr.trim()) warnings.set(id, stderr.trim());
              else warnings.delete(id);
            }
            resolve(result);
          } catch (e) {
            reject(e);
          }
        },
      );
      child.stdin.on('error', (e) => {
        if (e.code !== 'EPIPE') reject(e);
      });
      child.stdin.end(input);
    });
  }
  const cli = (folder, ...args) =>
    folder.peer && args[0] === 'graph'
      ? observer.read(folder, { op: 'graph' })
      : cliInput(folder, args);
  // Watchers and task providers need the same location during activation.
  const locations = new Map();
  function locationFor(folder) {
    const id = folder.uri.toString();
    if (!locations.has(id)) {
      locations.set(id, cli(folder, 'location').finally(() => locations.delete(id)));
    }
    return locations.get(id);
  }
  const sources = new Map();
  async function registerSources() {
    const folders = workspaces();
    for (const [id, source] of sources)
      if (!folders.some((f) => f.uri.toString() === id)) {
        sources.delete(id);
        source.then(
          (s) => s.dispose(),
          () => {},
        );
      }
    for (const folder of folders) {
      const id = folder.uri.toString();
      if (sources.has(id)) continue;
      const source = locationFor(folder).then((storage) =>
        provide(folder, storage, peerDirectory),
      );
      sources.set(id, source);
      source.catch(() => {
        if (sources.get(id) === source) sources.delete(id);
      });
    }
    for (const result of await Promise.allSettled(sources.values()))
      if (result.status === 'rejected') reportError(result.reason);
  }

  function schedule(id) {
    if (closed) return;
    if (typeof id === 'string') pendingFolders.add(id);
    else refreshAll = true;
    if (!loading && !refreshTimer) {
      refreshTimer = setTimeout(() => {
        refreshTimer = undefined;
        flushChanges().catch(reportError);
      }, 120);
    }
  }

  function reportError(error) {
    if (error instanceof vscode.CancellationError) return;
    vscode.window.showErrorMessage(
      String(error.stderr || error.message || error).trim(),
    );
  }

  function refresh() {
    refreshAll = true;
    return flushChanges();
  }

  function refreshFolder(folder) {
    pendingFolders.add(folder.uri.toString());
    return flushChanges();
  }

  function flushChanges() {
    if (closed) return Promise.resolve();
    if (loading) return loading;
    clearTimeout(refreshTimer);
    refreshTimer = undefined;
    loading = (async () => {
      try {
        while (!closed && (refreshAll || pendingFolders.size)) {
          const affected = refreshAll ? undefined : new Set(pendingFolders);
          pendingFolders.clear();
          refreshAll = false;
          await readSnapshots(affected);
        }
      } finally { loading = undefined; }
    })();
    return loading;
  }

  // Releasing live.lock on a supervisor crash does not generate a state
  // notification. Check just active IDs, even when their logs are silent.
  async function probeActive() {
    if (closed || loading || probing) return;
    probing = true;
    const key = runs => JSON.stringify(runs.filter(r => isLive(r.status))
      .map(r => [r.id, r.status, r.pid, r.pinned, r.name, r.owner, r.actor, !!r.pending_restart]));
    try {
      await board.updatePeers();
      const folders = [...workspaces(), ...board.extraFolders()];
      for (const id of metrics.keys()) {
        if (!folders.some((f) => f.uri.toString() === id)) metrics.delete(id);
      }
      let updated = false;
      await Promise.all(
        folders.map(async (folder) => {
          const id = folder.uri.toString();
          const prior = cache.get(id);
          const external = demos.has(folder) || folder.peer;
          if (!external && (!prior || retryFolders.has(id))) return schedule(id);
          // Recursive watchers are unavailable on some filesystems. The
          // regular activity tick also drives polling in that case.
          if (!external && !watched.has(id)) {
            schedule(id);
            if (!view.visible && !board.isVisible(folder)) return;
          }
          if (!external && !prior.some((r) => isLive(r.status))) {
            metrics.delete(id);
            return;
          }
          try {
            if (!external && !view.visible && !board.isVisible(folder)) {
              metrics.delete(id);
              if (key(await observer.read(folder, { op: 'activity' })) !== key(prior)) schedule(id);
              return;
            }
            const sample = await observer.read(folder, { op: 'stats' });
            if (closed) return;
            metrics.set(
              id,
              new Map(
                sample.runs.map((r) => [
                  r.id,
                  {
                    pid: r.pid,
                    cpu: r.cpu_percent,
                    ram: r.rss_bytes,
                    count: r.processes,
                    partial: !!r.partial,
                    sampled: sample.sampled_ms,
                  },
                ]),
              ),
            );
            updated = true;
            if (!external && key(sample.runs) !== key(prior)) schedule(id);
            if (demos.has(folder)) board.checkDemo(folder, sample.runs);
          } catch {
            updated = metrics.delete(id) || updated;
            if (!external) schedule(id);
          }
        }),
      );
      if (!closed && updated) {
        if (view.visible) changed.fire();
        board.updateMetrics();
      }
    } finally { probing = false; }
  }

  async function readSnapshots(affected) {
    const folders = workspaces();
    for (const id of new Set([...watched.keys(), ...retryWatchAfter.keys(), ...cache.keys()])) {
      if (!folders.some((f) => f.uri.toString() === id)) {
        watched.get(id)?.close();
        watched.delete(id);
        observer.close(id);
        if (logSession?.folder.uri.toString() === id) closeLog();
        retryWatchAfter.delete(id);
        warnings.delete(id);
        retryFolders.delete(id);
      }
    }
    const results = await Promise.allSettled(
      folders.map(async (folder) => {
        const id = folder.uri.toString();
        if (affected && !affected.has(id) && cache.has(id) && !retryFolders.has(id))
          return [folder, cache.get(id)];
        affected?.add(id);
        if (!watched.has(id) && Date.now() >= (retryWatchAfter.get(id) || 0)) {
          const location = await locationFor(folder);
          if (!closed && !watched.has(id)) {
            const fallback = (error) => {
              retryWatchAfter.set(id, Date.now() + 30000);
              diagnostics.appendLine(`Polling ${folder.name} · ${error.message}`);
            };
            const changedFile = (event, filename) => {
              const file = String(filename || '');
              const base = path.basename(file);
              if (
                !file ||
                (event === 'rename' && file === base && base.startsWith('r-')) ||
                [
                  'state.json',
                  'final.json',
                  'stop.json',
                  'force.json',
                  'handoff.json',
                  'pinned',
                  'groups.json',
                  'log-warning.json',
                  'adopted.json',
                  'restart.json',
                ].includes(base)
              )
                schedule(id);
              if (
                logSession?.folder.uri.toString() === id &&
                (!file ||
                  (['output.log', 'state.json', 'final.json'].includes(base) &&
                    path.basename(path.dirname(file)) === logSession.id))
              ) {
                queueLog(logSession);
              }
            };
            try {
              const watcher = fs.watch(location, { recursive: true }, changedFile);
              watcher.on('error', (error) => {
                if (closed || watched.get(id) !== watcher) return;
                watcher.close();
                watched.delete(id);
                fallback(error);
                schedule(id);
              });
              watched.set(id, watcher);
              retryWatchAfter.delete(id);
            } catch (error) {
              fallback(error);
            }
          }
        }
        return [folder, await cli(folder, 'ps')];
      }),
    );
    if (closed) return;
    const snapshots = results.map((result, index) => {
      const folder = folders[index], id = folder.uri.toString();
      if (result.status === 'fulfilled') {
        retryFolders.delete(id);
        return result.value;
      }
      retryFolders.add(id);
      const error = result.reason;
      warnings.set(id, ui('Refresh failed. ', 'Ошибка обновления. ') +
        String(error.stderr || error.message || error).trim());
      return [folder, cache.get(id) || []];
    });
    status.update(snapshots, cache);
    for (const id of cache.keys()) {
      if (!folders.some((f) => f.uri.toString() === id)) cache.delete(id);
    }
    // A failed initial read is not an empty project. Otherwise the first
    // successful retry raises notifications for old agent failures.
    for (const [folder, runs] of snapshots) {
      const id = folder.uri.toString();
      if (!retryFolders.has(id)) cache.set(id, runs);
    }
    changed.fire();
    board.updateAll(affected);
    if (logSession && !logSession.ended) {
      const run = cache.get(logSession.folder.uri.toString())?.find((r) => r.id === logSession.id);
      if (run && !isLive(run.status)) queueLog(logSession);
    }
    if (logSession?.followName) {
      const latest = cache
        .get(logSession.folder.uri.toString())
        ?.find((run) => run.name === logSession.followName);
      if (latest && latest.id !== logSession.id) {
        await showLog(
          { folder: logSession.folder, run: latest },
          { continuing: true, color: logSession.color },
        );
      }
    }
  }

  function folderItems(folder) {
    const runs = cache.get(folder.uri.toString()) || [];
    const live = runs.filter((r) => isLive(r.status));
    const ended = runs.filter((r) => !isLive(r.status));
    return [
      ...(warnings.has(folder.uri.toString()) ? [{
        kind: 'warning', folder, label: ui('Incomplete process list', 'Неполный список процессов'),
        detail: warnings.get(folder.uri.toString()),
      }] : []),
      {
        kind: 'shortcut',
        folder,
        label: pickTitle,
        command: 'pickTask',
        icon: 'play',
      },
      {
        kind: 'shortcut',
        folder,
        label: mapTitle,
        command: 'map',
        icon: 'type-hierarchy',
      },
      { kind: 'active', folder, label: ui('Current runs', 'Сейчас'), items: live },
      {
        kind: 'shortcut',
        folder,
        label: ui('Connect an agent…', 'Подключить агента…'),
        command: 'connect',
        icon: 'plug',
      },
      ...(!runs.length
        ? [
            {
              kind: 'shortcut',
              folder,
              label: ui('Try the live demo', 'Попробовать демо'),
              command: 'demo',
              icon: 'beaker',
            },
          ]
        : []),
      { kind: 'history', folder, label: ui('Run history', 'История запусков'), items: ended },
    ].filter(item => !item.items || item.items.length);
  }
  const provider = {
    onDidChangeTreeData: changed.event,
    getChildren(item) {
      if (!item) {
        const folders = workspaces();
        return folders.length === 1
          ? folderItems(folders[0])
          : [
              ...(folders.length > 1
                ? [
                    {
                      kind: 'shortcut',
                      label: ui('All projects map', 'Карта всех проектов'),
                      command: 'mapAll',
                      icon: 'type-hierarchy',
                    },
                  ]
                : []),
              ...folders.map((folder) => ({ kind: 'folder', folder })),
            ];
      }
      if (item.kind === 'folder') return folderItems(item.folder);
      if (item.kind === 'history') return historyTasks(item.folder, item.items);
      if (item.kind === 'active' || item.kind === 'historyTask')
        return item.items.map((run) => ({
          kind: 'run',
          folder: item.folder,
          run,
          history: item.kind === 'historyTask',
        }));
      return [];
    },
    getTreeItem(item) {
      const { Expanded, Collapsed, None } = vscode.TreeItemCollapsibleState;
      if (item.kind === 'warning') {
        const row = new vscode.TreeItem(item.label, None);
        row.iconPath = new vscode.ThemeIcon('warning', new vscode.ThemeColor('list.warningForeground'));
        row.tooltip = item.detail;
        row.command = { command: 'runfader.refresh', title: ui('Retry', 'Обновить') };
        return row;
      }
      if (item.kind === 'shortcut') {
        const row = new vscode.TreeItem(item.label, None);
        row.iconPath = new vscode.ThemeIcon(item.icon);
        row.command = {
          command: 'runfader.' + item.command,
          title: item.label,
          arguments: [item.folder],
        };
        return row;
      }
      if (item.kind === 'folder') {
        const row = new vscode.TreeItem(item.folder.name, Expanded);
        row.id = item.folder.uri.toString();
        row.iconPath = new vscode.ThemeIcon('root-folder');
        return row;
      }
      if (['active', 'history', 'historyTask'].includes(item.kind)) {
        const row = new vscode.TreeItem(
          item.label,
          item.kind === 'active' ? Expanded : Collapsed,
        );
        row.id = item.folder.uri.toString() + '#' + item.kind + (item.key || '');
        row.description = item.kind === 'active' ? String(item.items.length) : runCount(item.items.length, ui);
        row.contextValue = item.kind;
        if (item.kind === 'historyTask') row.tooltip = item.items[0].cwd;
        return row;
      }
      const r = item.run;
      const result = historyStatus[r.status] || r.status;
      const row = new vscode.TreeItem(item.history ? result : runLabel(r), None);
      row.id = item.folder.uri.toString() + '#' + r.id;
      const exit = r.exit_code == null ? '' : ui('exit ', 'код ') + r.exit_code;
      const when = r.ended_ms != null ? historyTime.format(r.ended_ms)
        : ui('Started ', 'Запущен ') + historyTime.format(r.created_ms);
      const activeStatus = r.status === 'stopping' ? ui('Stopping…', 'Завершается…') : r.status;
      const usage = getMetrics(item.folder, r);
      row.description = [
        item.history ? '' : activeStatus,
        formatUsage(usage),
        r.status === 'failed' ? exit : '',
        item.history ? when : '',
        r.lease_history?.length ? ui('Lease override', 'Вмешательство агента') : '',
        [r.client || r.actor, r.owner?.startsWith('mcp-') ? r.owner.slice(4, 12) : r.owner]
          .filter(Boolean).join(' · '),
        r.reason,
        r.recovery?.next_retry_ms && ui('Retry pending', 'Ожидает повтора'),
        r.pending_restart && ui('Restart pending', 'Ожидает перезапуска'),
        r.adopted && ui('Adopted', 'Передан разработчику'),
        r.log_warning && ui('Log warning', 'Проблема журнала'),
        r.pinned ? 'pinned' : '',
      ]
        .filter(Boolean)
        .join(' · ');
      row.tooltip = [
        usage &&
          formatUsage(usage) +
            ' · ' +
            usage.count +
            ui(' processes', ' проц.') +
            (usage.partial ? ui(' (partial)', ' (неполные данные)') : ''),
        r.reason && ui('Launch reason · ', 'Цель запуска · ') + r.reason,
        r.owner && ui('Session · ', 'Сессия · ') + r.owner,
        r.argv.join(' '),
        r.cwd,
        r.id,
        r.reserved_ports?.length && ui('Reserved TCP ports · ', 'Заявленные TCP-порты · ') + r.reserved_ports.join(', '),
        ui('Started ', 'Запущен ') + new Date(r.created_ms).toLocaleString(),
        r.ended_ms != null && ui('Ended ', 'Завершён ') + new Date(r.ended_ms).toLocaleString(),
        exit,
        r.error,
        r.log_warning && ui('Log warning · ', 'Проблема журнала · ') + r.log_warning.message,
        r.lease_history_error && ui('Lease history unavailable · ', 'История аренды недоступна · ') + r.lease_history_error,
        ...(r.lease_history || []).map(e => [
          ui('Lease override', 'Вмешательство агента'),
          historyTime.format(e.at_ms), e.action, e.client, e.session || 'CLI', e.reason,
        ].filter(Boolean).join(' · ')),
      ]
        .filter(Boolean)
        .join('\n');
      const live = isLive(r.status);
      const icon =
        {
          running: 'pulse',
          starting: 'loading',
          stopping: 'watch',
          exited: 'pass',
          failed: 'error',
          stopped: 'debug-stop',
          lost: 'warning',
        }[r.status] || 'circle-outline';
      const color = {
        running: 'testing.iconPassed',
        failed: 'testing.iconFailed',
        lost: 'list.warningForeground',
        stopping: 'list.warningForeground',
      }[r.status];
      row.iconPath = new vscode.ThemeIcon(
        icon,
        color && new vscode.ThemeColor(color),
      );
      row.contextValue =
        'run-' +
        (r.status === 'stopping' ? 'stopping' : live ? 'live' : 'finished') +
        (live && r.shutdown ? '-force' : '') +
        (r.crossfade && r.name && r.status === 'running' ? '-crossfade' : '') +
        (runActions.health[1](r) ? '-probe' : '') +
        (runActions.adopt[1](r) ? '-adoptable' : '') +
        (r.pending_restart ? '-restarting' : '') +
        '-' +
        (r.pinned ? 'pinned' : 'free');
      row.command = {
        command: 'runfader.logs',
        title: 'Open Run Log',
        arguments: [item],
      };
      return row;
    },
  };

  const view = vscode.window.createTreeView('runfader.runs', {
    treeDataProvider: provider,
    showCollapseAll: true,
  });
  async function pickFolder() {
    const folders = workspaces();
    if (!folders.length)
      throw Error('Open a local workspace folder to use Runfader.');
    return folders.length === 1
      ? folders[0]
      : vscode.window.showWorkspaceFolderPick();
  }
  async function pickRun(command) {
    const folder = await pickFolder();
    if (!folder) return;
    const names = new Set();
    const items = [];
    const [title, accepts] = runActions[command];
    for (const run of await cli(folder, 'ps')) {
      const latest = !run.name || !names.has(run.name);
      if (run.name) names.add(run.name);
      if (accepts && !accepts(run, latest)) continue;
      items.push({
        label: runLabel(run), description: run.status + ' · ' + run.id,
        folder, run, history: !isLive(run.status),
      });
    }
    if (!items.length) {
      vscode.window.showInformationMessage(ui('No matching runs.', 'Нет подходящих запусков.'));
      return;
    }
    return vscode.window.showQuickPick(items, { title: title + ' · ' + folder.name, matchOnDescription: true });
  }
  function queueLog(session, delay = 100) {
    if (session !== logSession || session.ended || closed) return;
    session.dirty = true;
    if (session.timer || session.reading) return;
    session.timer = setTimeout(() => {
      session.timer = undefined;
      loadLog(session).catch(reportError);
    }, delay);
  }
  async function loadLog(session) {
    if (session !== logSession || closed || session.reading) return;
    session.reading = true;
    session.dirty = false;
    let more = false;
    try {
      const { page, active } = await observer.read(session.folder, {
        op: 'logs', id: session.id, plain: !session.color, cursor: session.cursor,
      });
      if (session !== logSession || closed) return;
      const sink = session.color ? colors : channel;
      if (page.truncated_before != null)
        sink.append('\n[Runfader · earlier output expired]\n');
      if (page.text) sink.append(page.text);
      session.cursor = page.next_cursor;
      session.failures = 0;
      more = page.more && page.next_cursor > page.cursor;
      if (!active && !more) {
        // Keep the name to follow a restart, but stop polling the final file.
        session.ended = true;
        session.unwatch?.();
        session.unwatch = undefined;
      }
    } catch (error) {
      if (session !== logSession || closed) return;
      // The failed request may have been triggered by the last write.
      // Retry from the last delivered cursor, even if the file stays quiet.
      if (++session.failures > 2) {
        closeLog();
        throw error;
      }
      session.dirty = true;
    } finally {
      session.reading = false;
      // Coalesce filesystem notifications, not the pages already on disk.
      if (more || session.dirty) queueLog(session, more ? 2 : session.failures * 250 + 100);
    }
  }
  function closeLog(folder) {
    if (!logSession || (folder && logSession.folder !== folder)) return;
    clearTimeout(logSession?.timer);
    logSession?.unwatch?.();
    logSession = undefined;
  }
  function showLog(item, { continuing = false, color = false, follow = !item?.history } = {}) {
    if (!item?.run || closed) return;
    closeLog();
    const latest =
      item.run.name &&
      cache
        .get(item.folder.uri.toString())
        ?.find((run) => run.name === item.run.name);
    const session = {
      folder: item.folder,
      id: item.run.id,
      color,
      follow,
      failures: 0,
      followName: follow && latest?.id === item.run.id ? item.run.name : undefined,
    };
    logSession = session;
    // Windows may coalesce write notifications while a service holds its log
    // open. Stat only the selected log; start a reader only if its size changes.
    if (isLive(item.run.status)) {
      const onSize = (current, previous) => {
        if (
          current.size !== previous.size ||
          current.mtimeMs !== previous.mtimeMs ||
          current.ino !== previous.ino
        )
          queueLog(session);
      };
      fs.watchFile(
        item.run.log_path,
        { interval: 650, persistent: false },
        onSize,
      );
      session.unwatch = () => fs.unwatchFile(item.run.log_path, onSize);
    }
    const header = [runLabel(item.run), item.run.id, item.run.actor].join(
      '  ·  ',
    );
    if (color) {
      if (continuing) colors.append('\n' + header + '\n');
      else colors.reset(header);
    } else {
      if (continuing) channel.appendLine('');
      else channel.clear();
      channel.appendLine(header);
      channel.show(true);
    }
    return loadLog(session);
  }
  const register = (name, handler) =>
    context.subscriptions.push(
      vscode.commands.registerCommand('runfader.' + name, async (...args) => {
        try {
          return await handler(...args);
        } catch (error) {
          reportError(error);
        }
      }),
    );
  register('refresh', refresh);
  register('clearHistory', async (item) => {
    const folder = item?.folder || await pickFolder();
    if (!folder) return;
    try {
      await clearHistory(folder, { cli, cliInput, window: vscode.window, ui });
    } finally {
      await refreshFolder(folder);
    }
  });

  async function listTasks(folder) {
    const page = await cli(folder, 'list-tasks');
    if (page.warning) vscode.window.showWarningMessage(page.warning);
    return page.tasks;
  }
  async function launchTask(folder, entry) {
    const params = await parameters(entry);
    const { service, runs } = await cliInput(
      folder,
      ['run-task', '--params-stdin', '--', entry.name],
      JSON.stringify(params),
    );
    await refreshFolder(folder);
    const own = service ? runs.find((r) => r.name === service) : runs[0];
    if (own) await showLog({ folder, run: own });
    else board.show(folder);
    return service ? runs : own;
  }
  async function choose(folder) {
    folder = folder || (await pickFolder());
    if (!folder) return;
    const tasks = await listTasks(folder);
    const items = [];
    for (const entry of tasks) {
      items.push({
        label: entry.name,
        description: entry.service ? 'Runfader · ' + entry.service : entry.source,
        detail:
          entry.unavailable ||
          (entry.source === 'pyproject.toml' && entry.argv?.[1] === '-c'
            ? entry.argv.slice(-2).join(':')
            : entry.argv?.join(' ')),
        entry,
      });
    }
    items.push(
      {
        label: ui('Command', 'Команда'),
        kind: vscode.QuickPickItemKind.Separator,
      },
      { label: ui('Enter a shell command…', 'Ввести команду…'), manual: true },
    );
    const item = await vscode.window.showQuickPick(items, {
      title: pickTitle + ' · ' + folder.name,
      matchOnDescription: true,
    });
    if (item?.manual)
      return vscode.commands.executeCommand('runfader.run', folder);
    if (item) return launchTask(folder, item.entry);
  }
  async function stopAgentRuns(folder, owner) {
    const { requested, skipped, cancelled_restarts: cancelled } = await cli(folder, 'stop-agent-runs',
      ...(owner ? ['--owner', owner] : []));
    const message = requested
      ? ui(`Agent runs requested to stop: ${requested}`, `Остановка запрошена для задач агентов: ${requested}`)
      : ui('No unpinned agent runs to stop', 'Нет незакреплённых задач агентов для остановки');
    const extra = cancelled ? ui(` · Cancelled restarts: ${cancelled}`, ` · Отменено перезапусков: ${cancelled}`) : '';
    vscode.window.setStatusBarMessage(`Runfader · ${folder.name} · ${message}${extra}`, 5000);
    if (skipped?.length) vscode.window.showWarningMessage(ui(
      `Skipped ${skipped.length} unreadable runs in ${folder.name}`, `Не удалось прочитать ${skipped.length} запусков в ${folder.name}`));
    await refreshFolder(folder);
  }
  register('stopAgentRuns', async () => {
    const folder = await pickFolder();
    if (folder) await stopAgentRuns(folder);
  });
  register('stopSession', async () => {
    const folder = await pickFolder();
    if (!folder) return;
    const sessions = new Map();
    for (const r of await cli(folder, 'ps', '--active-only')) {
      if (r.pinned) continue;
      const owner = r.pending_restart?.owner || (r.actor === 'agent' && r.owner);
      if (!owner) continue;
      const names = sessions.get(owner) || [];
      names.push(runLabel(r));
      sessions.set(owner, names);
    }
    if (!sessions.size) return vscode.window.showInformationMessage(ui('No unpinned sessions.', 'Нет сессий с незакреплёнными процессами.'));
    const choice = await vscode.window.showQuickPick([...sessions].map(([label, names]) =>
      ({label, detail: names.join(', ')})), {title: ui('Stop unpinned runs for a session', 'Остановить незакреплённые процессы сессии')});
    if (choice) await stopAgentRuns(folder, choice.label);
  });
  function showReport(folder, lines) {
    diagnostics.replace([folder.name, '', ...lines].join('\n'));
    diagnostics.show(true);
  }
  async function doctor(folder) {
    const result = await cli(folder, 'doctor');
    showReport(folder, doctorLines(result, ui));
    return result;
  }
  register('doctor', async () => {
    const folder = await pickFolder();
    if (folder) return doctor(folder);
  });
  async function previewDown(folder, name) {
    const plan = await cli(folder, 'down', name, '--plan');
    const detail = planLines(plan, ui).join('\n');
    if (!plan.can_apply) return vscode.window.showWarningMessage(
      ui('Cannot stop ', 'Остановка недоступна · ') + name, {modal: true, detail});
    const action = ui('Apply plan', 'Выполнить план');
    const confirmed = await vscode.window.showWarningMessage(
      ui('Stop group ', 'Остановить группу ') + name + '?', {modal: true, detail}, action);
    if (confirmed === action) await cli(folder, 'down', name, '--expect', plan.token);
  }
  async function openService(folder, id) {
    const check = await cli(folder, 'health', id);
    if (check.ready === true && check.kind === 'http' && /^http:\/\/127\.0\.0\.1:\d+$/.test(check.url))
      return vscode.env.openExternal(vscode.Uri.parse(check.url));
    vscode.window.showWarningMessage(describeHealth(check, ui));
  }
  async function inspectRun(folder, id, action) {
    if (action === 'health') {
      const result = await cli(folder, 'health', id);
      const open = ui('Open in browser', 'Открыть в браузере');
      const clicked = await vscode.window.showInformationMessage(describeHealth(result, ui),
        ...(result.url && result.ready ? [open] : []));
      if (clicked === open) await openService(folder, id);
      return result;
    }
    if (action === 'explain') {
      const info = await cli(folder, 'explain', id);
      showReport(folder, explainLines(info, ui));
      return info;
    }
    if (action === 'adopt') {
      const take = ui('Take over', 'Забрать');
      const confirmed = await vscode.window.showInformationMessage(
        ui('Take over this agent run?', 'Забрать процесс агента?'),
        { modal: true, detail: id + '\n' + ui(
          'Keep this process pinned after session shutdown and group teardown. Dependencies remain under their existing owners.',
          'Процесс останется закреплённым после закрытия сессии и остановки группы. У зависимостей сохранятся прежние владельцы.') }, take);
      if (confirmed !== take) return;
      await cli(folder, 'adopt', id);
    } else if (action === 'cancelRestart') await cli(folder, 'cancel-restart', id);
    await refreshFolder(folder);
  }
  for (const action of ['explain', 'adopt', 'health', 'cancelRestart']) {
    register(action, async item => {
      if (!item?.run) item = await pickRun(action);
      if (item?.run) return inspectRun(item.folder, item.run.id, action);
    });
  }
  async function connectAgent(folder, client) {
    folder = folder || (await pickFolder());
    if (!folder) return;
    if (!client) {
      const pick = await vscode.window.showQuickPick(
        [
          { label: 'Codex', id: 'codex', description: '.codex/config.toml' },
          { label: 'Claude Code', id: 'claude', description: '.mcp.json' },
        ],
        { title: ui('Add Runfader to ', 'Подключить Runfader к ') + folder.name },
      );
      if (!pick) return;
      client = pick.id;
    }
    const current = workspaces().find((f) => f.uri.toString() === folder.uri.toString());
    if (!current || !vscode.workspace.isTrusted)
      throw Error(
        ui(
          'Open a trusted workspace to connect an agent.',
          'Откройте доверенный проект для подключения агента.',
        ),
      );
    const codex = client === 'codex';
    const relative = codex ? '.codex/config.toml' : '.mcp.json';
    const uri = vscode.Uri.joinPath(current.uri, ...relative.split('/'));
    const normalize = (file) => (process.platform === 'win32' ? file.toLowerCase() : file);
    if (
      vscode.workspace.textDocuments.some(
        (doc) => doc.isDirty && normalize(doc.uri.fsPath) === normalize(uri.fsPath),
      )
    )
      throw Error(
        ui('Save changes before connecting. ', 'Сначала сохраните изменения в ') + relative,
      );
    const result = await cli(current, 'connect', client);
    await vscode.commands.executeCommand('setContext', 'runfader.agentConnected', true);
    const open = ui('Open configuration', 'Открыть конфигурацию');
    const label = codex ? 'Codex' : 'Claude Code';
    const next = codex
      ? ui('Reopen Codex in this trusted project.', 'Откройте Codex заново в доверенном проекте.')
      : ui(
          'Restart Claude Code and approve the project server.',
          'Перезапустите Claude Code и подтвердите сервер проекта.',
        );
    const action = result.changed
      ? ui('Configured', 'Настроено')
      : ui('Already configured', 'Уже настроено');
    vscode.window
      .showInformationMessage(
        `Runfader · ${label} · ${current.name} · ${action} (${relative}). ${next}`,
        open,
      )
      .then((choice) => {
        if (choice === open) return vscode.window.showTextDocument(uri);
      })
      .then(undefined, reportError);
    return result;
  }
  register('connect', (folder) => connectAgent(folder));
  register('connectCodex', (folder) => connectAgent(folder?.uri ? folder : undefined, 'codex'));
  register('connectClaude', (folder) => connectAgent(folder?.uri ? folder : undefined, 'claude'));
  register('getStarted', () =>
    vscode.commands.executeCommand(
      'workbench.action.openWalkthrough',
      context.extension.id + '#runfader.start',
      false,
    ),
  );
  const board = dashboards(context, {
    peerDirectory,
    closeLog(folder) {
      closeLog(folder);
      observer.close(folder.uri.toString());
    },
    binary,
    demos,
    connectAgent,
    getMetrics,
    ui,
    workspaces,
    pickFolder,
    doctor,
    inspectRun,
    previewDown,
    openService,
    cli,
    choose,
    stopAgentRuns,
    log: showLog,
    refresh: refreshFolder,
    report: reportError,
  });
  register('demo', () => board.showDemo());
  register('mapAll', () => board.show());
  register('pickTask', choose);
  register('map', async (folder) => {
    if (!folder && workspaces().length > 1) return board.show();
    folder = folder || (await pickFolder());
    if (folder) return board.show(folder);
  });
  const configWatcher = vscode.workspace.createFileSystemWatcher(
    '**/{runfader.json,runfader.map.json}',
  );
  context.subscriptions.push(
    configWatcher,
    configWatcher.onDidChange(schedule),
    configWatcher.onDidCreate(schedule),
    configWatcher.onDidDelete(schedule),
  );
  for (const command of ['logs', 'logsColor']) {
    register(command, async item => showLog(item?.run ? item : await pickRun(command), { color: command === 'logsColor' }));
  }
  register('configure', async () => {
    const folder = await pickFolder();
    if (!folder) return;
    const uri = vscode.Uri.joinPath(folder.uri, 'runfader.json');
    try {
      await fs.promises.writeFile(uri.fsPath, '{\n  "services": {}\n}\n', {
        flag: 'wx',
      });
    } catch (error) {
      if (error.code !== 'EEXIST') throw error;
    }
    await vscode.window.showTextDocument(uri);
  });
  register('run', async (folder) => {
    folder = folder || (await pickFolder());
    if (!folder) return;
    const text = await vscode.window.showInputBox({
      title: 'Run a command in ' + folder.name,
      prompt: 'Enter a shell command',
      ignoreFocusOut: true,
    });
    if (!text?.trim()) return;
    const shell =
      process.platform === 'win32'
        ? [
            'powershell.exe',
            '-NoLogo',
            '-NoProfile',
            '-NonInteractive',
            '-Command',
          ]
        : ['/bin/sh', '-c'];
    const run = await cli(folder, 'run', '--', ...shell, text);
    await refreshFolder(folder);
    await showLog({ folder, run });
  });
  for (const command of ['stop', 'forceStop', 'restart', 'crossfade', 'pin', 'unpin']) {
    register(command, async (item) => {
      if (!item?.run) item = await pickRun(command);
      if (!item?.run) return;
      const run = command === 'stop' || command === 'forceStop'
        ? await cli(item.folder, 'stop', item.run.id, '--no-wait', ...(command === 'forceStop' ? ['--force'] : []))
        : await cli(item.folder, command, item.run.id);
      await refreshFolder(item.folder);
      if ((command === 'restart' || command === 'crossfade') && logSession?.follow && logSession.id === item.run.id)
        await showLog({ folder: item.folder, run });
    });
  }
  for (const verb of ['up', 'down']) {
    register(verb, async () => {
      const folder = await pickFolder();
      if (!folder) return;
      const names =
        verb === 'up'
          ? (await listTasks(folder)).map(entry => entry.service).filter(Boolean)
          : await cli(folder, 'groups');
      if (!names.length) {
        vscode.window.showInformationMessage('No groups available.');
        return;
      }
      const name = await vscode.window.showQuickPick(names, {
        title: (verb === 'up' ? 'Start' : 'Stop') + ' service or group',
      });
      if (name) {
        if (verb === 'down') await previewDown(folder, name);
        else await cli(folder, verb, name);
        await refreshFolder(folder);
      }
    });
  }
  register('mcp', async () => {
    const folder = await pickFolder();
    if (!folder) return;
    await vscode.env.clipboard.writeText(
      JSON.stringify(
        {
          mcpServers: {
            runfader: {
              command: binary,
              args: ['--project', folder.uri.fsPath, 'mcp'],
            },
          },
        },
        null,
        2,
      ),
    );
    vscode.window.showInformationMessage('Runfader MCP configuration copied.');
  });
  const healthTimer = setInterval(() => probeActive().catch(reportError), 2400);
  let closing;
  deactivate = () => {
    if (!closing) {
      closed = true;
      clearInterval(healthTimer);
      clearTimeout(refreshTimer);
      closeLog();
      observer.dispose();
      for (const watcher of watched.values()) watcher.close();
      closing = Promise.allSettled([
        board.dispose(),
        ...[...sources.values()].map(async (source) => (await source).dispose()),
      ]);
    }
    return closing;
  };
  context.subscriptions.push(
    vscode.window.onDidChangeWindowState((state) => {
      if (state.focused) schedule();
    }),
    view.onDidChangeVisibility(({ visible }) => {
      if (visible) probeActive().catch(reportError);
    }),
    view,
    changed,
    channel,
    diagnostics,
    colors,
    status,
    vscode.workspace.onDidChangeWorkspaceFolders(schedule),
    vscode.workspace.onDidChangeWorkspaceFolders(() =>
      registerSources().catch(reportError),
    ),
    { dispose: deactivate },
  );
  const ready = Promise.all([refresh(), registerSources()]);
  ready.catch(reportError);
  return { ready, provider, refresh, mcpProvider, launchTask, listTasks };
}
module.exports = { activate, deactivate: () => deactivate?.() };
