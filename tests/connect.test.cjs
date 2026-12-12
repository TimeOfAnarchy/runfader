const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { promisify } = require('node:util');
const exec = promisify(require('node:child_process').execFile);
const win = process.platform === 'win32';
const exe =
  process.env.RUNFADER_TEST_BINARY || path.resolve('target/release/runfader' + (win ? '.exe' : ''));
async function fixture(t) {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), 'rf-clients-'));
  const root = path.join(parent, "Проект O'Brien");
  await fs.mkdir(root);
  const env = { ...process.env, RUNFADER_STATE_DIR: path.join(parent, 'client data') };
  const opts = { env, windowsHide: true, cwd: root, timeout: 12000 };
  const call = async (...args) =>
    JSON.parse((await exec(exe, ['--json', '--project', root, ...args], opts)).stdout);
  const codex = path.join(root, '.codex', 'config.toml'),
    claude = path.join(root, '.mcp.json');
  t.after(() => fs.rm(parent, { force: true, recursive: true, maxRetries: 5, retryDelay: 120 }));
  return { root, opts, call, codex, claude, parent };
}
test('connect installs an independent stdio command and merges both client formats once', async (t) => {
  const { root, opts, call, codex, claude } = await fixture(t);
  await fs.mkdir(path.dirname(codex));
  const toml =
    '\ufeff# local preferences\r\nmodel = "example"\r\n[mcp_servers.extra]\r\ncommand="keep" # untouched';
  const json =
    '{\r\n  "unrelated": 9007199254740993,\r\n  "mcpServers": {"extra": {"command":"keep"}}\r\n}\r\n';
  await fs.writeFile(codex, toml);
  await fs.writeFile(claude, json);
  const responses = await Promise.all([
    call('connect', 'codex'),
    call('connect', 'codex'),
    call('connect', 'claude'),
  ]);
  assert.equal(responses.filter((r) => r.changed).length, 2);
  const command = responses[0].command;
  assert.notEqual(command, exe);
  assert.equal(responses[2].command, command);
  const tomlOut = await fs.readFile(codex, 'utf8');
  const jsonOut = await fs.readFile(claude, 'utf8');
  assert.ok(tomlOut.startsWith(toml));
  assert.ok(!tomlOut.replaceAll('\r\n', '').includes('\n'));
  assert.ok(jsonOut.includes('"unrelated": 9007199254740993,'));
  const servers = JSON.parse(jsonOut).mcpServers;
  assert.equal(servers.extra.command, 'keep');
  assert.equal(servers.runfader.command, command);
  assert.deepEqual(servers.runfader.args, ['--project', await fs.realpath(root), 'mcp']);
  assert.ok(tomlOut.includes('command = ' + JSON.stringify(command)));
  for (const [client, file, expected] of [
    ['codex', codex, tomlOut],
    ['claude', claude, jsonOut],
  ]) {
    assert.equal((await call('connect', client)).changed, false);
    assert.equal(await fs.readFile(file, 'utf8'), expected);
    const old = expected.replace(path.basename(path.dirname(command)), '0'.repeat(64));
    await fs.writeFile(file, old);
    assert.equal((await call('connect', client)).changed, true);
    assert.equal(await fs.readFile(file, 'utf8'), expected);
  }
  const request = exec(command, servers.runfader.args, opts);
  request.child.stdin.end(
    JSON.stringify({ jsonrpc: '2.0', method: 'initialize', params: {}, id: 1 }) + '\n',
  );
  assert.equal(JSON.parse((await request).stdout).result.serverInfo.name, 'runfader');
});
test('connect refuses malformed or foreign entries without rewriting user files', async (t) => {
  const { codex, claude, call } = await fixture(t);
  await assert.rejects(call('--agent', 'connect', 'codex'), /only developers/);
  await fs.mkdir(path.dirname(codex));
  for (const [client, file, text] of [
    ['codex', codex, '[mcp_servers.runfader]\ncommand = "custom"\nargs = []\n'],
    ['codex', codex, '[private_token_in_invalid_config'],
    ['claude', claude, '{"mcpServers":{"runfader":{"command":"other"}}}'],
    ['claude', claude, '{"mcpServers":{}, "mcpServers":{}}'],
    ['claude', claude, '{"mcpServers":[] }'],
    ['claude', claude, '{"private_token_in_invalid_config":'],
  ]) {
    await fs.writeFile(file, text);
    await assert.rejects(
      call('connect', client),
      (e) =>
        !e.message.includes('private_token_in_invalid_config') &&
        /cannot safely update/.test(e.message),
    );
    assert.equal(await fs.readFile(file, 'utf8'), text);
  }
});
test('connect refuses .codex links and does not trust a modified MCP binary', async (t) => {
  const { root, call, claude, parent } = await fixture(t);
  const other = path.join(parent, 'unrelated');
  await fs.mkdir(other);
  await fs.symlink(other, path.join(root, '.codex'), win ? 'junction' : 'dir');
  await assert.rejects(call('connect', 'codex'), /link|reparse/);
  assert.deepEqual(await fs.readdir(other), []);
  const result = await call('connect', 'claude');
  const before = await fs.readFile(claude);
  await fs.appendFile(result.command, 'modified');
  await assert.rejects(call('connect', 'claude'), /verification/);
  assert.deepEqual(await fs.readFile(claude), before);
});

test('connect refuses the home directory and a project that shares CODEX_HOME', async (t) => {
  const { root, opts, call, codex, claude } = await fixture(t);
  const home = win ? 'USERPROFILE' : 'HOME';
  const original = opts.env[home];
  opts.env[home] = root;
  for (const client of ['codex', 'claude'])
    await assert.rejects(call('connect', client), /home directory/);
  opts.env[home] = original;
  opts.env.CODEX_HOME = '.codex';
  await assert.rejects(call('connect', 'codex'), /CODEX_HOME/);
  await assert.rejects(fs.access(path.dirname(codex)));
  await assert.rejects(fs.access(claude));
});
test('connect supports inline TOML servers without reformatting unrelated config', async (t) => {
  const { codex, call } = await fixture(t);
  await fs.mkdir(path.dirname(codex));
  const tail = 'extra = {command="keep"} } # note\n[profile]\nname="work"\n';
  await fs.writeFile(codex, 'mcp_servers = { ' + tail);
  assert.equal((await call('connect', 'codex')).changed, true);
  const contents = await fs.readFile(codex, 'utf8');
  assert.match(contents, /^mcp_servers = \{ runfader = \{ command/);
  assert.ok(contents.endsWith(tail));
  assert.equal((await call('connect', 'codex')).changed, false);
});
