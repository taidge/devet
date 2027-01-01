#requires -Version 7.0
# Run from the workspace root after cargo build -p devet. Only the fixture
# process receives UIA actions. Keep the two source files for inspection.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='compare-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
$path=Join-Path $dir.FullName 'demo.txt'
[IO.File]::WriteAllText($path,'left side')
$other=Join-Path $dir.FullName 'after.txt'
[IO.File]::WriteAllText($other,'right side')
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
$child=[Diagnostics.Process]::Start($start)
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$name — Devet"
    $opened=0
    $closeTabs=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,'Close tab')
    foreach ($pair in @(@('demo.txt','Select for Compare'),@('after.txt','Compare with Selected'))){
        $file=$pair[0]
        $null=Wait-DevetControl $main $file
        $byName=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,$file)
        $ok=$false
        foreach ($row in $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$byName)){
            $pattern=$null
            if ($row.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)) {
                $pattern.Invoke()
            } elseif ($row.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern,[ref]$pattern)) {
                $pattern.Toggle()
            } else {continue}
            $ok=$true
            break
        }
        if (!$ok) {throw "Cannot open $file"}
        $deadline=[DateTime]::UtcNow.AddSeconds(20)
        $opened++
        while ($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$closeTabs).Count -lt $opened) {
            if ([DateTime]::UtcNow -gt $deadline){throw "Missing $file in $($main.Current.Name)"}
            Start-Sleep -Milliseconds 100
        }
        Write-Output "Opened $file"
        Invoke-DevetButton $main 'File Actions'
        Invoke-DevetButton $main $pair[1]
        Wait-DevetControl $main $pair[1] -Gone
    }
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    do {
        $lines=$main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
            ForEach-Object { $_.Current.Name } | Where-Object {$_ -match '\+right side$|-left side$'}
        if ($lines.Count -ge 2) {break}
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    Write-Output $lines
    if (!($lines -match '\+right side$') -or !($lines -match '-left side$')){throw 'Diff did not contain both sides.'}
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(12000) -or $child.ExitCode -ne 0) {throw "Unexpected exit"}
}finally{
    if (!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    $child.Dispose()
    if ([IO.File]::ReadAllText($path) -ne 'left side' -or [IO.File]::ReadAllText($other) -ne 'right side'){throw 'Preview wrote to disk'}
}
