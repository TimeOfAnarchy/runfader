const vscode = require('vscode');
const fs = require('node:fs');
const path = require('node:path');
const { execFile } = require('node:child_process');
const { parameters } = require('./task-catalog');
const { provide } = require('./catalog-provider');
const { runLabel, live: isLive } = require('./project-map');
const { colorLog } = require('./color-log');
const { runStatus } = require('./run-status');
const { historyTasks, runCount, clearHistory } = require('./history');
const { dashboards } = require('./dashboard');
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

function activate(context) {
  const binary = context.asAbsolutePath(
    path.join(
      'bin',
      process.platform === 'win32' ? 'runfader.exe' : 'runfader',
    ),
  );
  const changed = new vscode.EventEmitter();
  const watched = new Map();
  const cache = new Map();
  const warnings = new Map();
  const retryFolders = new Set();
  const channel = vscode.window.createOutputChannel('Runfader');
  const diagnostics = vscode.window.createOutputChannel('Runfader · ' + ui('Diagnostics', 'Диагностика'));
  const colors = colorLog();
  const status = runStatus(vscode, ui, (item) => showLog(item, { follow: false }), reportError);
  const workspaces = () =>
    (vscode.workspace.workspaceFolders || []).filter(
      (folder) => folder.uri.scheme === 'file',
    );
  let refreshTimer;
  let loading, queued = false, probing = false;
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

  function cliInput(folder, args, input) {
    return new Promise((resolve, reject) => {
      const child = execFile(
        binary,
        ['--json', '--project', folder.uri.fsPath, ...args],
        {
          cwd: folder.uri.fsPath,
          windowsHide: true,
          encoding: 'utf8',
          maxBuffer: 16 * 1024 * 1024,
          timeout: ['location', 'graph', 'ps', 'activity'].includes(args[0]) ? 10000 : 0,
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
  const cli = (folder, ...args) => cliInput(folder, args);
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
      const source = cli(folder, 'location').then((storage) =>
        provide(folder, storage),
      );
      sources.set(id, source);
      source.catch(() => {
        if (sources.get(id) === source) sources.delete(id);
      });
    }
    for (const result of await Promise.allSettled(sources.values()))
      if (result.status === 'rejected') reportError(result.reason);
  }

  function schedule() {
    if (!closed && !refreshTimer) {
      refreshTimer = setTimeout(() => {
        refreshTimer = undefined;
        refresh().catch(reportError);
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
    if (closed) return Promise.resolve();
    if (loading) {
      queued = true;
      return loading;
    }
    loading = (async () => {
      do {
        queued = false;
        await readSnapshots();
      } while (!closed && queued);
    })().finally(() => { loading = undefined; });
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
      await Promise.all(workspaces().map(async folder => {
        const id = folder.uri.toString();
        const prior = cache.get(id);
        if (!watched.has(id) || !prior || retryFolders.has(id)) return schedule();
        if (!prior.some(r => isLive(r.status))) return;
        try {
          if (key(await cli(folder, 'activity')) !== key(prior)) schedule();
        } catch { schedule(); }
      }));
    } finally { probing = false; }
  }

  async function readSnapshots() {
    const folders = workspaces();
    for (const [id, watcher] of watched) {
      if (!folders.some((f) => f.uri.toString() === id)) {
        watcher.close();
        watched.delete(id);
        warnings.delete(id);
        retryFolders.delete(id);
      }
    }
    const results = await Promise.allSettled(
      folders.map(async (folder) => {
        const id = folder.uri.toString();
        if (!watched.has(id)) {
          const location = await cli(folder, 'location');
          if (!closed && !watched.has(id)) {
            const watcher = fs.watch(
              location,
              { recursive: true },
              (event, filename) => {
                const file = String(filename || '');
                const base = path.basename(file);
                if (
                  !file ||
                  (event === 'rename' && file === base && base.startsWith('r-')) ||
                  ['state.json', 'final.json', 'stop.json', 'force.json', 'handoff.json', 'pinned',
                    'groups.json', 'log-warning.json', 'adopted.json', 'restart.json'].includes(base)
                )
                  schedule();
                if (
                  logSession?.folder.uri.toString() === id &&
                  (!file ||
                    (['output.log', 'state.json', 'final.json'].includes(base) &&
                      path.basename(path.dirname(file)) === logSession.id))
                ) {
                  queueLog(logSession);
                }
              },
            );
            watcher.on('error', (error) => {
              watcher.close();
              watched.delete(id);
              warnings.set(id, error.message);
              schedule();
            });
            watched.set(id, watcher);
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
    cache.clear();
    for (const [folder, runs] of snapshots) cache.set(folder.uri.toString(), runs);
    changed.fire();
    board.updateAll();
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
          : folders.map((folder) => ({ kind: 'folder', folder }));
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
      row.description = [
        item.history ? '' : activeStatus,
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
  function queueLog(session) {
    session.dirty = true;
    if (session.timer || session.reading || closed) return;
    session.timer = setTimeout(() => {
      session.timer = undefined;
      loadLog(session).catch(reportError);
    }, 100);
  }
  async function loadLog(session) {
    if (session !== logSession || closed || session.reading) return;
    session.reading = true;
    session.dirty = false;
    try {
      const page = await cli(
        session.folder,
        'logs',
        session.id,
        ...(session.color ? [] : ['--plain']),
        ...(session.cursor == null ? [] : ['--cursor', String(session.cursor)]),
      );
      if (session !== logSession || closed) return;
      session.cursor = page.next_cursor;
      const sink = session.color ? colors : channel;
      if (page.truncated_before != null)
        sink.append('\n[Runfader · earlier output expired]\n');
      if (page.text) sink.append(page.text);
      if (page.more && page.next_cursor > page.cursor) session.dirty = true;
    } finally {
      session.reading = false;
      if (session === logSession && session.dirty) queueLog(session);
    }
  }
  function showLog(item, { continuing = false, color = false, follow = !item?.history } = {}) {
    if (!item?.run) return;
    clearTimeout(logSession?.timer);
    logSession?.unwatch?.();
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
      await refresh();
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
    await refresh();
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
        description: entry.service
          ? 'Runfader · ' + entry.service
          : entry.source,
        detail: entry.unavailable,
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
    await refresh();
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
    await refresh();
  }
  for (const action of ['explain', 'adopt', 'health', 'cancelRestart']) {
    register(action, async item => {
      if (!item?.run) item = await pickRun(action);
      if (item?.run) return inspectRun(item.folder, item.run.id, action);
    });
  }
  const board = dashboards(context, {
    doctor, inspectRun, previewDown, openService,
    cli,
    choose,
    stopAgentRuns,
    log: showLog,
    refresh,
    report: reportError,
  });
  register('pickTask', choose);
  register('map', async (folder) => {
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
    await refresh();
    await showLog({ folder, run });
  });
  for (const command of ['stop', 'forceStop', 'restart', 'crossfade', 'pin', 'unpin']) {
    register(command, async (item) => {
      if (!item?.run) item = await pickRun(command);
      if (!item?.run) return;
      const run = command === 'stop' || command === 'forceStop'
        ? await cli(item.folder, 'stop', item.run.id, '--no-wait', ...(command === 'forceStop' ? ['--force'] : []))
        : await cli(item.folder, command, item.run.id);
      await refresh();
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
        await refresh();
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
  context.subscriptions.push(
    vscode.window.onDidChangeWindowState(state => { if (state.focused) schedule(); }),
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
    {
      dispose() {
        closed = true;
        clearInterval(healthTimer);
        for (const source of sources.values())
          source.then(
            (s) => s.dispose(),
            () => {},
          );
        clearTimeout(refreshTimer);
        clearTimeout(logSession?.timer);
        logSession?.unwatch?.();
        for (const watcher of watched.values()) watcher.close();
      },
    },
  );
  const ready = Promise.all([refresh(), registerSources()]);
  ready.catch(reportError);
  return { ready, provider, refresh, mcpProvider, launchTask, listTasks };
}
module.exports = { activate };
