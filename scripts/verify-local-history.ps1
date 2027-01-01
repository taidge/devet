#requires -Version 7.0
# Launch twice with isolated app state. No shell keystrokes or global mouse input.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$base=New-Item -ItemType Directory -Path (Join-Path $target ('timeline-'+[guid]::NewGuid().ToString("N")))
$dir=New-Item -ItemType Directory -Path (Join-Path $base.FullName 'sample')
$state=New-Item -ItemType Directory -Path (Join-Path $base.FullName 'state')
$path=Join-Path $dir.FullName 'README.md'
$renamed=Join-Path $dir.FullName 'earlier.md'
[IO.File]::WriteAllText($path,'first snapshot')
function Wait-LocalVersion($window,[string]$label) {
    $end=[datetime]::UtcNow.AddSeconds(20)
    do {
        if ($child.HasExited) {throw 'Devet exited unexpectedly'}
        $prefix="$label · "
        $nodes=$window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
        foreach ($node in $nodes) {
            try {
                if (([string]$node.Current.Name).StartsWith($prefix)) {return $node}
            }catch [System.Windows.Automation.ElementNotAvailableException]{continue}
        }
        Start-Sleep -Milliseconds 180
    }while([datetime]::UtcNow -lt $end)
    $nodes | ForEach-Object {$_.Current.Name} | Where-Object {$_} | Select-Object -Last 38 | Out-Host
    throw "Missing timeline row $label"
}
foreach($pass in 1..2){
    $start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
    $start.UseShellExecute=$false
    $start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
    $start.WorkingDirectory=$dir.FullName
    $start.ArgumentList.Add($dir.FullName)
    $start.Environment['LOCALAPPDATA']=$state.FullName
    [void]$start.Environment.Remove('DEVET_SESSION')
    $child=[Diagnostics.Process]::Start($start)
    try {
        $processFilter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
        $main=Wait-DevetWindow 'sample — Devet'
        $null=Wait-DevetControl $main 'Close tab'
        Invoke-DevetButton $main 'Expand Timeline'
        if ($pass -eq 1){
            Invoke-DevetButton $main 'Create Local History Entry'
            $field=Wait-DevetControl $main 'Local history entry name'
            $value=$field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            $value.SetValue('Checkpoint')
            $end=[datetime]::UtcNow.AddSeconds(15)
            while ($value.Current.Value -ne 'Checkpoint'){
                if([datetime]::UtcNow -gt $end){throw 'Name input was lost'}
                Start-Sleep -Milliseconds 100
            }
            Invoke-DevetButton $main 'Create Entry'
            $null=Wait-LocalVersion $main 'Checkpoint'
            [IO.File]::Move($path,$renamed)
            $null=Wait-DevetControl $main 'earlier.md'
            Wait-DevetControl $main 'README.md' -Gone
            $null=Wait-LocalVersion $main 'Checkpoint'
            Write-Output 'Timeline followed the externally renamed file'
        }else{
            $version=Wait-LocalVersion $main 'Checkpoint'
            $version.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
            Invoke-DevetButton $main 'Restore…'
            $null=Wait-DevetControl $main 'Restore Version'
            if ([IO.File]::ReadAllText($renamed) -ne 'later disk contents'){throw 'File changed before approval'}
            Invoke-DevetButton $main 'Restore Version'
            $null=Wait-LocalVersion $main 'Before Restore'
            if ([IO.File]::ReadAllText($renamed) -ne 'first snapshot'){throw 'Restoration failed'}
            Write-Output "Restored version after restart and verified recovery copy in $($base.FullName)"
        }
        if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected exit'}
    }finally{
        if (!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
        $child.Dispose()
    }
    if ($pass -eq 1){[IO.File]::WriteAllText($renamed,'later disk contents')}
}
# Validate both on-disk recovery bytes and the resources referenced after restart.
$catalog=Get-ChildItem -LiteralPath (Join-Path $state.FullName 'Devet/sessions/history') -Filter 'entries.json' -Recurse
if ($catalog.Count -ne 1) { throw 'Expected a single test workspace history' }
$rows=(Get-Content -LiteralPath $catalog.FullName -Raw | ConvertFrom-Json).rows
$expected=@{
    'File Restored'='first snapshot'
    'Before Restore'='later disk contents'
    'File Renamed · README.md'='first snapshot'
    'Checkpoint'='first snapshot'
}
if ($rows.Count -ne $expected.Count) { throw 'Unexpected number of versions' }
foreach ($row in $rows) {
    $entry=$row.entry
    if ($entry.path -ne $renamed -or $entry.id -notmatch '^[a-f0-9-]{36}$' -or !$expected.ContainsKey($entry.source)) {throw 'Unexpected resource or source'}
    $copyPath=Join-Path $catalog.DirectoryName "$($entry.id).txt"
    if ([IO.File]::ReadAllText($copyPath) -cne $expected[$entry.source]) {throw "Unexpected bytes for $($entry.source)"}
    $expected.Remove($entry.source)
}
Write-Output 'All four archived versions match their expected contents'
