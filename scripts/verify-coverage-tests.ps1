#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
# Exercise a real, dependency-free package in an isolated workspace.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Native UI Automation requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve Devet workspace' }
$target = ($metadata | ConvertFrom-Json).target_directory
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('coverage-tests-uia-' + [guid]::NewGuid().ToString('N')))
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
name = "devet_coverage_tests"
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
function Get-CoverageRun {
    $nodes = $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($node in $nodes) {
        if ($node.Current.Name -match '^Test Coverage #(\d+)$') {return $Matches[1]}
    }
    throw 'No coverage run number in the active report'
}
function Invoke-CoverageToggle([string]$Name) {
    $node = Wait-DevetControl $main $Name
    $toggle = $null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$toggle)) {
        $toggle.Toggle()
    } else {
        Invoke-DevetButton $main $Name
    }
    Write-Output "Activated $Name"
}
$start = [Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute = $false
$start.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory = $dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION'] = 'off'
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$child = [Diagnostics.Process]::Start($start)
$diagnostic = $child.StandardError.ReadToEndAsync()
$outputText = $child.StandardOutput.ReadToEndAsync()
try {
    $processFilter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $child.Id)
    $main = Wait-DevetWindow "$($dir.Name) — Devet"
    Invoke-DevetButton $main 'Testing'
    $null = Wait-DevetControl $main 'Run with Coverage first'
    Invoke-DevetButton $main 'first'
    $first = Join-Path $dir.FullName 'first.txt'
    $second = Join-Path $dir.FullName 'second.txt'
    Invoke-DevetButton $main 'Run All with Coverage'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Cancel' -Gone
    if ((Test-Path -LiteralPath $first) -or (Test-Path -LiteralPath $second)) {throw 'Cancelled review executed tests'}
    Invoke-DevetButton $main 'Run with Coverage first'
    Invoke-DevetButton $main 'Run with Coverage'
    Wait-DevetControl $main 'Cancel' -Gone
    $null = Wait-DevetControl $main 'Back to Tests'
    if (!(Test-Path -LiteralPath $first) -or (Test-Path -LiteralPath $second)) {throw 'Expected a single test in the isolated coverage run'}
    Write-Output 'Verified cancelled review and isolated coverage on a failing test.'
    $initial = Get-CoverageRun
    Invoke-DevetButton $main 'Next Missed Line'
    Invoke-CoverageToggle 'Toggle Inline Coverage'
    Invoke-DevetButton $main 'Back to Tests'
    Invoke-DevetButton $main 'Open Test Coverage'
    Invoke-DevetButton $main 'Collect Coverage by Test'
    Invoke-DevetButton $main 'Run with Coverage'
    Wait-DevetControl $main 'Cancel' -Gone
    $null = Wait-DevetControl $main 'Back to Tests'
    if (!(Test-Path -LiteralPath $second)) {throw 'Expected a separate instrumented run for second'}
    Invoke-CoverageToggle 'Filter Coverage to Test'
    $null = Wait-DevetControl $main 'All tests'
    Invoke-DevetButton $main 'first · devet_coverage_tests · lib'
    $null = Wait-DevetControl $main 'Location · first · devet_coverage_tests · lib'
    Invoke-DevetButton $main 'Sort Coverage'
    Invoke-DevetButton $main 'Sort by Coverage'
    $null = Wait-DevetControl $main 'Coverage · first · devet_coverage_tests · lib'
    $recent = Get-CoverageRun
    if ($initial -eq $recent) { throw 'Expected two distinct coverage runs' }
    [IO.File]::WriteAllText($first, 'snapshot')
    [IO.File]::WriteAllText($second, 'snapshot')
    Invoke-DevetButton $main 'Coverage History'
    Invoke-DevetButton $main "Coverage #$initial"
    $null = Wait-DevetControl $main "Test Coverage #$initial"
    Invoke-DevetButton $main 'Select Coverage Target'
    Invoke-DevetButton $main 'devet_coverage_tests · lib'
    $null = Wait-DevetControl $main 'Coverage · devet_coverage_tests · lib'
    Invoke-DevetButton $main 'Close Coverage View'
    Invoke-DevetButton $main 'Show Coverage History'
    Invoke-DevetButton $main "Coverage #$recent"
    $null = Wait-DevetControl $main "Test Coverage #$recent"
    $null = Wait-DevetControl $main 'Coverage · All tests'
    Invoke-DevetButton $main 'Close Test Coverage'
    $null = Wait-DevetControl $main 'Show Coverage History'
    Invoke-DevetButton $main 'View Test Coverage'
    $null = Wait-DevetControl $main "Test Coverage #$recent"
    Invoke-DevetButton $main 'Rerun Failed Tests with Coverage'
    $null = Wait-DevetControl $main 'Run with Coverage'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Cancel' -Gone
    $null = Wait-DevetControl $main 'Test Results · 2 runs'
    if ([IO.File]::ReadAllText($first) -ne 'snapshot' -or [IO.File]::ReadAllText($second) -ne 'snapshot') {
        throw 'Reviewing coverage reran a test'
    }
    Write-Output 'Verified historical run and target selection, close and reopen without test execution.'
    Invoke-DevetButton $main 'Clear Test Coverage'
    $null = Wait-DevetControl $main 'Run All with Coverage'
    if ((Wait-DevetControl $main 'Open Test Coverage').Current.IsEnabled) {throw 'Clearing coverage left an archived report enabled'}
    $null = Wait-DevetControl $main 'Rerun Failed Tests with Coverage'
    Wait-DevetControl $main 'View Test Coverage' -Gone
    Write-Output 'Verified reopening from Test Results and cancelling a new coverage review.'
    Write-Output 'Verified reopened coverage view, test filter, sorting and clear.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    if ($child.HasExited -and $child.ExitCode -ne 0) {
        Write-Warning "Devet exit $($child.ExitCode)"
        Write-Host ($diagnostic.GetAwaiter().GetResult())
        Write-Host ($outputText.GetAwaiter().GetResult())
    }
    $child.Dispose()
}
