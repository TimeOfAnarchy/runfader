const vscode = require('vscode');
const onHost = (uri) =>
  uri?.scheme === 'file' || (uri?.scheme === 'vscode-remote' && vscode.env.remoteName);

const osKey = { win32: 'windows', darwin: 'osx', linux: 'linux' }[
  process.platform
];
function effective(config) {
  const os = config?.[osKey] || {};
  return {
    ...config,
    ...os,
    options: {
      ...config?.options,
      ...os.options,
      env: { ...config?.options?.env, ...os.options?.env },
    },
  };
}

async function discover(folder) {
  const cfg = vscode.workspace.getConfiguration('tasks', folder.uri);
  const local = cfg.get('tasks', []).map(effective);
  const all = await vscode.tasks.fetchTasks();
  const catalog = new Map();
  const defaults = effective({
    options: cfg.get('options'),
    [osKey]: cfg.get(osKey),
  });
  for (const task of local) {
    if (!task.label) continue;
    catalog.set(task.label, {
      name: task.label,
      source: 'tasks.json',
      config: task,
    });
  }
  for (const task of all) {
    if (task.scope?.uri && task.scope.uri.toString() !== folder.uri.toString())
      continue;
    // Workspace-scoped provider tasks and each explicitly configured folder are supported.
    const found = catalog.get(task.name);
    if (
      found?.config &&
      (found.config.type === task.definition.type ||
        !found.config.type ||
        ['Workspace', 'tasks.json'].includes(task.source))
    ) {
      found.native = task;
      continue;
    }
    let label = found ? task.source + ': ' + task.name : task.name;
    const base = label;
    for (let i = 2; catalog.has(label); i++) label = base + ' (' + i + ')';
    catalog.set(label, { name: label, source: task.source, native: task });
  }
  return { catalog, inputs: cfg.get('inputs', []), defaults };
}

function execution(task) {
  const exec = task?.execution;
  if (!exec) return undefined;
  const options = { ...exec.options };
  if (options.shellQuoting)
    return {
      unavailable: 'Custom shell quoting requires the original task runner.',
    };
  if (options.executable || options.shellArgs)
    options.shell = { executable: options.executable, args: options.shellArgs };
  if (exec instanceof vscode.ProcessExecution)
    return { type: 'process', command: exec.process, args: exec.args, options };
  if (exec instanceof vscode.ShellExecution) {
    if (exec.commandLine !== undefined)
      return { type: 'shell', command: exec.commandLine, options };
    const arg = (value) =>
      typeof value === 'string'
        ? value
        : {
            value: value.value,
            quoting: {
              [vscode.ShellQuoting.Weak]: 'weak',
              [vscode.ShellQuoting.Strong]: 'strong',
              [vscode.ShellQuoting.Escape]: 'escape',
            }[value.quoting],
          };
    return {
      type: 'shell',
      command: arg(exec.command),
      args: exec.args.map(arg),
      options,
    };
  }
  return { unavailable: 'This task needs an interactive VS Code terminal.' };
}

async function snapshot(folder) {
  const { catalog, inputs, defaults } = await discover(folder);
  const profile = vscode.workspace
    .getConfiguration('terminal.integrated', folder.uri)
    .get('automationProfile.' + osKey);
  const options = {
    ...defaults.options,
    shell: {
      executable: profile?.path || vscode.env.shell,
      ...defaults.options.shell,
    },
  };
  const tasks = [...catalog.values()].map(
    ({ name, source, config, native }) => ({
      name,
      source,
      config: {
        isBackground: native?.isBackground,
        ...config,
        _execution: execution(native),
      },
    }),
  );
  return {
    tasks,
    inputs,
    options,
    folders: Object.fromEntries(
      (vscode.workspace.workspaceFolders || [])
        .filter((f) => onHost(f.uri))
        .map((f) => [f.name, f.uri.fsPath]),
    ),
  };
}

async function parameters(entry) {
  if (entry.unavailable) throw Error(entry.unavailable);
  const inputs = Object.create(null);
  for (const def of entry.inputs || []) {
    let value;
    if (def.type === 'pickString') {
      const opts = def.options.map((o) =>
        typeof o === 'string'
          ? { label: o, value: o }
          : { label: o.label || o.value, value: o.value },
      );
      value = (
        await vscode.window.showQuickPick(opts, { title: def.description })
      )?.value;
    } else
      value = await vscode.window.showInputBox({
        prompt: def.description,
        value: def.default || '',
      });
    if (value === undefined) throw new vscode.CancellationError();
    inputs[def.id] = value;
  }
  const active = vscode.window.activeTextEditor?.document.uri;
  return {
    inputs,
    ...(entry.needs_file && onHost(active) ? { file: active.fsPath } : {}),
  };
}
module.exports = { snapshot, parameters };
