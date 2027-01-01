#requires -Version 7.0
# Run against the local RSCode product icon fixture. Only the temporary
# package, isolated profile and sample workspace under this target are changed.
param([Parameter(Mandatory)][string]$Fixture)
$ErrorActionPreference='Stop'
if(!$IsWindows){throw 'Windows required for native UI Automation.'}
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if ($LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$exe=Join-Path $target 'debug/devet.exe'
$testRoot=(New-Item -ItemType Directory -Path (Join-Path $target ('products-uia-'+[guid]::NewGuid().ToString('N')))).FullName
$profileRoot=Join-Path $testRoot 'managed'
$workspace=(New-Item -ItemType Directory -Path (Join-Path $testRoot 'Product Theme Test')).FullName
# Use an isolated nested worktree so editing the workspace settings does
# not change its count. Never inherit a redirected Git directory.
$repo=(New-Item -ItemType Directory -Path (Join-Path $workspace 'badge-project')).FullName
$init=[Diagnostics.ProcessStartInfo]::new('git')
$init.UseShellExecute=$false
$init.CreateNoWindow=$true
$init.WorkingDirectory=$repo
foreach($key in @($init.Environment.Keys)){if($key -like 'GIT_*'){[void]$init.Environment.Remove($key)}}
foreach($arg in 'init','--quiet','--template='){ $init.ArgumentList.Add($arg) }
$git=[Diagnostics.Process]::Start($init)
try{
    if(!$git.WaitForExit(10000) -or $git.ExitCode -ne 0){throw 'Cannot initialize badge worktree'}
}finally{$git.Dispose()}
[IO.File]::WriteAllText((Join-Path $repo 'first.rs'),'fn first() {}')
$package=(New-Item -ItemType Directory -Path (Join-Path $testRoot 'source/extension') -Force).FullName
foreach($file in 'package.json','theme.json','codicon.woff2'){
    Copy-Item -LiteralPath (Join-Path $Fixture $file) -Destination $package
}
$vsix=Join-Path $testRoot 'Product Icons.vsix'
[IO.Compression.ZipFile]::CreateFromDirectory((Join-Path $testRoot 'source'),$vsix)
$settings=Join-Path $workspace '.vscode/settings.json'
$null=New-Item -ItemType Directory -Path (Split-Path $settings)
$source='{"workbench.iconTheme": null, "workbench.colorTheme":"Devet Light"}'
[IO.File]::WriteAllText($settings,$source)
[IO.File]::WriteAllText((Join-Path $workspace 'readme.md'),'Use the same buttons before and after applying a theme.')
function Invoke-ProductCommand{
    & $exe --extensions-dir $profileRoot @args
    if ($LASTEXITCODE -ne 0){throw "CLI failed $args"}
}
$manifest=Invoke-ProductCommand --inspect-extension $vsix --json|ConvertFrom-Json
if($manifest.id -cne 'port.product-icons' -or $manifest.product_icon_themes[0] -cne 'fixture-icons'){throw 'Unexpected product theme manifest'}
Invoke-ProductCommand --install-extension $vsix
$list=Invoke-ProductCommand --list-extensions --json|ConvertFrom-Json
if($list.productIconThemes[0] -cne 'fixture-icons' -or !$list.enabled){throw 'Failed to register product theme'}
function Open-Products{
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $field=Wait-DevetControl $main 'Type to filter…'
    $name='Preferences: Product Icon Theme'
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($name)
    Invoke-DevetButton $main $name
    $null=Wait-DevetControl $main 'Preview product icon theme…'
}
function Open-ProductDetails{
    Invoke-DevetButton $main 'Extensions (Ctrl+Shift+X)'
    $null=Wait-DevetControl $main 'Filter by name, ID, @enabled or @disabled…'
    Invoke-DevetButton $main 'Product Icons Fixture'
    $null=Wait-DevetControl $main 'Filter extension actions and themes…'
}
function Choose-Product([string]$Label, [string]$Id){
    Invoke-DevetButton $main $Label
    Wait-DevetControl $main 'Preview product icon theme…' -Gone
    $prefs=Get-Content -LiteralPath $settings -Raw | ConvertFrom-Json
    if($prefs.'workbench.productIconTheme' -cne $Id -or $prefs.'workbench.colorTheme' -cne 'Devet Light' -or
        !$prefs.PSObject.Properties['workbench.iconTheme'] -or $null -ne $prefs.'workbench.iconTheme'){
        throw "Unexpected settings after selecting $Label"
    }
    Write-Output "Committed $Label and preserved independent file and color settings."
}
$start=[Diagnostics.ProcessStartInfo]::new($exe)
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$workspace
$start.ArgumentList.Add('--extensions-dir')
$start.ArgumentList.Add($profileRoot)
$start.ArgumentList.Add($workspace)
$start.Environment['DEVET_SESSION']='off'
$start.Environment['DEVET_EXTENSIONS']=Join-Path $testRoot 'external'
$child=[Diagnostics.Process]::Start($start)
try{
    $processFilter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow 'Product Theme Test — Devet'
    $null=Wait-DevetControl $main '1 pending change'
    [IO.File]::WriteAllText((Join-Path $repo 'second.rs'),'fn second() {}')
    $null=Wait-DevetControl $main '2 pending changes'
    Write-Output 'Verified the Source Control activity badge on an external file change.'
    Open-ProductDetails
    Invoke-DevetButton $main 'Use Product Icon Theme…'
    $null=Wait-DevetControl $main 'Preview product icon theme…'
    if([IO.File]::ReadAllText($settings) -cne $source){throw 'Preview saved prematurely'}
    Choose-Product 'Fixture Icons' 'fixture-icons'
    Open-Products
    Choose-Product 'Default' 'Default'
    Open-Products
    Choose-Product 'Fixture Icons' 'fixture-icons'
    Invoke-DevetButton $main 'Source Control (Ctrl+Shift+G)'
    Invoke-DevetButton $main 'Refresh Source Control'
    $null=Wait-DevetControl $main 'Branches and Tags'
    Invoke-DevetButton $main 'Run and Debug (Ctrl+Shift+D)'
    $null=Wait-DevetControl $main 'Select Launch Profile'
    $null=Wait-DevetControl $main 'Choose Executable'
    Invoke-DevetButton $main 'Testing'
    $null=Wait-DevetControl $main 'Refresh Tests'
    Write-Output 'Verified themed Source Control, Run and Debug and Testing controls.'
    Invoke-DevetButton $main 'Terminal (Ctrl+`)'
    $null=Wait-DevetControl $main 'Terminal input'
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $field=Wait-DevetControl $main 'Type to filter…'
    $name='Terminal: Change Icon'
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($name)
    Invoke-DevetButton $main $name
    $null=Wait-DevetControl $main 'Change terminal icon   ·   Type to filter'
    $field=Wait-DevetControl $main 'Type to filter…'
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('explorer-view-icon')
    Invoke-DevetButton $main 'explorer-view-icon'
    Wait-DevetControl $main 'Change terminal icon   ·   Type to filter' -Gone
    $null=Wait-DevetControl $main 'Terminal input'
    Write-Output 'Selected an extension glyph on a live terminal tab.'
    Open-Products
    Invoke-ProductCommand --disable-extension port.product-icons
    Wait-DevetControl $main 'Preview product icon theme…' -Gone
    Invoke-ProductCommand --enable-extension port.product-icons
    Open-ProductDetails
    Invoke-DevetButton $main 'Uninstall…'
    Invoke-DevetButton $main 'Uninstall'
    $null=Wait-DevetControl $main 'Filter by name, ID, @enabled or @disabled…'
    if(@(Invoke-ProductCommand --list-extensions --json|ConvertFrom-Json).Count -ne 0){throw 'Extension still registered'}
    if((Get-Content -Raw -LiteralPath $settings |ConvertFrom-Json).'workbench.productIconTheme' -cne 'fixture-icons'){throw 'Uninstall changed product preferences'}
    Write-Output 'Verified CLI invalidation, activity bar actions, uninstall and preserved preference.'
    if(!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0){throw 'Unexpected exit'}
}finally{
    if(!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    $child.Dispose()
}
