// Pass a native Code executable and an unpacked extension. No installation
// in the developer's profile, and no agent settings outside the test folders.
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const exec = require('node:util').promisify(require('node:child_process').execFile);
async function main() {
  const [code, dir, ...flags] = process.argv.slice(2);
  if (!code || !dir)
    throw Error(
      'Usage: node scripts/test-platform.cjs <Code executable> <extension directory> [host flags]',
    );
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'rf-platform-'));
  const workspace = path.join(root, 'demo.code-workspace');
  const result = path.join(root, 'result.json');
  for (const name of ['client', 'server', 'profile', 'extensions'])
    await fs.mkdir(path.join(root, name));
  await fs.writeFile(
    workspace,
    JSON.stringify({ folders: [{ path: 'client' }, { path: 'server' }] }),
  );
  const env = {
    ...process.env,
    RUNFADER_STATE_DIR: path.join(root, 'state'),
    RUNFADER_TEST_RESULT: result,
    RUNFADER_TEST_PROFILE: path.join(root, 'profile'),
  };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.VSCODE_IPC_HOOK_CLI;
  try {
    await exec(
      code,
      [
        '--new-window',
        '--disable-workspace-trust',
        '--disable-extensions',
        '--skip-welcome',
        '--skip-release-notes',
        '--disable-updates',
        '--disable-gpu',
        '--user-data-dir=' + path.join(root, 'profile'),
        '--extensions-dir=' + path.join(root, 'extensions'),
        '--extensionDevelopmentPath=' + path.resolve(dir),
        '--extensionTestsPath=' + path.resolve(__dirname, '../tests/vscode-platform.cjs'),
        ...flags,
        workspace,
      ],
      { env, windowsHide: true, timeout: 85000, maxBuffer: 4 * 1024 * 1024 },
    );
    console.log('PASS', await fs.readFile(result, 'utf8'));
  } catch (e) {
    console.error(e.stdout?.slice(-1500), e.stderr?.slice(-1500));
    throw Error('Extension host verification failed. See ' + root);
  }
  if (path.dirname(root) === os.tmpdir() && path.basename(root).startsWith('rf-platform-'))
    await fs.rm(root, { recursive: true, maxRetries: 5, retryDelay: 200 });
}
main().catch((e) => {
  console.error(e.message);
  process.exitCode = 1;
});
