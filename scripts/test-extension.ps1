$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$testRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('runfader-editor-' + [Guid]::NewGuid())
$workspace = Join-Path $testRoot 'workspace'
New-Item -ItemType Directory -Path $workspace -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $workspace '.vscode'),(Join-Path $workspace 'dir with spaces') | Out-Null
Copy-Item -LiteralPath (Join-Path $root 'tests/tasks.fixture.json') -Destination (Join-Path $workspace '.vscode/tasks.json')
$code = Join-Path (Split-Path -Parent (Split-Path -Parent (Get-Command code.cmd).Source)) 'Code.exe'
$oldState = $env:RUNFADER_STATE_DIR
$oldResult = $env:RUNFADER_TEST_RESULT
try {
    $env:RUNFADER_STATE_DIR = Join-Path $testRoot 'state'
    $env:RUNFADER_TEST_RESULT = Join-Path $testRoot 'result.txt'
    $uiArgs = @(
        '--new-window', '--disable-workspace-trust', '--disable-extensions',
        '--skip-welcome', '--skip-release-notes', '--disable-updates',
        ('--user-data-dir="' + (Join-Path $testRoot 'profile') + '"'),
        ('--extensions-dir="' + (Join-Path $testRoot 'extensions') + '"'),
        ('--extensionDevelopmentPath="' + (Join-Path $root 'extension') + '"'),
        ('--extensionTestsPath="' + (Join-Path $root 'tests/vscode.cjs') + '"'),
        ('"' + $workspace + '"')
    )
    $proc = Start-Process -FilePath $code -ArgumentList $uiArgs -WindowStyle Hidden -PassThru
    if (!$proc.WaitForExit(60000)) { $proc.Kill($true); throw 'Extension tests timed out' }
    if ($proc.ExitCode -ne 0 -or !(Test-Path -LiteralPath $env:RUNFADER_TEST_RESULT)) {
        throw ("Extension host test failed. Logs: " + $testRoot)
    }
    $binary = Join-Path $root 'extension/bin/runfader.exe'
    $survivor = (& $binary --json --project $workspace ps | ConvertFrom-Json) | Where-Object name -eq 'editor-survivor'
    if ($survivor.status -ne 'running' -or !(Get-Process -Id $survivor.pid -ErrorAction SilentlyContinue)) {
        throw 'The managed run did not survive the extension host closing'
    }
    & $binary --project $workspace stop $survivor.id | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Could not stop the isolated editor test run' }
    Write-Output 'PASS VS Code extension host: discovery, live log, pins, agent restart, panel stop and editor disconnect.'
    $resolved = (Resolve-Path -LiteralPath $testRoot).Path
    $tempParent = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath()).TrimEnd('\')
    if ((Split-Path -Parent $resolved) -eq $tempParent -and (Split-Path -Leaf $resolved) -match '^runfader-editor-[0-9a-f-]{36}$') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
} finally {
    $env:RUNFADER_STATE_DIR = $oldState
    $env:RUNFADER_TEST_RESULT = $oldResult
}
