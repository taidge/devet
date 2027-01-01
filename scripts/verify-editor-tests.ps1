#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
# Exercise a real, dependency-free package in an isolated workspace.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Native UI Automation requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
. (Join-Path $PSScriptRoot 'pointer-uia.ps1')
$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve Devet workspace' }
$target = ($metadata | ConvertFrom-Json).target_directory
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('editor-tests-uia-' + [guid]::NewGuid().ToString('N')))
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
name = "devet_editor_tests"
version = "0.1.0"
edition = "2024"
[workspace]
'@)
[IO.File]::WriteAllText($lib, @'
#[test] fn first() {
    println!("first output {}", if std::path::Path::new("first.txt").exists() { "again" } else { "initial" }); std::fs::write("first.txt", "ran").unwrap(); let _ = std::panic::catch_unwind(|| panic!("caught before assertion"));
    assert_eq!(17, 42);
}
#[test] fn second() {
    std::fs::write("second.txt", "ran").unwrap();
    panic!("second failure");
}
#[test] fn successful() {
    println!("retained success output");
}
'@)
function Invoke-PeekToggle($parent, [string]$Label) {
    $node = Wait-DevetControl $parent $Label
    $toggle = $null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$toggle)) {
        $toggle.Toggle()
    } else {
        Invoke-DevetButton $parent $Label
    }
}
function Get-EditorGap {
    $anchor = (Wait-DevetControl $main 'Peek Test Error · Line 3').Current.BoundingRectangle
    $following = (Wait-DevetControl $main 'Run Test · second').Current.BoundingRectangle
    return $following.Top - $anchor.Top
}

function Test-PeekResize($peek, [double]$gap) {
    # Measure only the first test body. A CodeLens can add an extra
    # display row above the next test, so the cross-test gap is not a ruler.
    $firstMark = (Wait-DevetControl $main 'Run Test · first').Current.BoundingRectangle
    $thirdMark = (Wait-DevetControl $main 'Peek Test Error · Line 3').Current.BoundingRectangle
    $step = ($thirdMark.Top - $firstMark.Top) / 2
    $slot = $peek.Current.BoundingRectangle
    $expanded = Get-EditorGap
    if ($step -le 0 -or $slot.Height -lt 3 * $step -or [Math]::Abs($expanded - $gap - $slot.Height) -gt 2) {
        throw "Expected a zone between source marks. Closed $gap, open $expanded, peek $slot."
    }
    $handle = (Wait-DevetControl $peek 'Resize Test Peek').Current.BoundingRectangle
    if ([Math]::Abs($slot.Bottom - $handle.Bottom) -gt 2) { throw "Unexpected handle position $handle in $slot" }
    $x = [int]($handle.Left + $handle.Width / 2)
    $y = [int]($handle.Top + $handle.Height / 2)
    # Prefer an upward drag so that the next declaration stays visible.
    $direction = if ($slot.Height -ge 8 * $step - 1) { -1 } else { 1 }
    $last = [int]($y + $direction * 2.4 * $step)
    $change = $direction * 2 * $step
    Write-Output "Measured $step px per row, $gap px between marks, preview $slot."
    $hwnd = $main.Current.NativeWindowHandle
    foreach ($event in @(@($y,0x200,0),@($y,0x201,1),@(($y+7),0x200,1),@($last,0x200,1),@($last,0x202,0))) {
        [DevetTestPointer]::Send($hwnd,$child.Id,$x,$event[0],$event[1],$event[2])
        Start-Sleep -Milliseconds 85
    }
    $deadline = [datetime]::UtcNow.AddSeconds(10)
    do {
        $slotAfter = (Wait-DevetControl $main 'Test failure peek').Current.BoundingRectangle
        if ([Math]::Abs($slotAfter.Height - $slot.Height - $change) -le 2) { break }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $deadline)
    $resized = Get-EditorGap
    if ([Math]::Abs($resized - $expanded - $change) -gt 2 -or [Math]::Abs($resized - $gap - $slotAfter.Height) -gt 2) {
        throw "Resize did not move the following source line. Before $expanded, after $resized, peek $slotAfter."
    }
    Write-Output "Verified source spacing for closed, open and resized peeks ($gap, $expanded, $resized px)."
}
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
    $null = Wait-DevetControl $main 'Run first'
    Invoke-DevetButton $main 'first'
    Invoke-DevetButton $main 'Run Test · first'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Run tests' -Gone
    $first = Join-Path $dir.FullName 'first.txt'
    $second = Join-Path $dir.FullName 'second.txt'
    if ((Test-Path -LiteralPath $first) -or (Test-Path -LiteralPath $second)) {throw 'Cancelled gutter action executed tests'}
    Invoke-DevetButton $main 'Run All'
    Invoke-DevetButton $main 'Run tests'
    $null = Wait-DevetControl $main 'Rerun Failed Tests'
    if (!(Test-Path -LiteralPath $first) -or !(Test-Path -LiteralPath $second)) {throw 'Missing real test output'}
    Write-Output 'Verified source link, native gutter action, review cancellation and two real failures.'
    Invoke-DevetButton $main 'Peek Test Error · second'
    $peek = Wait-EditorPeek 'second failure'
    Invoke-DevetButton $peek 'Close Test Peek'
    Wait-DevetControl $main 'Test failure peek' -Gone
    $groupName = 'lib.rs · 3 · 2 failed'
    Invoke-DevetButton $main $groupName
    Wait-DevetControl $main 'Peek Test Error · first' -Gone
    Invoke-DevetButton $main "Peek First Failure · $groupName"
    $peek = Wait-EditorPeek 'Left: 17'
    Invoke-DevetButton $peek 'Close Test Peek'
    Wait-DevetControl $main 'Test failure peek' -Gone
    Invoke-DevetButton $main $groupName
    $null = Wait-DevetControl $main 'Peek Test Error · first'
    Write-Output 'Verified leaf and collapsed group targeting from Testing.'
    $normalGap = Get-EditorGap
    Invoke-DevetButton $main 'Peek Test Error · Line 3'
    $peek = Wait-EditorPeek 'Left: 17'
    $null = Wait-DevetControl $peek 'Right: 42'
    Test-PeekResize $peek $normalGap
    $peek = Wait-EditorPeek 'Left: 17'
    Invoke-DevetButton $peek 'Previous Test Message'
    $peek = Wait-EditorPeek 'caught before assertion'
    Invoke-DevetButton $peek 'Previous Test Message'
    $peek = Wait-EditorPeek 'first output initial'
    Invoke-DevetButton $peek 'Next Test Message'
    $peek = Wait-EditorPeek 'caught before assertion'
    Invoke-DevetButton $peek 'Next Test Message'
    $peek = Wait-EditorPeek 'Left: 17'
    Write-Output 'Verified isolated captured output and two separate Rust panics in the same test.'
    Invoke-DevetButton $peek 'Next Failure'
    $peek = Wait-EditorPeek 'second failure'
    Invoke-DevetButton $peek 'Previous Failure'
    $peek = Wait-EditorPeek 'Left: 17'
    Invoke-DevetButton $peek 'Close Test Peek'
    Wait-DevetControl $main 'Test failure peek' -Gone
    if ([Math]::Abs((Get-EditorGap) - $normalGap) -gt 2) { throw 'Closing the test peek left a gap in the editor' }
    Write-Output 'Verified inline failure, assertion values, navigation and close.'
    Invoke-DevetButton $main 'Peek Test Error · Line 7'
    $peek = Wait-EditorPeek 'second failure'
    Invoke-DevetButton $peek 'Show Test Results'
    Wait-DevetControl $main 'Test failure peek' -Gone
    $null = Wait-DevetControl $main 'second failure'
    [IO.File]::WriteAllText($second, 'untouched')
    [IO.File]::WriteAllText($first, 'pending')
    Invoke-DevetButton $main 'Peek Test Error · Line 3'
    $peek = Wait-EditorPeek 'Left: 17'
    Invoke-DevetButton $peek 'Rerun Test'
    Invoke-DevetButton $main 'Run tests'
    $null = Wait-DevetControl $main 'Test Results · 2 runs'
    $null = Wait-DevetControl $main 'Rerun Failed Tests'
    if ([IO.File]::ReadAllText($first) -ne 'ran' -or [IO.File]::ReadAllText($second) -ne 'untouched') {
        throw 'Peek rerun did not isolate the selected test'
    }
    $null = Wait-DevetControl $main 'Peek Test Error · Line 7'
    Invoke-DevetButton $main 'Peek Test Error · Line 3'
    $peek = Wait-EditorPeek 'Left: 17'
    Invoke-PeekToggle $peek 'Toggle Test Peek History'
    $history = Wait-DevetControl $main 'Test peek history'
    $names = @($history.FindAll([System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name } |
        Where-Object { $_ -match '^#[0-9]+ · first$' } | Select-Object -Unique)
    if ($names.Count -ne 2) { throw "Expected both runs in history, found $names" }
    Invoke-PeekToggle $history $names[-1]
    $deadline = [datetime]::UtcNow.AddSeconds(15)
    do {
        $selected = Wait-DevetControl $main $names[-1]
        try {
            $state = $selected.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState
            if ($state -eq [System.Windows.Automation.ToggleState]::On) {break}
        } catch [System.Windows.Automation.ElementNotAvailableException] { }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $deadline)
    if ($state -ne [System.Windows.Automation.ToggleState]::On) { throw 'Historical selection did not follow the older run' }
    $peek = Wait-EditorPeek 'Left: 17'
    Invoke-DevetButton $peek 'Next Test Message'
    $peek = Wait-EditorPeek 'first output initial'
    $initial = $names[-1].Split(' ')[0]
    Invoke-PeekToggle $peek "$initial · successful"
    $peek = Wait-EditorPeek 'retained success output'
    Invoke-DevetButton $peek 'Show Test Results'
    Wait-DevetControl $main 'Test failure peek' -Gone
    $null = Wait-DevetControl $main 'retained success output'
    Invoke-DevetButton $main 'Peek Test Message'
    $peek = Wait-EditorPeek 'retained success output'
    Invoke-DevetButton $peek 'Close Test Peek'
    Wait-DevetControl $main 'Test failure peek' -Gone
    $null = Wait-DevetControl $main 'Test Results · 2 runs'
    Write-Output 'Verified retained output from a previous run and a passing test, including round trip to Test Results.'
    Invoke-DevetButton $main 'Clear Test Results'
    Wait-DevetControl $main 'Peek Test Error · Line 3' -Gone
    Wait-DevetControl $main 'Peek Test Error · Line 7' -Gone
    $null = Wait-DevetControl $main 'Run Test · first'
    Write-Output 'Verified selection in Test Results, isolated rerun, retained sibling error and clear.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    $child.Dispose()
}
