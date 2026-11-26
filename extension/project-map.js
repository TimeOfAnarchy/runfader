const live = (status) => ["running", "starting", "stopping"].includes(status);
function runLabel(run) {
  return run.argv?.[0] === "@runfader/task"
    ? run.argv[2]
    : run.name || run.argv?.join(" ") || run.id;
}
module.exports = { runLabel, live };
