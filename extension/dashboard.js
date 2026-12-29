const vscode = require("vscode");
const fs = require("node:fs");
const { randomBytes } = require("node:crypto");
const { combine, resolveTarget, folderKey } = require("./workspace-map");
const { tutorial, advance, newDemo, disposeDemo } = require("./onboarding");
const peers = require("./peers");

function dashboards(
  context,
  {
    cli,
    choose,
    stopAgentRuns,
    log,
    refresh,
    report,
    doctor,
    inspectRun,
    previewDown,
    openService,
    workspaces,
    pickFolder,
    ui,
    binary,
    demos,
    connectAgent,
    getMetrics,
    peerDirectory,
    closeLog,
  },
) {
  const open = new Map(),
    cleanups = new Set();
  let closed = false;
  const members = (entry) => {
    if (entry.demo) return [entry.folder];
    const local = workspaces();
    if (entry.folder) return local.filter((f) => f.uri.toString() === entry.folder.uri.toString());
    const ids = new Set(local.map((f) => f.uri.toString()));
    return [...local, ...entry.remote.filter((f) => !ids.has(f.uri.toString()))];
  };

  async function checkPeers(entry) {
    const original = entry.remote;
    const remote = await peers.discover(
      peerDirectory,
      workspaces(),
      (peer) => ({ name: peer.name, uri: vscode.Uri.file(peer.root), peer }),
      (folder) => {
        const known = original.find(
          (f) =>
            f.peer.question === folder.peer.question &&
            f.peer.port === folder.peer.port &&
            f.uri.fsPath === folder.uri.fsPath,
        );
        return known ? known.peer.storage : cli(folder, "location");
      },
    );
    if (entry.disposed || original !== entry.remote) return false;
    entry.remote = remote;
    return (
      original.length !== remote.length ||
      remote.some((f, i) => f.peer.question !== original[i].peer.question)
    );
  }
  async function available(folder) {
    if (!folder.peer) return true;
    if (await peers.alive(folder.peer)) return true;
    throw Error(
      ui(
        "This project window has closed. Refresh the map.",
        "Окно проекта закрыто. Обновите карту.",
      ),
    );
  }

  function metrics(entry) {
    if (!entry.panel.visible || entry.disposed) return;
    const readings = [];
    for (const [id, { folder, node }] of entry.targets) {
      if (!node.run?.pid) continue;
      const reading = getMetrics(folder, node.run);
      if (reading) readings.push({ id, runId: node.run.id, pid: node.run.pid, ...reading });
    }
    entry.panel.webview.postMessage({ type: "metrics", readings }).then(undefined, report);
  }

  async function update(entry, peersOnly = false, affected) {
    if (entry.disposed || (peersOnly && entry.loading)) return;
    // A superseded request may be about to publish another folder's changes.
    if (entry.loading) affected = undefined;
    const epoch = ++entry.epoch;
    entry.loading = true;
    try {
      if (!entry.folder) {
        const changed = await checkPeers(entry);
        if (peersOnly && !changed && !entry.remote.length) return;
      }
      if (entry.disposed || entry.epoch !== epoch) return;
      const folders = members(entry);
      if (!folders.length && entry.folder) {
        entry.panel.dispose();
        return;
      }
      const snapshots = await Promise.all(
        folders.map(async (folder) => {
          // Local graphs have file watchers. Poll only the other windows.
          const id = folder.uri.toString();
          if (!folder.peer && (peersOnly || (affected && !affected.has(id))) && entry.local?.has(id))
            return entry.local.get(id);
          try {
            return { folder, graph: await cli(folder, "graph") };
          } catch (error) {
            return { folder, error: String(error.stderr || error.message || error).trim() };
          }
        }),
      );
      if (entry.epoch !== epoch || entry.disposed) return;
      entry.local = new Map(
        snapshots
          .filter((s) => !s.folder.peer && !s.error)
          .map((s) => [s.folder.uri.toString(), s]),
      );
      if (entry.folder && snapshots[0].error) {
        entry.targets.clear();
        await entry.panel.webview.postMessage({ type: "error", message: snapshots[0].error });
        return;
      }
      const { graph, targets } = entry.folder
        ? {
            graph: snapshots[0].graph,
            targets: new Map(
              snapshots[0].graph.nodes.map((node) => [node.id, { folder: entry.folder, node }]),
            ),
          }
        : combine(snapshots);
      entry.targets = targets;
      await entry.panel.webview.postMessage({
        type: "state",
        project: entry.folder?.name || ui("All projects", "Все проекты"),
        graph,
        demo: entry.demo ? tutorial(graph, entry.demo) : undefined,
      });
      metrics(entry);
    } finally {
      if (entry.epoch === epoch) entry.loading = false;
    }
  }

  async function handle(entry, msg) {
    if (entry.disposed || closed) return;
    const panel = entry.panel,
      web = panel.webview;
    try {
      if (entry.disposed || !vscode.workspace.isTrusted) return;
      if (msg?.type === "ready") return await update(entry);
      if (msg?.type === "showAll" && entry.folder && !entry.demo) return show();
      if (msg?.type === "tryDemo" && !entry.demo) return await showDemo();
      if (entry.demo) {
        if (msg?.type === "demoStep" && !entry.advancing) {
          const current = tutorial(await cli(entry.folder, "graph"), entry.demo);
          if (entry.disposed || entry.advancing) return;
          if (current.step !== msg.step) return await update(entry);
          entry.advancing = advance(entry.folder, entry.demo, cli, previewDown);
          try {
            await entry.advancing;
            if (entry.demo.done)
              await vscode.commands.executeCommand("setContext", "runfader.demoCompleted", true);
          } finally {
            entry.advancing = undefined;
            if (!entry.disposed) await update(entry);
          }
          return;
        }
        if (msg?.type !== "action" || !["logs", "health", "open"].includes(msg.action)) return;
      }
      const folders = members(entry);
      if (["pick", "doctor", "stopAgentRuns", "connect"].includes(msg?.type)) {
        let folder = msg.folderKey
          ? folders.find((f) => folderKey(f) === msg.folderKey)
          : entry.folder
            ? folders[0]
            : undefined;
        if (!folder && !msg.folderKey) {
          if (!["connect", "pick"].includes(msg.type) && folders.some((f) => f.peer)) {
            const selected = await vscode.window.showQuickPick(
              folders.map((f) => ({ label: f.name, detail: f.uri.fsPath, folder: f })),
              { title: ui("Choose the project for this action", "Выберите проект для действия") },
            );
            folder = selected?.folder;
          } else folder = await pickFolder();
        }
        if (!folder || !members(entry).some((f) => f.uri.toString() === folder.uri.toString()))
          return;
        await available(folder);
        if (folder.peer && ["connect", "pick"].includes(msg.type))
          throw Error(
            ui(
              "Use the original project window to edit configuration or pick a task.",
              "Для настройки агента и выбора задач откройте исходное окно проекта.",
            ),
          );
        if (msg.type === "pick") return await choose(folder);
        if (msg.type === "doctor") return await doctor(folder);
        if (msg.type === "connect") return await connectAgent(folder);
        return await stopAgentRuns(folder);
      }
      if (msg?.type !== "action") return;
      const target = resolveTarget(entry.targets, folders, msg);
      if (!target) return;
      const { folder, node: n } = target;
      await available(folder);
      if (entry.disposed || closed || !resolveTarget(entry.targets, members(entry), msg)) return;
      if (msg.action === "start" && n.kind !== "run") await cli(folder, "up", n.id);
      else if (msg.action === "down" && n.kind !== "run" && n.claimed)
        await previewDown(folder, n.id);
      else {
        const id = n.run?.id;
        if (!id) return;
        if (msg.action === "health") {
          const result = await cli(folder, "health", id);
          if (!entry.disposed)
            await web.postMessage({
              type: "health",
              id: msg.id,
              runId: id,
              pid: n.run.pid,
              result,
            });
          return;
        }
        if (msg.action === "open") return await openService(folder, id);
        if (["explain", "adopt", "cancelRestart"].includes(msg.action))
          return await inspectRun(folder, id, msg.action);
        if (msg.action === "logs") {
          const run = await cli(folder, "ps", id);
          if (!entry.disposed) return await log({ folder, run });
          return;
        }
        if (msg.action === "force" || msg.action === "stop")
          await cli(
            folder,
            "stop",
            id,
            "--no-wait",
            ...(msg.action === "force" ? ["--force"] : []),
          );
        else if (msg.action === "restart" || msg.action === "crossfade")
          await cli(folder, msg.action, id);
        else return;
      }
      await refresh(folder);
    } catch (error) {
      report(error);
    } finally {
      if (!entry.disposed && (msg?.type === "action" || msg?.type === "demoStep"))
        await web.postMessage({ type: "settled", id: msg.id, action: msg.action, step: msg.step });
    }
  }

  let pendingDemo;
  async function showDemo() {
    if (closed || !vscode.workspace.isTrusted) return;
    const existing = open.get("demo");
    if (existing) {
      existing.panel.reveal();
      return existing.panel;
    }
    if (!pendingDemo)
      pendingDemo = newDemo(binary, ui)
        .then(async (dir) => {
          const folder = {
            uri: vscode.Uri.file(dir),
            name: ui("Interactive demo", "Интерактивное демо"),
          };
          demos.add(folder);
          try {
            if (!closed) return show(folder);
          } finally {
            if (!open.has("demo")) await disposeDemo(folder, cli);
          }
        })
        .finally(() => {
          pendingDemo = undefined;
        });
    return pendingDemo;
  }

  function show(folder) {
    if (closed || !vscode.workspace.isTrusted) return;
    const demo = folder && demos.has(folder);
    const key = demo ? "demo" : folder?.uri.toString() || "all";
    const existing = open.get(key);
    if (existing) {
      existing.panel.reveal();
      update(existing).catch(report);
      return existing.panel;
    }
    const media = vscode.Uri.joinPath(context.extensionUri, "media");
    const panel = vscode.window.createWebviewPanel(
      "runfader.map",
      "Runfader · " + (folder?.name || ui("All projects", "Все проекты")),
      vscode.ViewColumn.Active,
      { enableScripts: true, localResourceRoots: [media], retainContextWhenHidden: true },
    );
    panel.iconPath = vscode.Uri.joinPath(media, "faders.svg");
    const entry = {
        folder,
        panel,
        epoch: 0,
        targets: new Map(),
        remote: [],
        demo: demo ? {} : null,
      },
      web = panel.webview,
      nonce = randomBytes(18).toString("base64");
    open.set(key, entry);
    panel.onDidChangeViewState(() => {
      if (panel.visible) update(entry).catch(report);
    });
    panel.onDidDispose(() => {
      entry.disposed = true;
      entry.epoch++;
      open.delete(key);
      if (entry.demo) {
        closeLog(folder);
        const cleanup = Promise.resolve(entry.advancing)
          .catch(() => {})
          .then(() => disposeDemo(folder, cli))
          .catch(report);
        cleanups.add(cleanup);
        cleanup.finally(() => cleanups.delete(cleanup));
      }
    });
    web.onDidReceiveMessage((msg) => handle(entry, msg).catch(report));
    web.html = fs
      .readFileSync(vscode.Uri.joinPath(media, "dashboard.html").fsPath, "utf8")
      .replaceAll("@@CSP@@", web.cspSource)
      .replaceAll("@@NONCE@@", nonce)
      .replaceAll("@@LANG@@", vscode.env.language.startsWith("ru") ? "ru" : "en")
      .replace(/@@(dashboard\.js|dashboard\.css|faders\.svg)@@/g, (_, file) =>
        web.asWebviewUri(vscode.Uri.joinPath(media, file)).toString(),
      );
    return panel;
  }
  async function dispose() {
    closed = true;
    for (const { panel } of [...open.values()]) panel.dispose();
    await Promise.allSettled([pendingDemo, ...cleanups]);
  }
  return {
    show,
    showDemo,
    dispose,
    isVisible(folder) {
      return [...open.values()].some(
        (entry) =>
          entry.panel.visible &&
          !entry.demo &&
          (!entry.folder || entry.folder.uri.toString() === folder.uri.toString()),
      );
    },
    extraFolders() {
      const all = open.get("all");
      const demo = open.get("demo");
      const active = (entry) =>
        entry?.panel.visible
          ? [...entry.targets.values()].filter((t) => t.node.run?.pid).map((t) => t.folder)
          : [];
      return [...new Set([...active(all).filter((f) => f.peer), ...active(demo)])];
    },
    async updatePeers() {
      const all = open.get("all");
      if (all?.panel.visible) await update(all, true);
    },
    checkDemo(folder, runs) {
      const demo = open.get("demo");
      if (demo?.folder !== folder || demo.advancing || demo.loading) return;
      const stale = [...demo.targets.values()].some(
        ({ node }) =>
          node.run?.pid &&
          !runs.some(
            (r) => r.id === node.run.id && r.pid === node.run.pid && r.status === node.status,
          ),
      );
      if (stale) update(demo).catch(report);
    },
    updateMetrics() {
      for (const entry of open.values()) metrics(entry);
    },
    updateAll(affected) {
      for (const entry of open.values()) {
        if (affected && entry.folder && !affected.has(entry.folder.uri.toString()) && members(entry).length)
          continue;
        if (entry.panel.visible || (entry.folder && !members(entry).length))
          update(entry, false, affected).catch(report);
      }
    },
  };
}
module.exports = { dashboards };
