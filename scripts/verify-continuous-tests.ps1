#requires -Version 7.0
# Exercise a real, dependency-free package in an isolated workspace.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Native UI Automation requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve Devet workspace' }
$target = ($metadata | ConvertFrom-Json).target_directory
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('continuous-uia-' + [guid]::NewGuid().ToString('N')))
$src = (New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')).FullName
$manifest = Join-Path $dir.FullName 'Cargo.toml'
$lib = Join-Path $src 'lib.rs'
$marker = Join-Path $dir.FullName 'run.txt'
[IO.File]::WriteAllText($manifest, @'
[package]
name = "devet_live_watch"
version = "0.1.0"
edition = "2024"
[workspace]
'@)
function Set-ExampleTest([string]$Text, [string]$Exit) {
    $content = @"
#[test]
fn watched() {
    std::fs::write("run.txt", "$Text").unwrap();
    $Exit
}
#[test]
fn unselected() { std::fs::write("wrong.txt","unexpected").unwrap(); }
"@
    [IO.File]::WriteAllText($lib, $content)
}
function Start-ExampleWatch {
    $button = Wait-DevetControl $main 'Start Continuous Run for watched'
    # A pressed Sapid button exposes TogglePattern through AccessKit.
    $pattern = $null
    if ($button.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        $pattern.Toggle()
    } else {
        $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
}
function Wait-ExampleResult([string]$Text, [string]$ResultFile=$marker) {
    $limit = [datetime]::UtcNow.AddSeconds(70)
    do {
        if ($child.HasExited) { throw "Devet exited before $Text" }
        if (Test-Path -LiteralPath $ResultFile) {
            try { if ([IO.File]::ReadAllText($ResultFile) -ceq $Text) {return} } catch [IO.IOException] { }
        }
        Start-Sleep -Milliseconds 120
    } while ([datetime]::UtcNow -lt $limit)
    throw "Timed out waiting for $Text in $ResultFile"
}
Set-ExampleTest 'initial' ''
$start = [Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute = $false
$start.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory = $dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION'] = 'off'
$child = [Diagnostics.Process]::Start($start)
try {
    $processFilter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $child.Id)
    $main = Wait-DevetWindow "$($dir.Name) — Devet"
    Invoke-DevetButton $main 'Testing'
    Start-ExampleWatch
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Enable Continuous Run' -Gone
    if (Test-Path -LiteralPath $marker) {throw 'The cancelled review ran Cargo'}
    Start-ExampleWatch
    Invoke-DevetButton $main 'Enable Continuous Run'
    Wait-ExampleResult 'initial'
    $null = Wait-DevetControl $main 'Continuous Run is active'
    $null = Wait-DevetControl $main 'Stop Continuous Run for watched'
    Write-Output 'Verified review, initial execution and the watching badge.'
    Set-ExampleTest 'failed' 'panic!("expected failure");'
    Wait-ExampleResult 'failed'
    $null = Wait-DevetControl $main '1 failed test'
    Set-ExampleTest 'fixed' ''
    Wait-ExampleResult 'fixed'
    $null = Wait-DevetControl $main 'Continuous Run is active'
    if (Test-Path -LiteralPath (Join-Path $dir.FullName 'wrong.txt')) {throw 'Unselected sibling ran'}
    Write-Output 'Verified failure, repair and selection isolation.'
    Invoke-DevetButton $main 'Stop Continuous Run'
    Wait-DevetControl $main 'Continuous Run is active' -Gone
    $null = Wait-DevetControl $main 'Start Continuous Run for watched'
    Set-ExampleTest 'stopped' ''
    Start-Sleep -Milliseconds 2000
    if ([IO.File]::ReadAllText($marker) -cne 'fixed') {throw 'Test executed after Stop'}
    Write-Output 'Verified Stop. Starting an independent workspace watch.'
    Invoke-DevetButton $main 'Start Continuous Run'
    Invoke-DevetButton $main 'Enable Continuous Run'
    Wait-ExampleResult 'stopped'
    $null = Wait-DevetControl $main 'Continuous Run is active'
    $null = Wait-DevetControl $main 'Continuous Run inherited by watched'
    if (!(Test-Path -LiteralPath (Join-Path $dir.FullName 'wrong.txt'))) {throw 'Watch All excluded the sibling'}
    [IO.File]::AppendAllText($lib, [Environment]::NewLine + '#[test] fn added() { std::fs::write("added.txt","ran").unwrap(); }')
    Wait-ExampleResult 'ran' (Join-Path $dir.FullName 'added.txt')
    $null = Wait-DevetControl $main 'Continuous Run inherited by added'
    $null = Wait-DevetControl $main 'Continuous Run is active'
    [IO.File]::AppendAllText($manifest, [Environment]::NewLine + '# changed after approval')
    $null = Wait-DevetControl $main 'Start Continuous Run for watched'
    Wait-DevetControl $main 'Continuous Run is active' -Gone
    Write-Output 'Verified new tests in an existing target and revocation after a manifest edit.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified Stop and normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    $child.Dispose()
}
