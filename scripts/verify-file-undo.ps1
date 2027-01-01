#requires -Version 7.0
param([ValidateSet('Default','Devet High Contrast Light')][string]$Theme='Default')
# Only act on the fixture process, in a new directory under Cargo's target.
function Wait-FileState([string]$path,[bool]$exists) {
    $deadline=[datetime]::UtcNow.AddSeconds(20)
    while ([IO.File]::Exists($path) -ne $exists) {
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {throw "Unexpected file state for $path"}
        Start-Sleep -Milliseconds 100
    }
    if ($exists -and [IO.File]::ReadAllBytes($path).Length -ne 0) {throw "Expected empty file $path"}
    if (!$exists -and (Test-Path -LiteralPath $path)) {throw "Unexpected replacement for $path"}
}
function Invoke-EditorCommand([string]$label) {
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $query=Wait-DevetControl $main 'Type to filter…'
    $value=$query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($label)
    $deadline=[datetime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 100
        if ([datetime]::UtcNow -gt $deadline) {throw "Command filter did not settle on $label"}
    } while ($value.Current.Value -cne $label)
    Invoke-DevetButton $main $label
}
function New-ExplorerFile([string]$path) {
    $leaf=[IO.Path]::GetFileName($path)
    Invoke-DevetButton $main 'File Actions'
    Invoke-DevetButton $main 'New File…'
    $null=Wait-DevetControl $main 'Create file'
    $field=Wait-DevetControl $main 'Type to filter…'
    $value=$field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($leaf)
    $deadline=[datetime]::UtcNow.AddSeconds(10)
    while ($value.Current.Value -cne $leaf){
        if ([datetime]::UtcNow -gt $deadline){throw "No filename for $leaf"}
        Start-Sleep -Milliseconds 100
    }
    Invoke-DevetButton $main 'Create file'
    Wait-FileState $path $true
    $null=Wait-DevetControl $main 'Close tab'
    $null=Wait-DevetControl $main "Browse siblings · $leaf"
    Write-Output "Created $path"
}
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='file-undo-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
if ($Theme -ne 'Default') {
    $config=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
    [IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'),(@{'workbench.colorTheme'=$Theme}|ConvertTo-Json))
}
$treePath=Join-Path $dir.FullName 'created.txt'
$editorPath=Join-Path $dir.FullName 'editor.txt'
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
    New-ExplorerFile $treePath
    foreach ($approve in @($false,$true)) {
        Invoke-DevetButton $main 'File Actions'
        Invoke-DevetButton $main 'Undo File Operation'
        $null=Wait-DevetControl $main 'Cancel'
        if ($approve) { Invoke-DevetButton $main 'Undo File Operation' }
        else { Invoke-DevetButton $main 'Cancel' }
        Wait-DevetControl $main 'Cancel' -Gone
        Wait-FileState $treePath (!$approve)
        Write-Output "Undo confirmed = $approve"
    }
    Wait-DevetControl $main 'Close tab' -Gone
    Invoke-DevetButton $main 'File Actions'
    Invoke-DevetButton $main 'Redo File Operation'
    Wait-FileState $treePath $true
    $null=Wait-DevetControl $main 'created.txt'
    Write-Output 'Verified Explorer undo cancellation, approval and redo.'
    # A second operation must leave the first file alone in both directions.
    New-ExplorerFile $editorPath
    foreach ($approve in $false,$true) {
        Invoke-EditorCommand 'Undo'
        $null=Wait-DevetControl $main 'Undo File Operation'
        $null=Wait-DevetControl $main 'Cancel'
        Wait-FileState $editorPath $true
        Wait-FileState $treePath $true
        Invoke-DevetButton $main $(if ($approve) {'Undo File Operation'} else {'Cancel'})
        Wait-DevetControl $main 'Cancel' -Gone
        Wait-FileState $editorPath (!$approve)
        Wait-FileState $treePath $true
        if ($approve) {Wait-DevetControl $main 'Browse siblings · editor.txt' -Gone}
        else {$null=Wait-DevetControl $main 'Browse siblings · editor.txt'}
    }
    Invoke-EditorCommand 'Explorer: Redo File Operation'
    Wait-FileState $editorPath $true
    $null=Wait-DevetControl $main 'editor.txt'
    Wait-FileState $treePath $true
    Write-Output "Verified editor Undo cancellation, approval and explicit Explorer redo ($Theme)."
    $child.Refresh()
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw "Unexpected exit"}
    Wait-FileState $treePath $true
    Wait-FileState $editorPath $true
    Write-Output 'Verified both empty files and normal exit.'
}finally{
    if (!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    if (!$child.HasExited){$child.Kill($true);[void]$child.WaitForExit(5000)}
    $child.Dispose()
}
