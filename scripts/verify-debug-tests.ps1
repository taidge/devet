#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
# Exercise a real, dependency-free package in an isolated workspace.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Native UI Automation requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve Devet workspace' }
$target = ($metadata | ConvertFrom-Json).target_directory
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('debug-tests-uia-' + [guid]::NewGuid().ToString('N')))
$src = (New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')).FullName
if ($Theme -ne 'Default') {
    $config = New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
    $settings = @{ 'workbench.colorTheme' = $Theme } | ConvertTo-Json
    [IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'), $settings)
}
$manifest = Join-Path $dir.FullName 'Cargo.toml'
$lib = Join-Path $src 'lib.rs'
[IO.File]::WriteAllText($manifest, @'
[package]
name = "devet_debug_tests"
version = "0.1.0"
edition = "2024"
[workspace]
'@)
[IO.File]::WriteAllText($lib, @'
#[test] fn first() {
    std::fs::write("first.txt", "ran").unwrap();
    assert_eq!(17, 42);
}
#[test] fn second() {
    std::fs::write("second.txt", "ran").unwrap();
    panic!("second failure");
}
'@)
function Wait-EditorPeek([string]$Message) {
    # The old node can still exist between InvokePattern and the next render.
    # Look up the new group on each attempt and scope the text lookup to it.
    $filter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $Message)
    $limit = [datetime]::UtcNow.AddSeconds(20)
    do {
        $peek = Wait-DevetControl $main 'Test failure peek'
        try {
            $node = $peek.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $filter)
            if ($null -ne $node -and $node.Current.BoundingRectangle.Width -gt 0) {
                Write-Host "Verified peek content '$Message'."
                return $peek
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] { }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $limit)
    $items = $peek.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $items) {Write-Host "$($item.Current.Name) $($item.Current.BoundingRectangle)"}
    throw "Expected '$Message' in current test peek."
}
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
    $null = Wait-DevetControl $main 'Debug first'
    Invoke-DevetButton $main 'first'
    Invoke-DevetButton $main 'Debug All'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Debug tests' -Gone
    $first = Join-Path $dir.FullName 'first.txt'
    $second = Join-Path $dir.FullName 'second.txt'
    if ((Test-Path -LiteralPath $first) -or (Test-Path -LiteralPath $second)) {throw 'Cancelled debug action executed tests'}
    Invoke-DevetButton $main 'Debug first'
    Invoke-DevetButton $main 'Debug tests'
    $null = Wait-DevetControl $main 'Debug Failed Tests'
    if (!(Test-Path -LiteralPath $first) -or (Test-Path -LiteralPath $second)) {throw 'Debugger did not run only the selected test'}
    Write-Output 'Verified cancelled Debug All, reviewed exact selection and real test execution.'
    Invoke-DevetButton $main 'Peek Test Error · Line 3'
    $peek = Wait-EditorPeek 'Left: 17'
    $null = Wait-DevetControl $peek 'Right: 42'
    Invoke-DevetButton $peek 'Debug Test'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Debug tests' -Gone
    Invoke-DevetButton $main 'Debug Failed Tests'
    Invoke-DevetButton $main 'Debug tests'
    $null = Wait-DevetControl $main 'Test Results · 2 runs'
    $null = Wait-DevetControl $main 'Debug Failed Tests'
    if (Test-Path -LiteralPath $second) {throw 'Historical debug ran a sibling test'}
    Write-Output 'Verified assertion output, peek action and failed test history.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    $child.Dispose()
}
