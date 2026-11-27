const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const [target, output] = process.argv.slice(2);
const run = (cmd, args) => execFileSync(cmd, args, { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
const metadata = JSON.parse(run('cargo', ['metadata', '--locked', '--format-version=1', '--filter-platform', target]));
const sections = [];
for (const pkg of metadata.packages) {
  if (!pkg.source) continue;
  const dir = path.dirname(pkg.manifest_path);
  const files = fs.readdirSync(dir).filter(name => /^(licen[cs]e|notice|copying|copyright)/i.test(name) && fs.statSync(path.join(dir, name)).isFile());
  if (!files.length) throw new Error(`Missing license text for ${pkg.name} ${pkg.version}`);
  sections.push(`${pkg.name} ${pkg.version} (${pkg.license})`);
  for (const file of files) sections.push(`${file}\n\n${fs.readFileSync(path.join(dir, file), 'utf8').trim()}`);
}
fs.mkdirSync(output, { recursive: true });
fs.writeFileSync(path.join(output, 'Dependencies.txt'), sections.join('\n\n') + '\n');
const sysroot = run('rustc', ['--print', 'sysroot']).trim();
fs.copyFileSync(path.join(sysroot, 'share/doc/rust/COPYRIGHT-library.html'), path.join(output, 'Rust-library.html'));
