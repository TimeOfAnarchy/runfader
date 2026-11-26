"use strict";
const host = acquireVsCodeApi(),
  by = (id) => document.getElementById(id);
const ru = document.documentElement.lang === "ru";
const words = {
  pick: ["Run a task…", "Запустить задачу…"],
  stopAgents: ["Stop agent runs", "Остановить задачи агентов"],
  map: ["Process map", "Карта процессов"],
  topology: ["Dependencies", "Зависимости"],
  launch: ["Launch dependency", "Зависимость запуска"],
  runtime: ["Runtime links", "Рабочие связи"],
  empty: ["No processes yet", "Пока нет процессов"],
  emptyHelp: [
    "Run a task or define services in runfader.json.",
    "Запустите задачу или опишите сервисы в runfader.json.",
  ],
  group: ["Group", "Группа"],
  service: ["Service", "Сервис"],
  run: ["Run", "Запуск"],
  running: ["Running", "Работает"],
  partial: ["Partial", "Частично"],
  starting: ["Starting", "Запускается"],
  stopping: ["Stopping…", "Завершается…"],
  elapsed: ["Stopping for", "Завершается"],
  onStop: ["On stop", "При остановке"],
  signal: ["Send signal", "Штатный сигнал"],
  unlimited: ["wait until exit", "ждать завершения"],
  immediate: ["Terminate immediately", "Завершить сразу"],
  error: ["Details", "Подробности"],
  idle: ["Idle", "Остановлено"],
  failed: ["Failed", "Ошибка"],
  stopped: ["Stopped", "Остановлено"],
  exited: ["Exited", "Завершено"],
  lost: ["Lost", "Связь потеряна"],
  start: ["Start", "Запустить"],
  down: ["Stop group", "Остановить группу"],
  stop: ["Stop", "Остановить"],
  force: ["Force stop", "Завершить принудительно"],
  restart: ["Restart", "Перезапустить"],
  crossfade: ["Crossfade", "Кроссфейд"],
  logs: ["Logs", "Журнал"],
  owner: ["Started by", "Запустил"],
  session: ["Session", "Сессия"],
  reason: ["Launch reason", "Цель запуска"],
  task: ["Task", "Задача"],
  exit: ["Exit code", "Код выхода"],
  active: ["Running processes", "Активные процессы"],
  groups: ["Groups", "Группы"],
  pin: ["Pinned", "Закреплено"],
  human: ["Developer", "Разработчик"],
  agent: ["Agent", "Агент"],
};
const tr = (x) => words[x]?.[ru ? 1 : 0] || x;
for (const el of document.querySelectorAll("[data-i]"))
  el.textContent = tr(el.dataset.i);
const ns = "http://www.w3.org/2000/svg";
function svg(tag, attrs = {}) {
  const el = document.createElementNS(ns, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
}
function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
}
const saved = host.getState() || {};
const pending = new Set();
const actionKey = (id, action) => JSON.stringify([id, action]);
let graph = { nodes: [], edges: [] },
  selected = saved.selected,
  fingerprint = "";
by("runtime").checked = saved.runtime !== false;
function save() {
  host.setState({ selected, runtime: by("runtime").checked });
}
by("pick").onclick = () => host.postMessage({ type: "pick" });
by("stop-agent-runs").onclick = () => host.postMessage({ type: "stopAgentRuns" });
by("runtime").onchange = () => {
  save();
  draw();
};
function select(id, focus = false) {
  selected = id;
  save();
  draw();
  if (focus) document.getElementById("card-" + id)?.focus();
}
function layout() {
  const children = new Map(graph.nodes.map((n) => [n.id, []])),
    degree = new Map(graph.nodes.map((n) => [n.id, 0]));
  for (const e of graph.edges.filter((e) => e.type === "dependency")) {
    children.get(e.from).push(e.to);
    degree.set(e.to, degree.get(e.to) + 1);
  }
  const rank = new Map(),
    queue = graph.nodes.filter((n) => !degree.get(n.id)).map((n) => n.id);
  for (const id of queue) {
    for (const dep of children.get(id)) {
      rank.set(dep, Math.max(rank.get(dep) || 0, (rank.get(id) || 0) + 1));
      degree.set(dep, degree.get(dep) - 1);
      if (!degree.get(dep)) queue.push(dep);
    }
  }
  const cols = [];
  for (const id of queue) {
    (cols[rank.get(id) || 0] ??= []).push(id);
  }
  const height = Math.max(...cols.map((c) => c.length), 1) * 62 + 26;
  const w = 178,
    gap = 56,
    points = new Map();
  cols.forEach((col, index) =>
    col.forEach((id, i) =>
      points.set(id, {
        x: 16 + index * (w + gap),
        y: Math.round((height - col.length * 62) / 2 + i * 62 + 6),
      }),
    ),
  );
  return {
    points,
    width: Math.max(1, cols.length) * (w + gap) - gap + 32,
    height,
    w,
  };
}
function glyph(group) {
  const icon = svg("svg", {
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": 1.65,
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
  });
  icon.append(
    svg("path", {
      d: group
        ? "M3 8l9-5 9 5-9 5z M3 12l9 5 9-5 M3 16l9 5 9-5"
        : "M3 5h18v14H3z M7 10l3 2-3 2 M13 15h4",
    }),
  );
  return icon;
}
function draw() {
  const retain = document.activeElement.closest?.(".node")?.id;
  const { points, width, height, w } = layout(),
    canvas = by("canvas"),
    cards = by("cards"),
    wires = by("wires");
  by("empty").hidden = graph.nodes.length > 0;
  canvas.hidden = !graph.nodes.length;
  canvas.style.width = width + "px";
  canvas.style.height = height + "px";
  cards.replaceChildren();
  wires.replaceChildren();
  by("runtime-key").hidden = !by("runtime").checked;
  for (const edge of graph.edges) {
    if (edge.type === "runtime" && !by("runtime").checked) continue;
    const a = points.get(edge.from),
      b = points.get(edge.to);
    if (!a || !b) continue;
    const y = a.y + 25,
      y2 = b.y + 25;
    let d;
    if (b.x > a.x) {
      const x = a.x + w,
        x2 = b.x,
        mid = (x + x2) / 2;
      d =
        "M" +
        x +
        " " +
        y +
        " C" +
        mid +
        " " +
        y +
        " " +
        mid +
        " " +
        y2 +
        " " +
        x2 +
        " " +
        y2;
    } else if (b.x === a.x) {
      const x = a.x + w;
      d =
        "M" +
        x +
        " " +
        (y - 4) +
        " C" +
        (x + 19) +
        " " +
        (y - 4) +
        " " +
        (x + 19) +
        " " +
        (y2 + 4) +
        " " +
        x +
        " " +
        (y2 + 4);
    } else {
      const x = a.x,
        x2 = b.x + w,
        mid = (x + x2) / 2;
      d =
        "M" +
        x +
        " " +
        y +
        " C" +
        mid +
        " " +
        y +
        " " +
        mid +
        " " +
        y2 +
        " " +
        x2 +
        " " +
        y2;
    }
    wires.append(
      svg("path", {
        d,
        class:
          "wire " +
          edge.type +
          ([edge.from, edge.to].includes(selected) ? " related" : ""),
      }),
    );
  }
  for (const node of graph.nodes) {
    const pt = points.get(node.id);
    if (!pt) continue;
    const button = el("button", "node " + node.kind + " " + node.status);
    button.id = "card-" + node.id;
    button.title = node.label;
    button.setAttribute("aria-pressed", String(node.id === selected));
    Object.assign(button.style, {
      left: pt.x + "px",
      top: pt.y + "px",
      width: w + "px",
    });
    const badge = el("span", "badge");
    badge.append(glyph(node.kind === "group"));
    const copy = el("span", "copy"),
      status = el("small");
    status.append(
      el("i", "dot"),
      node.kind === "group"
        ? node.active + " / " + node.total + " · " + tr(node.status)
        : tr(node.status),
    );
    copy.append(el("strong", "", node.label), status);
    button.append(badge, copy);
    button.onclick = () => select(node.id, true);
    cards.append(button);
  }
  if (retain) document.getElementById(retain)?.focus({ preventScroll: true });
  inspect();
}
function inspect() {
  const n = graph.nodes.find((n) => n.id === selected);
  by("inspect").hidden = !n;
  if (!n) return;
  by("kind").textContent = tr(n.kind);
  by("label").textContent = n.label;
  by("description").textContent = n.description || "";
  const facts = by("facts");
  facts.replaceChildren();
  function fact(k, v) {
    if (v == null) return;
    const box = el("div");
    box.append(el("dt", "", tr(k)), el("dd", "", v));
    facts.append(box);
  }
  fact("task", n.task);
  fact("PID", n.run?.pid);
  if (n.run?.crossfade) fact("TCP", n.run.crossfade.port);
  if (n.run?.owner) fact("owner", tr(n.run.owner));
  fact("session", n.run?.session);
  fact("reason", n.run?.reason);
  fact("exit", n.run?.exit);
  fact("error", n.run?.error);
  if (n.run?.shutdown && ["running", "starting", "stopping"].includes(n.status)) {
    const { argv, force_after_ms: ms } = n.run.shutdown;
    const action = argv ? argv.join(" ") : tr("signal");
    const deadline = ms === "never" ? tr("unlimited")
      : (ru ? "принудительно через " : "force after ") +
        (ms / 1000).toLocaleString(ru ? "ru" : "en") + (ru ? " с" : " s");
    fact("onStop", ms === 0 ? tr("immediate") : action + " · " + deadline);
  }
  if (n.status === "stopping" && n.run?.stoppingSince) {
    fact("elapsed", "");
    const time = facts.lastElementChild.lastElementChild;
    time.id = "stop-elapsed";
    time.dataset.since = n.run.stoppingSince;
    updateElapsed();
  }
  if (n.run?.pinned) fact("pin", "✓");
  const actions = by("actions");
  actions.replaceChildren();
  const commands =
    n.kind === "group"
      ? [
          ...(n.status !== "stopping" && (n.active < n.total || !n.claimed) ? ["start"] : []),
          ...(n.claimed ? ["down"] : []),
        ]
      : n.run
        ? [
            "logs",
            ...(["starting", "running"].includes(n.status)
              ? [...(n.kind === "run" && n.run.crossfade ? [] : ["restart"]),
                 ...(n.kind === "service" && n.status === "running" && n.run.crossfade ? ["crossfade"] : []),
                 "stop", ...(n.run.shutdown ? ["force"] : [])]
              : n.status === "stopping" ? (n.run.shutdown ? ["force"] : [])
              : n.kind === "service"
                ? ["start"]
                : ["restart"]),
          ]
        : ["start"];
  for (const action of commands) {
    const btn = el("button", action, tr(action));
    const key = actionKey(n.id, action);
    btn.disabled = pending.has(key);
    btn.onclick = () => {
      pending.add(key);
      inspect();
      host.postMessage({ type: "action", action, id: n.id, runId: n.run?.id });
    };
    actions.append(btn);
  }
  const links = by("relations");
  links.replaceChildren();
  for (const e of graph.edges.filter(
    (e) => e.type === "runtime" && [e.from, e.to].includes(n.id),
  )) {
    const other = graph.nodes.find(
      (x) => x.id === (n.id === e.from ? e.to : e.from),
    );
    const btn = el(
      "button",
      "",
      (n.id === e.from ? "→ " : "← ") + other.label + " · " + e.label,
    );
    btn.onclick = () => select(other.id, true);
    links.append(btn);
  }
}
function updateElapsed() {
  const el = by("stop-elapsed");
  if (el) el.textContent = Math.max(0, Math.floor((Date.now() - Number(el.dataset.since)) / 1000)) + (ru ? " с" : " s");
}
window.setInterval(updateElapsed, 1000);
window.addEventListener("message", ({ data: m }) => {
  if (m.type === "settled") {
    pending.delete(actionKey(m.id, m.action));
    inspect();
    return;
  }
  if (m.type === "error") {
    by("warning").textContent = m.message;
    by("warning").hidden = false;
    graph = { nodes: [], edges: [] };
    fingerprint = "";
    by("summary").textContent = "";
    draw();
    return;
  }
  if (m.type !== "state") return;
  by("warning").hidden = true;
  by("project").textContent = m.project;
  const stamp = JSON.stringify(m.graph);
  if (stamp === fingerprint) return;
  fingerprint = stamp;
  graph = m.graph;
  if (!graph.nodes.some((n) => n.id === selected))
    selected = (
      graph.nodes.find(
        (n) =>
          n.kind === "group" &&
          !graph.edges.some((e) => e.type === "dependency" && e.to === n.id),
      ) || graph.nodes[0]
    )?.id;
  by("summary").textContent =
    tr("active") +
    " · " +
    graph.nodes.filter(
      (n) => n.kind !== "group" && ["running", "starting", "stopping"].includes(n.status),
    ).length +
    "     /     " +
    tr("groups") +
    " · " +
    graph.nodes.filter((n) => n.kind === "group").length;
  by("runtime").parentElement.hidden = !graph.edges.some(
    (e) => e.type === "runtime",
  );
  draw();
});
host.postMessage({ type: "ready" });
