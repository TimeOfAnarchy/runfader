const vscode = require("vscode");
const fs = require("node:fs");
const { randomBytes } = require("node:crypto");

function dashboards(context, { cli, choose, stopAgentRuns, log, refresh, report, doctor, inspectRun, previewDown, openService }) {
  const open = new Map();
  async function update(entry) {
    const epoch = ++entry.epoch;
    try {
      const graph = await cli(entry.folder, "graph");
      if (entry.epoch !== epoch) return;
      entry.graph = graph;
      await entry.panel.webview.postMessage({
        type: "state",
        project: entry.folder.name,
        graph,
      });
    } catch (error) {
      if (entry.epoch === epoch) {
        entry.graph = null;
        await entry.panel.webview.postMessage({
          type: "error",
          message: error.message,
        });
      }
    }
  }
  function show(folder) {
    const key = folder.uri.toString(),
      existing = open.get(key);
    if (existing) {
      existing.panel.reveal();
      return;
    }
    const media = vscode.Uri.joinPath(context.extensionUri, "media");
    const panel = vscode.window.createWebviewPanel(
      "runfader.map",
      "Runfader · " + folder.name,
      vscode.ViewColumn.Active,
      {
        enableScripts: true,
        localResourceRoots: [media],
        retainContextWhenHidden: true,
      },
    );
    panel.iconPath = vscode.Uri.joinPath(media, "faders.svg");
    const entry = { folder, panel, epoch: 0 },
      web = panel.webview,
      nonce = randomBytes(18).toString("base64");
    open.set(key, entry);
    panel.onDidChangeViewState(() => {
      if (panel.visible) update(entry).catch(report);
    });
    panel.onDidDispose(() => {
      entry.epoch++;
      open.delete(key);
    });
    web.onDidReceiveMessage(async (msg) => {
      try {
        if (msg?.type === "ready") return await update(entry);
        if (msg?.type === "pick") return await choose(folder);
        if (msg?.type === "doctor") return await doctor(folder);
        if (msg?.type === "stopAgentRuns") return await stopAgentRuns(folder);
        const n = entry.graph?.nodes.find((n) => n.id === msg?.id);
        if (!n || msg.type !== "action") return;
        if (msg.action === "start" && n.kind !== "run")
          await cli(folder, "up", n.id);
        else if (msg.action === "down" && n.kind !== "run" && n.claimed)
          await previewDown(folder, n.id);
        else {
          const id = n.run?.id;
          if (!id || id !== msg.runId) return;
          if (msg.action === "health") {
            const result = await cli(folder, "health", id);
            return await web.postMessage({ type: "health", id: n.id, runId: id, pid: n.run.pid, result });
          }
          if (msg.action === "open") return await openService(folder, id);
          if (["explain", "adopt", "cancelRestart"].includes(msg.action))
            return await inspectRun(folder, id, msg.action);
          if (msg.action === "logs") return await log({ folder, run: await cli(folder, "ps", id) });
          if (msg.action === "force" || msg.action === "stop")
            await cli(folder, "stop", id, "--no-wait", ...(msg.action === "force" ? ["--force"] : []));
          else if (msg.action === "restart" || msg.action === "crossfade") await cli(folder, msg.action, id);
          else return;
        }
        await refresh();
      } catch (error) {
        report(error);
      } finally {
        if (msg?.type === "action") await web.postMessage({ type: "settled", id: msg.id, action: msg.action });
      }
    });
    web.html = fs
      .readFileSync(vscode.Uri.joinPath(media, "dashboard.html").fsPath, "utf8")
      .replaceAll("@@CSP@@", web.cspSource)
      .replaceAll("@@NONCE@@", nonce)
      .replaceAll(
        "@@LANG@@",
        vscode.env.language.startsWith("ru") ? "ru" : "en",
      )
      .replace(/@@(dashboard\.js|dashboard\.css|faders\.svg)@@/g, (_, file) =>
        web.asWebviewUri(vscode.Uri.joinPath(media, file)).toString(),
      );
    return panel;
  }
  context.subscriptions.push({
    dispose() {
      for (const { panel } of open.values()) panel.dispose();
    },
  });
  return {
    show,
    updateAll() {
      for (const entry of open.values())
        if (entry.panel.visible) update(entry).catch(report);
    },
  };
}
module.exports = { dashboards };
