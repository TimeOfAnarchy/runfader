$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Cargo build failed' }
    $manifest = Get-Content -LiteralPath extension/package.json -Raw | ConvertFrom-Json
    $hostInfo = rustc -vV
    if ($hostInfo -notcontains 'host: x86_64-pc-windows-msvc') { throw 'This package targets native Windows x64' }
    $dist = Join-Path $root 'dist'
    $bin = Join-Path $root 'extension/bin'
    New-Item -ItemType Directory -Force -Path $dist,$bin | Out-Null
    $build = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
    $executable = Join-Path $build 'release/runfader.exe'
    Copy-Item -LiteralPath $executable -Destination $bin
    Copy-Item -LiteralPath $executable -Destination $dist
    Copy-Item -LiteralPath README.md -Destination extension/README.md
    Copy-Item -LiteralPath LICENSE -Destination extension/LICENSE
    node scripts/binary-notices.cjs x86_64-pc-windows-msvc extension/notices
    if ($LASTEXITCODE -ne 0) { throw 'Could not collect binary license notices' }
    $archive = Join-Path $dist 'runfader-windows-x86_64.zip'
    Compress-Archive -LiteralPath (Join-Path $bin 'runfader.exe'),'extension/LICENSE','extension/notices' -DestinationPath $archive -Force
    $skillDir = Join-Path $root 'extension/skills/runfader'
    New-Item -ItemType Directory -Force -Path $skillDir | Out-Null
    Copy-Item -LiteralPath skills/runfader/SKILL.md -Destination $skillDir
    Set-Location -LiteralPath extension
    $package = Join-Path $dist ("runfader-win32-x64-" + $manifest.version + ".vsix")
    npx.cmd --yes --package @vscode/vsce@4.1.1 -- vsce package --no-dependencies --target win32-x64 --out $package
    if ($LASTEXITCODE -ne 0) { throw 'VSIX packaging failed' }
} finally {
    Pop-Location
}
