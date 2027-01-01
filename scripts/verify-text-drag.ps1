#requires -Version 7.0
# Only post pointer events to our own test HWND. The system cursor stays put.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
. (Join-Path $PSScriptRoot 'pointer-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='text-drag-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
$path=Join-Path $dir.FullName 'source.txt'


$initial="abcdefghijklmnopqrst`r`nkeep`n"
[IO.File]::WriteAllText($path,$initial)
$config=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
[IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'),'{"editor.wordWrap":"wordWrapColumn","editor.wordWrapColumn":10,"editor.wordWrapIndicator":true}')
function Wait-DocumentText([string] $expected) {
    $limit=[DateTime]::UtcNow.AddSeconds(15)
    do {
        $actual=[IO.File]::ReadAllText($path)
        if ($actual -ceq $expected) {return}
        Start-Sleep -Milliseconds 150
    }while([DateTime]::UtcNow -lt $limit)
    throw "Unexpected file after save [$actual]. Expected [$expected]"
}
function Invoke-EditorCommand([string]$label){
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $query=Wait-DevetControl $main 'Type to filter…'
    $query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($label)
    Invoke-DevetButton $main $label
}
function Send-EditorDrag([int]$x1,[int]$y1,[int]$x2,[int]$y2){
    foreach($event in @(
        @($x1,$y1,0x200,0),@($x1,$y1,0x201,1),
        @(($x1+7),$y1,0x200,1),@($x2,$y2,0x200,1),@($x2,$y2,0x202,0)
    )){
        [DevetTestPointer]::Send($hwnd,$child.Id,$event[0],$event[1],$event[2],$event[3])
        Start-Sleep -Milliseconds 85
    }
}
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

    $file='source.txt'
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

    $hwnd=$main.Current.NativeWindowHandle
    $first=(Wait-DevetControl $main 'abcdefghij').Current.BoundingRectangle
    $second=(Wait-DevetControl $main 'klmnopqrst').Current.BoundingRectangle
    $mark=(Wait-DevetControl $main '↩').Current.BoundingRectangle
    if($first.Top -ge $second.Top -or $mark.Left -le $first.Left){throw 'Unexpected soft-wrap geometry'}
    $cell=($mark.Left-$first.Left)/10
    $y1=[int]($first.Top+$first.Height/2)
    $y2=[int]($second.Top+$second.Height/2)
    Write-Output "Rows $first and $second, wrap marker $mark"
    Send-EditorDrag ($first.Left+1) $y1 ($first.Left+4*$cell+1) $y1
    Start-Sleep -Milliseconds 600
    Send-EditorDrag ($first.Left+2*$cell+1) $y1 ($second.Left+6*$cell+1) $y2
    $null=Wait-DevetControl $main 'efghijklmn'
    if([IO.File]::ReadAllText($path) -cne $initial){throw 'Drag saved without an explicit command'}
    Invoke-DevetButton $main 'Save (Ctrl+S)'
    Wait-DocumentText "efghijklmnopabcdqrst`r`nkeep`n"
    Write-Output 'Moved across visual rows without writing soft breaks or normalizing CRLF/LF.'
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'abcdefghij'
    Invoke-DevetButton $main 'Save (Ctrl+S)'
    Wait-DocumentText $initial
    Write-Output "One Undo restored the original source in $path"
    [IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'),'{"editor.wordWrap":"off","[plaintext]":{"editor.wordWrap":"bounded","editor.wordWrapColumn":8,"editor.wordWrapIndicator":true}}')
    $null=Wait-DevetControl $main 'abcdefgh'
    $null=Wait-DevetControl $main 'ijklmnop'
    Invoke-EditorCommand 'View: Toggle Word Wrap'
    $null=Wait-DevetControl $main 'abcdefghijklmnopqrst'
    Wait-DevetControl $main '↩' -Gone
    Invoke-EditorCommand 'View: Toggle Word Wrap'
    $null=Wait-DevetControl $main 'abcdefgh'
    $null=Wait-DevetControl $main '↩'
    Wait-DocumentText $initial
    Write-Output 'A live language override switched to 8 columns. Toggling twice returned to the configured width.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0){throw 'Unexpected exit'}
}finally{
    if (!$child.HasExited) {
        [void]$child.CloseMainWindow()
        if (!$child.WaitForExit(6000)) { $child.Kill($true); [void]$child.WaitForExit(5000) }
    }
    $child.Dispose()
}
