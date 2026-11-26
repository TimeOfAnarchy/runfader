const fs = require("node:fs/promises");
const path = require("node:path");

async function optional(root, file) {
  try {
    return JSON.parse(
      (await fs.readFile(path.join(root, file), "utf8")).replace(/^\uFEFF/, ""),
    );
  } catch (e) {
    if (e.code === "ENOENT") return {};
    throw Error(file + " — " + e.message);
  }
}
const record = (x) => x !== null && typeof x === "object" && !Array.isArray(x);
const live = (status) => ["running", "starting", "stopping"].includes(status);
function runLabel(run) {
  return run.argv?.[0] === "@runfader/task"
    ? run.argv[2]
    : run.name || run.argv?.join(" ") || run.id;
}

async function projectConfig(root) {
  const [manifest, map] = await Promise.all([
    optional(root, "runfader.json"),
    optional(root, "runfader.map.json"),
  ]);
  if (
    !record(manifest) ||
    !record(manifest.services ?? {}) ||
    !record(map) ||
    !record(map.nodes ?? {}) ||
    !Array.isArray(map.links ?? [])
  )
    throw Error("Invalid project map or service manifest.");
  const services = manifest.services || {},
    metadata = map.nodes || {},
    aliases = new Map();
  for (const [id, value] of Object.entries(metadata)) {
    if (!Object.hasOwn(services, id) || !record(value))
      throw Error("Invalid map node: " + id);
    for (const field of ["label", "description", "task"]) {
      if (value[field] !== undefined && typeof value[field] !== "string")
        throw Error("Invalid " + field + " for " + id);
    }
    if (value.task) {
      if (aliases.has(value.task))
        throw Error("Duplicate task alias: " + value.task);
      aliases.set(value.task, id);
    }
  }
  const checked = new Set(),
    visiting = new Set();
  function visit(id) {
    if (checked.has(id)) return;
    if (visiting.has(id)) throw Error("Service dependency cycle: " + id);
    const svc = Object.hasOwn(services, id) && services[id];
    if (
      !record(svc) ||
      !Array.isArray(svc.depends_on ?? []) ||
      !Array.isArray(svc.argv ?? [])
    )
      throw Error("Invalid service: " + id);
    visiting.add(id);
    for (const dep of svc.depends_on || []) visit(dep);
    visiting.delete(id);
    checked.add(id);
  }
  Object.keys(services).forEach(visit);
  for (const edge of map.links || []) {
    if (
      !record(edge) ||
      !Object.hasOwn(services, edge.from) ||
      !Object.hasOwn(services, edge.to) ||
      typeof edge.label !== "string" ||
      !edge.label.trim()
    )
      throw Error("Each map link needs two existing services and a label.");
  }
  return { services, metadata, aliases, links: map.links || [] };
}

function buildGraph(config, runs, groups) {
  const { services, metadata, links } = config;
  const nodes = [],
    edges = [],
    serviceRuns = new Map();
  // The supervisor returns generations newest first.
  for (const run of runs)
    if (run.name && !serviceRuns.has(run.name)) serviceRuns.set(run.name, run);
  function details(run) {
    return run
      ? {
          id: run.id,
          pid: live(run.status) ? run.pid : null,
          owner: run.client || run.actor,
          session: run.owner,
          reason: run.reason,
          status: run.status,
          exit: run.exit_code,
          pinned: run.pinned,
          started: run.created_ms,
          stoppingSince: run.stop_requested_ms,
          shutdown: run.shutdown,
          error: run.error,
        }
      : null;
  }
  const leaves = new Map();
  function members(id) {
    if (leaves.has(id)) return leaves.get(id);
    const service = services[id];
    const ids = new Set(service.argv?.length ? [id] : []);
    for (const dep of service.depends_on || [])
      for (const leaf of members(dep)) ids.add(leaf);
    leaves.set(id, ids);
    return ids;
  }
  for (const [id, service] of Object.entries(services)) {
    const meta = Object.hasOwn(metadata, id) ? metadata[id] : {};
    const group = !service.argv?.length,
      run = group ? null : serviceRuns.get(id);
    const ids = [...members(id)],
      active = ids.filter((k) => live(serviceRuns.get(k)?.status)).length;
    const draining = ids.some((k) => serviceRuns.get(k)?.status === "stopping");
    const status = group && draining ? "stopping" : group
      ? active && active === ids.length
        ? "running"
        : active
          ? "partial"
          : "idle"
      : run?.status || "idle";
    nodes.push({
      id,
      label: meta.label || id,
      description: meta.description,
      task: meta.task,
      kind: group ? "group" : "service",
      status,
      run: details(run),
      active,
      total: ids.length,
      claimed: groups.includes(id),
    });
    for (const dep of service.depends_on || [])
      edges.push({ from: id, to: dep, type: "dependency" });
  }
  for (const run of runs.filter(
    (r) => live(r.status) && !Object.hasOwn(services, r.name),
  )) {
    nodes.push({
      id: "@" + run.id,
      label: runLabel(run),
      kind: "run",
      status: run.status,
      run: details(run),
    });
  }
  return {
    nodes,
    edges: edges.concat(
      links.map(({ from, to, label }) => ({
        from,
        to,
        label,
        type: "runtime",
      })),
    ),
  };
}
module.exports = { projectConfig, buildGraph, runLabel, live };
