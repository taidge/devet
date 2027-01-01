#requires -Version 7.0
# Only post pointer events to our own test HWND. The system cursor stays put.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
. (Join-Path $PSScriptRoot 'pointer-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='file-drag-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
$path=Join-Path $dir.FullName 'source.txt'

[IO.File]::WriteAllText($path,'sample')
$folder=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'destination')
$dest=Join-Path $folder.FullName 'source.txt'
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

    Start-Sleep -Milliseconds 1400
    $tree=Wait-DevetControl $main 'Explorer files'
    $file=(Wait-DevetControl $tree 'source.txt').Current.BoundingRectangle
    $to=(Wait-DevetControl $tree 'destination').Current.BoundingRectangle
    if ($file.IsEmpty -or $to.IsEmpty) {throw 'No Explorer row bounds'}
    $x=[int]($file.Left+($file.Width/2))
    $fromY=[int]($file.Top+($file.Height/2))
    $toY=[int]($to.Top+($to.Height/2))
    Write-Output "Moving source row $file into folder row $to"
    $hwnd=$main.Current.NativeWindowHandle
    foreach($event in @(@($fromY,0x200,0),@($fromY,0x201,1),@(($fromY-8),0x200,1),@($toY,0x200,1),@($toY,0x202,0))){
        [DevetTestPointer]::Send($hwnd,$child.Id,$x,$event[0],$event[1],$event[2])

    }
    try {
        $null=Wait-DevetControl $main 'Move Files'
    }catch{
        $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
            ForEach-Object { $_.Current.Name } | Where-Object {$_} | Select-Object -Last 20 | Out-Host
        throw
    }
    if ([IO.File]::Exists($dest) -or ![IO.File]::Exists($path)) {throw 'Changed before approval'}
    Invoke-DevetButton $main 'Move Files'
    $limit=[datetime]::UtcNow.AddSeconds(20)
    while (![IO.File]::Exists($dest) -and [datetime]::UtcNow -lt $limit) {Start-Sleep -Milliseconds 100}
    if ([IO.File]::Exists($path) -or [IO.File]::ReadAllText($dest) -ne 'sample') {throw 'Failed to move'}
    Wait-DevetControl $main 'Close tab' -Gone
    Write-Output "Confirmed drag $dest"
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(12000) -or $child.ExitCode -ne 0) {throw "Unexpected exit"}
}finally{
    if (!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    $child.Dispose()
}
