const { createHash } = require('node:crypto');

function folderKey(folder) {
  return createHash('sha256').update(folder.uri.toString()).digest('hex').slice(0, 20);
}

// IDs are local to the webview. Keep the actual target out of messages from
// the webview and resolve every action against the latest host snapshot.
function combine(snapshots) {
  const nodes = [],
    edges = [],
    projects = [],
    warnings = [];
  const targets = new Map();
  for (const { folder, graph, error } of snapshots) {
    const key = folderKey(folder);
    const id = (local) => key + ':' + local;
    const name = snapshots.some(
      (other) => other.folder !== folder && other.folder.name === folder.name,
    )
      ? folder.name + ' · ' + folder.uri.fsPath
      : folder.name;
    projects.push({ key, name, error: !!error, external: !!folder.peer });
    if (error) {
      warnings.push({ id: name, error });
      continue;
    }
    for (const issue of graph.warnings || [])
      warnings.push({ id: name + ' / ' + issue.id, error: issue.error });
    for (const node of graph.nodes) {
      const keyId = id(node.id);
      targets.set(keyId, { folder, node });
      nodes.push({ ...node, id: keyId, project: key });
    }
    for (const edge of graph.edges) edges.push({ ...edge, from: id(edge.from), to: id(edge.to) });
  }
  return { graph: { nodes, edges, warnings, projects }, targets };
}

function resolveTarget(targets, folders, msg) {
  const target = targets.get(msg.id);
  if (!target || !folders.some((f) => f.uri.toString() === target.folder.uri.toString())) return;
  if (target.node.run?.id !== msg.runId) return;
  return target;
}

function formatUsage(row) {
  if (!row) return '';
  const cpu = row.cpu == null ? '—' : row.cpu.toFixed(1) + '%';
  const ram = row.ram == null ? '—' : (row.ram / 1048576).toFixed(1) + ' MiB';
  return (row.partial ? '≈ ' : '') + 'CPU ' + cpu + ' · ' + ram;
}
module.exports = { folderKey, combine, resolveTarget, formatUsage };
