#requires -Version 7.0
# Run from the workspace after building devet. UIA calls are scoped to the
# new process. No global keyboard shortcuts or clipboard access are used.
# -RequireFocus also fails when Windows kept the process in the background.
param([switch]$RequireFocus)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'The terminal window check requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')

$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the workspace build directory.' }
$target = ($metadata | ConvertFrom-Json).target_directory
$exe = Join-Path $target 'debug/devet.exe'
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build devet in debug mode first.' }
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('windows-uia-' + [guid]::NewGuid().ToString('N')))
$pref = New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
$file = Join-Path $pref.FullName 'settings.json'
@{
    'editor.accessibilitySupport' = 'on'
    'accessibility.signals.terminalBell' = @{ sound = 'off'; announcement = 'off' }
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $file -Encoding UTF8
$start = [System.Diagnostics.ProcessStartInfo]::new($exe)
$start.UseShellExecute = $false
$start.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory = $dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION'] = 'off'
$mainTitle = "$($dir.Name) — Devet"
$terminalTitle = 'Terminal — Devet'
$child = [System.Diagnostics.Process]::Start($start)
try {
    $processFilter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $child.Id)
    $main = Wait-DevetWindow $mainTitle
    Invoke-DevetButton $main 'Terminal (Ctrl+`)'
    $null = Wait-DevetControl $main 'Terminal input'
    Invoke-DevetButton $main 'Split Terminal (Ctrl+Shift+5)'
    $null = Wait-DevetControl $main 'Right terminal input'
    Invoke-DevetButton $main 'Move Terminal into New Window'
    $moved = Wait-DevetWindow $terminalTitle
    $null = Wait-DevetControl $moved 'Terminal editor input' -Focused
    Wait-DevetControl $main 'Right terminal input' -Gone
    $null = Wait-DevetControl $main 'Terminal input'
    Invoke-DevetButton $moved 'Find in Terminal Editor (Ctrl+F)'
    $null = Wait-DevetControl $moved 'Find in terminal'
    Wait-DevetControl $main 'Close Terminal Find (Escape)' -Gone
    Invoke-DevetButton $moved 'Close Terminal Find (Escape)'
    Invoke-DevetButton $moved 'Move Terminal into Panel'
    Wait-DevetWindow $terminalTitle -Gone
    $null = Wait-DevetControl $main 'Terminal input'
    Wait-DevetControl $main 'Right terminal input' -Gone
    Write-Output 'Detached a split pane, checked independent search, and returned it to the main window.'

    Invoke-DevetButton $main 'New Terminal in New Window'
    $fresh = Wait-DevetWindow $terminalTitle
    $null = Wait-DevetControl $fresh 'Terminal editor input' -Focused
    $null = Wait-DevetControl $fresh 'Move Terminal into Panel'
    # A custom UIA root need not expose a NativeWindowHandle. Resolve the
    # top-level window by its exact title and the disposable process ID.
    if (![DevetWindowProbe]::RequestClose($terminalTitle, $child.Id)) {
        throw 'Could not target the independent terminal window for closing.'
    }
    Wait-DevetWindow $terminalTitle -Gone
    Invoke-DevetButton $main 'Split Terminal (Ctrl+Shift+5)'
    $left = Wait-DevetControl $main 'Terminal input'
    $right = Wait-DevetControl $main 'Right terminal input'
    if ($left.Current.BoundingRectangle.X -ge $right.Current.BoundingRectangle.X) {
        throw 'The main window did not lay out two separate terminal inputs after closing the auxiliary window.'
    }
    Write-Output 'Closed only the new window. The original window is still interactive and can split its terminal.'
    Invoke-DevetButton $main 'New Terminal in New Window'
    $last = Wait-DevetWindow $terminalTitle
    $null = Wait-DevetControl $last 'Terminal editor input'
    Invoke-DevetButton $last 'Split Terminal Editor'
    $null = Wait-DevetControl $last 'Side terminal editor input'
    Invoke-DevetButton $last 'Move Terminal into Panel'
    Wait-DevetControl $last 'Terminal editor input' -Gone
    $null = Wait-DevetControl $last 'Side terminal editor input'
    Invoke-DevetButton $last 'Open Terminal on Left'
    $null = Wait-DevetControl $last 'Terminal editor input'
    Invoke-DevetButton $last 'New Terminal in New Window'
    $other = Wait-DevetWindow $terminalTitle -Except $last
    Write-Output 'Checking input focus in the second simultaneous terminal window.'
    $null = Wait-DevetControl $other 'Terminal editor input' -Focused
    Invoke-DevetButton $other 'Find in Terminal Editor (Ctrl+F)'
    $null = Wait-DevetControl $other 'Find in terminal'
    Wait-DevetControl $last 'Close Terminal Find (Escape)' -Gone
    Wait-DevetControl $main 'Close Terminal Find (Escape)' -Gone
    Write-Output 'Verified independent search in two simultaneous terminal windows and side-only layout.'
    if (![DevetWindowProbe]::RequestClose($mainTitle, $child.Id) -or
        !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {
        throw 'Devet did not exit normally with an auxiliary window open.'
    }
    Write-Output 'Closing the main window also retired its live terminal windows.'
} finally {
    if (!$child.HasExited) {
        [void]$child.CloseMainWindow()
        if (!$child.WaitForExit(6000)) { $child.Kill($true); [void]$child.WaitForExit(5000) }
    }
    $child.Dispose()
    # Remove only the known fixture file and empty directories.
    Remove-Item -LiteralPath $file -Force
    foreach ($folder in @($pref.FullName, $dir.FullName)) {
        if (!(Get-ChildItem -LiteralPath $folder -Force)) { [System.IO.Directory]::Delete($folder) }
    }
}
