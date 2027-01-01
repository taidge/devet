#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
# Exercise a real, dependency-free package in an isolated workspace.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Native UI Automation requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve Devet workspace' }
$target = ($metadata | ConvertFrom-Json).target_directory
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('test-results-uia-' + [guid]::NewGuid().ToString('N')))
$src = (New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')).FullName
if ($Theme -ne 'Default') {
    $config = New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
    $settings = @{ 'workbench.colorTheme' = $Theme } | ConvertTo-Json
    [IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'), $settings)
}
$manifest = Join-Path $dir.FullName 'Cargo.toml'
$lib = Join-Path $src 'lib.rs'
$marker = Join-Path $dir.FullName 'run.txt'
[IO.File]::WriteAllText($manifest, @'
[package]
name = "devet_results"
version = "0.1.0"
edition = "2024"
[workspace]
'@)
function Set-ExampleTest([int]$Actual) {
    $content = @"
#[test]
fn ordinary() {
    std::fs::write("ordinary.txt", "ran").unwrap();
}
#[test]
fn broken() {
    std::fs::write("run.txt", "$Actual").unwrap();
    assert_eq!($Actual, 42);
}
"@
    [IO.File]::WriteAllText($lib, $content)
}
function Select-ResultRow([string]$Label) {
    $node = Wait-DevetControl $main $Label
    $pattern = $null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        $pattern.Toggle()
    } else {
        $node.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
}
function Find-Run([string]$Prefix) {
    $history = Wait-DevetControl $main 'Test result history'
    $elements = $history.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $elements) {
        if ($item.Current.Name.StartsWith($Prefix)) {return $item.Current.Name}
    }
    throw "Run '$Prefix' not found"
}
Set-ExampleTest 17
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
    $null = Wait-DevetControl $main 'Run broken'
    Invoke-DevetButton $main 'Run All'
    Invoke-DevetButton $main 'Run tests'
    $null = Wait-DevetControl $main 'Rerun Failed Tests'
    $null = Wait-DevetControl $main 'Go to Failure'
    $null = Wait-DevetControl $main 'Left: 17'
    $null = Wait-DevetControl $main 'Right: 42'
    $failed = Find-Run 'Run #'
    if ($failed -notlike '*Failed*1/2*') {throw "Unexpected first run $failed"}
    $sibling = Join-Path $dir.FullName 'ordinary.txt'
    if ([IO.File]::ReadAllText($sibling) -ne 'ran') {throw 'Missing sibling test'}
    Write-Output "Verified native assertions and failure location for $failed"
    Invoke-DevetButton $main 'Show Failures Only'
    $null = Wait-DevetControl $main 'Show All Tests'
    Wait-DevetControl $main 'Passed · ordinary' -Gone
    Invoke-DevetButton $main 'Show Target Output'
    $null = Wait-DevetControl $main 'Rerun Target'
    Invoke-DevetButton $main 'Show Run Output'
    Wait-DevetControl $main 'Rerun Target' -Gone
    Invoke-DevetButton $main 'Rerun Failed Tests'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Run tests' -Gone
    [IO.File]::WriteAllText($sibling, 'untouched')
    Set-ExampleTest 42
    Invoke-DevetButton $main 'Rerun Failed Tests'
    Invoke-DevetButton $main 'Run tests'
    $null = Wait-DevetControl $main 'Passed · broken'
    $null = Wait-DevetControl $main 'Rerun Test Run'
    if ([IO.File]::ReadAllText($marker) -ne '42' -or [IO.File]::ReadAllText($sibling) -ne 'untouched') {
        throw 'Failed-only rerun did not execute exactly the selected test'
    }
    Write-Output 'Verified target and run output, review cancellation and failed-only rerun.'
    Invoke-DevetButton $main 'Tasks'
    Invoke-DevetButton $main 'Test Results'
    Select-ResultRow $failed
    Select-ResultRow 'Failed · broken'
    $null = Wait-DevetControl $main 'Left: 17'
    Invoke-DevetButton $main 'Go to Failure'
    $null = Wait-DevetControl $main 'Source changed since this test ran. View the message in Test Results'
    $null = Wait-DevetControl $main 'Go to Test'
    Invoke-DevetButton $main 'Show Most Recent Output'
    $null = Wait-DevetControl $main 'Passed · broken'
    Invoke-DevetButton $main 'Clear Test Results'
    $null = Wait-DevetControl $main 'No test results'
    Wait-DevetControl $main 'Clear Test Results' -Gone
    Write-Output 'Verified history after a newer run, stale location protection, latest output and clear.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    $child.Dispose()
}
