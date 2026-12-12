const { live, runLabel } = require('./project-map');

function runStatus(vscode, ui, openLog, reportError) {
  const item = vscode.window.createStatusBarItem('runfader.runs', vscode.StatusBarAlignment.Left);
  item.name = ui('Runfader project runs', 'Процессы Runfader');
  item.command = 'runfader.runs.focus';
  let disposed = false;

  async function notify(folder, run) {
    const action = ui('Open log', 'Открыть лог');
    const name = run.name || (run.argv?.[0] === '@runfader/task' ? runLabel(run) : run.argv?.[0]) || run.id;
    const code = run.exit_code;
    const detail = code == null ? '' : ui(` (exit ${code})`, ` (код ${code})`);
    const message = run.status === 'lost'
      ? ui(`Supervisor lost: ${name}`, `Связь с процессом потеряна: ${name}`)
      : ui(`Agent run failed: ${name}`, `Сбой задачи агента: ${name}`);
    const choice = await vscode.window.showErrorMessage(
      `Runfader · ${folder.name} · ${message}${detail}`, action,
    );
    if (choice === action && !disposed) await openLog({ folder, run });
  }

  function update(snapshots, previous) {
    let active = 0;
    let failed = 0;
    for (const [folder, runs] of snapshots) {
      const prior = previous.get(folder.uri.toString());
      const problem = r => r.status === 'failed' || r.status === 'lost';
      const knownFailures = new Set(prior?.filter(problem).map(r => r.id));
      const superseded = new Set(runs.map(r => r.previous).filter(Boolean));
      const seen = new Set();
      // ps lists the newest generation first within each project.
      for (const run of runs) {
        if (live(run.status)) active++;
        const key = run.name
          ? JSON.stringify(run.name)
          : run.argv
            ? JSON.stringify([run.cwd, run.argv])
            : run.id;
        if (problem(run)) {
          const current = run.status === 'lost' || (!seen.has(key) && !superseded.has(run.id));
          if (current) failed++;
          if (current && prior && run.actor === 'agent' && !knownFailures.has(run.id)) {
            notify(folder, run).catch(reportError);
          }
        }
        seen.add(key);
      }
    }
    if (!active && !failed) {
      item.hide();
      return;
    }
    const counts = ui(`Active: ${active}, failed: ${failed}`, `Активных: ${active}, с ошибкой: ${failed}`);
    item.text = `$(play) ${active} · $(error) ${failed}`;
    item.tooltip = counts + '\n' + ui('Open project runs', 'Открыть список процессов');
    item.accessibilityInformation = { label: 'Runfader. ' + counts };
    item.show();
  }

  return {
    update,
    dispose() {
      disposed = true;
      item.dispose();
    },
  };
}

module.exports = { runStatus };
