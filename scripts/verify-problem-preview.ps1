#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
$ErrorActionPreference='Stop'
if (!$IsWindows) {throw 'Requires Windows UI Automation'}
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata=cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) {throw 'Cannot resolve workspace'}
$target=($metadata|ConvertFrom-Json).target_directory
$dir=New-Item -ItemType Directory -Path (Join-Path $target ('problem-preview-uia-'+[guid]::NewGuid().ToString('N')))
$src=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')
$config=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
if ($Theme -ne 'Default') {
    [IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'),(@{'workbench.colorTheme'=$Theme}|ConvertTo-Json))
}
foreach ($file in 'main.rs','alpha.rs','beta.rs') {
    [IO.File]::WriteAllText((Join-Path $src.FullName $file),"fn main() {`n    before_zone();`n    after_zone();`n}`n")
}
$events=Join-Path $dir.FullName 'events.jsonl'
$server=Join-Path $PSScriptRoot 'workspace-diagnostics-peer.py'
$python=(python -c 'import sys; print(sys.executable)')
if ($LASTEXITCODE -ne 0) {throw 'Python 3 is required for the local LSP peer'}
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
$start.Environment['RUST_BACKTRACE']='0'
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$start.Environment['DEVET_LSP_RUST']=ConvertTo-Json -Compress -InputObject @($python,'-I','-B',$server)
$child=[Diagnostics.Process]::Start($start)
$diagnostic = $child.StandardError.ReadToEndAsync()
$outputText = $child.StandardOutput.ReadToEndAsync()
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$($dir.Name) — Devet"
    Invoke-DevetButton $main 'Problems (Ctrl+Shift+M)'
    $null=Wait-DevetControl $main 'View Problem in Editor'
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $opened=@($requests | Where-Object method -eq 'textDocument/didOpen')
    if ($opened.Count -ne 1 -or $opened[0].params.textDocument.uri -notlike '*/src/main.rs') {
        throw 'Expected only main.rs to have been opened by the client'
    }
    Invoke-DevetButton $main 'View Problem in Editor'
    $peek=Wait-DevetControl $main 'Problem Preview'
    $null=Wait-DevetControl $peek 'Missing value'
    $null=Wait-DevetControl $peek 'Go to Related Location · src/main.rs:1:2'
    # Two adjacent source lines must move apart by exactly the visible zone
    # height. Relative differences also work at non-integral display scales.
    $first=(Wait-DevetControl $main 'before_zone').Current.BoundingRectangle
    $next=(Wait-DevetControl $main 'after_zone').Current.BoundingRectangle
    $slot=$peek.Current.BoundingRectangle
    $expandedGap=$next.Top-$first.Top
    if ($first.Top -ge $slot.Top -or $next.Top -lt ($slot.Bottom-2) -or $expandedGap -le $slot.Height) {
        throw "Source lines overlap the problem preview ($first, $slot, $next)"
    }
    Write-Output 'Verified workspace pull for an unopened document and related location.'
    Invoke-DevetButton $peek 'Next Problem'
    Wait-DevetControl $main 'Go to Related Location · src/main.rs:1:2' -Gone
    $peek=Wait-DevetControl $main 'Problem Preview'
    $null=Wait-DevetControl $peek 'Unreachable code'
    $null=Wait-DevetControl $peek 'Warning · 2 of 2'
    Invoke-DevetButton $peek 'Previous Problem'
    $null=Wait-DevetControl $main 'Go to Related Location · src/main.rs:1:2'
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    do {
        $prior=Select-String -LiteralPath $events -SimpleMatch '"value": "ws1"'
        if ($prior) {break}
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    if (!$prior) {throw 'Workspace previousResultIds missing after navigation'}
    Invoke-DevetButton $main 'Go to Related Location · src/main.rs:1:2'
    Wait-DevetControl $main 'Problem Preview' -Gone
    Write-Output 'Verified navigation across files and previous result IDs.'
    Invoke-DevetButton $main 'View Problem in Editor'
    $null=Wait-DevetControl $main 'Close Problem Preview'
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'clear'),'yes')
    Invoke-DevetButton $main 'Refresh diagnostics'
    $null=Wait-DevetControl $main 'This problem is out of date.'
    $peek=Wait-DevetControl $main 'Problem Preview'
    foreach ($label in 'Quick Fix','Go to Related Location · src/main.rs:1:2') {
        $disabled=Wait-DevetControl $peek $label
        if ($disabled.Current.IsEnabled) {throw "Stale marker still allows $label"}
    }
    $null=Wait-DevetControl $main 'No problems reported.'
    Invoke-DevetButton $main 'Close Problem Preview'
    Wait-DevetControl $main 'Problem Preview' -Gone
    $first=(Wait-DevetControl $main 'before_zone').Current.BoundingRectangle
    $next=(Wait-DevetControl $main 'after_zone').Current.BoundingRectangle
    $normalGap=$next.Top-$first.Top
    if ($normalGap -le 0 -or [Math]::Abs($expandedGap-$normalGap-$slot.Height) -gt 2) {
        throw "Closing preview left a gap ($expandedGap, $normalGap, $slot)"
    }
    Write-Output "Verified source line spacing ($expandedGap px open, $normalGap px closed)."
    Write-Output 'Verified workspace clearing, stale message protection and close.'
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
