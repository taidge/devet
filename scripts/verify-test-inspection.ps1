#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
$ErrorActionPreference='Stop'
if (!$IsWindows) {throw 'Requires Windows UI Automation'}
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata=cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) {throw 'Cannot resolve workspace'}
$target=($metadata|ConvertFrom-Json).target_directory
$dir=New-Item -ItemType Directory -Path (Join-Path $target ('test-inspection-uia-'+[guid]::NewGuid().ToString('N')))
$src=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')
if ($Theme -ne 'Default') {
    $settings=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
    [IO.File]::WriteAllText((Join-Path $settings.FullName 'settings.json'),(@{'workbench.colorTheme'=$Theme}|ConvertTo-Json))
}
[IO.File]::WriteAllText((Join-Path $dir.FullName 'Cargo.toml'),@'
[package]
name = "devet_trace"
version = "0.1.0"
edition = "2024"
[workspace]
'@)
$lib=Join-Path $src.FullName 'lib.rs'
[IO.File]::WriteAllText($lib,@'
#[test]
fn check_values() {
    let mut counts = std::fs::read_to_string("trace.txt").unwrap_or_default();
    counts.push_str(&std::env::var("RUST_BACKTRACE").unwrap_or_default());
    std::fs::write("trace.txt", counts).unwrap();
    assert_eq!("north\nleft item\nsouth", "north\nright item\nsouth");
}
#[test]
fn sibling() {
    std::fs::write("sibling.txt", "ran").unwrap();
}
'@)
$trace=Join-Path $dir.FullName 'trace.txt'
$sibling=Join-Path $dir.FullName 'sibling.txt'
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
$start.Environment['RUST_BACKTRACE']='0'
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$child=[Diagnostics.Process]::Start($start)
$diagnostic = $child.StandardError.ReadToEndAsync()
$outputText = $child.StandardOutput.ReadToEndAsync()
function Close-ReadOnlyPreview {
    Invoke-DevetButton $main 'Return from read-only preview (Esc)'
    Wait-DevetControl $main 'Return from read-only preview (Esc)' -Gone
}
function Wait-FrameCursor {
    # AccessKit can expose the Go to Line label as a static leaf without its
    # own bounds. Check after the preview has closed so only source is active.
    $limit=[DateTime]::UtcNow.AddSeconds(20)
    $match=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'Ln 6, Col 5')
    do {
        if ($child.HasExited) { throw 'Devet exited before navigating to the stack source' }
        if ($main.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$match)) {return}
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $limit)
    throw 'Source cursor did not move to line 6 column 5'
}
function Find-TestFrame {
    $stack=Wait-DevetControl $main 'Test call stack'
    $items=$stack.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $items) {
        if ($item.Current.Name -like 'Preview Frame · *devet_trace*check_values*') {
            return $item.Current.Name
        }
    }
    throw "Missing check_values source in $($items | ForEach-Object {$_.Current.Name})"
}
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$($dir.Name) — Devet"
    Invoke-DevetButton $main 'Testing'
    $null=Wait-DevetControl $main 'Run check_values'
    Invoke-DevetButton $main 'Run All'
    Invoke-DevetButton $main 'Run tests'
    $null=Wait-DevetControl $main 'Compare Assertion Values'
    if ([IO.File]::ReadAllText($trace) -ne '0') {throw 'First test did not inherit environment'}
    [IO.File]::WriteAllText($sibling,'unchanged')
    Invoke-DevetButton $main 'Open Test Message in Editor'
    $null=Wait-DevetControl $main 'Find or go to line'
    Close-ReadOnlyPreview
    Invoke-DevetButton $main 'Compare Assertion Values'
    $null=Wait-DevetControl $main 'Test assertion diff'
    foreach ($side in 'Left','Right') {
        $null=Wait-DevetControl $main "Copy $side Value"
        Invoke-DevetButton $main "Open $side Value"
        $null=Wait-DevetControl $main 'Read-only'
        Close-ReadOnlyPreview
    }
    Invoke-DevetButton $main 'Show Test Message'
    Write-Output 'Verified full message, multiline diff and both read-only values.'
    Invoke-DevetButton $main 'Rerun with Backtrace'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Run with Backtrace' -Gone
    if ([IO.File]::ReadAllText($trace) -ne '0') {throw 'Inspection or cancelled review ran tests'}
    Invoke-DevetButton $main 'Rerun with Backtrace'
    Invoke-DevetButton $main 'Run with Backtrace'
    $null=Wait-DevetControl $main 'Show Test Call Stack'
    if ([IO.File]::ReadAllText($trace) -ne '01' -or [IO.File]::ReadAllText($sibling) -ne 'unchanged') {
        throw 'Unexpected backtrace environment or sibling execution'
    }
    Invoke-DevetButton $main 'Show Test Call Stack'
    $frame=Find-TestFrame
    Invoke-DevetButton $main $frame
    $null=Wait-DevetControl $main 'Return from read-only preview (Esc)'
    $null=Wait-DevetControl $main 'Ln 6, Col 5'
    Close-ReadOnlyPreview
    Write-Output 'Verified read-only preview at line 6 column 5.'
    Invoke-DevetButton $main ($frame.Replace('Preview Frame','Open Frame'))
    Wait-FrameCursor
    Write-Output 'Verified scoped backtrace review, real symbolized frame preview and source jump.'
    Invoke-DevetButton $main 'Open Test Message in Editor'
    $null=Wait-DevetControl $main 'Return from read-only preview (Esc)'
    Invoke-DevetButton $main 'Clear Test Results'
    Wait-DevetControl $main 'Return from read-only preview (Esc)' -Gone
    $null=Wait-DevetControl $main 'No test results'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified cleanup and normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    if ($child.HasExited -and $child.ExitCode -ne 0) {
        Write-Warning "Devet exit $($child.ExitCode)"
        Write-Host ($diagnostic.GetAwaiter().GetResult())
        Write-Host ($outputText.GetAwaiter().GetResult())
    }
    $child.Dispose()
}
