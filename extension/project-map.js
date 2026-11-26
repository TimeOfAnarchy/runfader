const live = (status) => ["running", "starting", "stopping"].includes(status);
function runLabel(run) {
  if (run.crossfade) return run.crossfade.service + " · :" + run.crossfade.port;
  return run.argv?.[0] === "@runfader/task"
    ? run.argv[2]
    : run.name || run.argv?.join(" ") || run.id;
}
module.exports = { runLabel, live };
