#requires -Version 7.0
# Exercise a real local install, then manage it in a private desktop profile.
$ErrorActionPreference='Stop'
if (!$IsWindows){ throw 'This accessibility check requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if ($LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$exe=Join-Path $target 'debug/devet.exe'
$testRoot=(New-Item -ItemType Directory -Path (Join-Path $target ('extension-uia-'+[guid]::NewGuid().ToString('N')))).FullName
$profileRoot=Join-Path $testRoot 'managed'
$workspace=(New-Item -ItemType Directory -Path (Join-Path $testRoot 'Demo Extensions')).FullName
$package=(New-Item -ItemType Directory -Path (Join-Path $testRoot 'source/extension') -Force).FullName
$vsix=Join-Path $testRoot 'Demo Theme.vsix'
$settings=Join-Path $workspace '.vscode/settings.json'
[IO.File]::WriteAllText((Join-Path $workspace 'notes.txt'),'Open the local extension')
[IO.File]::WriteAllText((Join-Path $package 'package.json'),@'
{
    "publisher":"DevetTests", "name":"water", "version":"1.0.0",
    "displayName":"Riverbank Tools", "description":"Local theme fixture",
    "contributes":{"themes":[{"id":"water.blue","label":"Riverbank Light","uiTheme":"vs","path":"theme.json"}],
        "iconThemes":[{"id":"water.files","label":"Riverbank Files","path":"icons.json"}]}
}
'@)
[IO.File]::WriteAllText((Join-Path $package 'theme.json'),'{"colors":{"editor.background":"#f8fcff","panel.background":"#ddeaf7"}}')
[IO.File]::WriteAllText((Join-Path $package 'icons.json'),'{"iconDefinitions":{"river":{"iconPath":"river.svg"}},"file":"river","folder":"river"}')
[IO.File]::WriteAllText((Join-Path $package 'river.svg'),'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M2 1h8l4 4v10H2Z" fill="#0971f4"/></svg>')
[IO.Compression.ZipFile]::CreateFromDirectory((Join-Path $testRoot 'source'),$vsix)
& $exe --extensions-dir $profileRoot --install-extension $vsix
if ($LASTEXITCODE -ne 0){throw 'CLI installation failed'}
function Read-LocalExtensions{
    $data=& $exe --extensions-dir $profileRoot --list-extensions --json
    if ($LASTEXITCODE -ne 0){throw 'Profile listing failed'}
    $data | ConvertFrom-Json
}
function Open-FileIconPicker{
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $field=Wait-DevetControl $main 'Type to filter…'
    $name='Preferences: File Icon Theme'
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($name)
    Invoke-DevetButton $main $name
    $null=Wait-DevetControl $main 'Preview file icon theme…'
}
function Open-ExtensionList{
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $field=Wait-DevetControl $main 'Type to filter…'
    $name='Extensions: Show Installed Extensions'
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($name)
    Invoke-DevetButton $main $name
    Wait-ExtensionList
}
function Wait-ExtensionList{
    $null=Wait-DevetControl $main 'Filter by name, ID, @enabled or @disabled…'
}
function Open-ExtensionDetails{
    Invoke-DevetButton $main 'Riverbank Tools'
    $null=Wait-DevetControl $main 'Filter extension actions and themes…'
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
    $main=Wait-DevetWindow 'Demo Extensions — Devet'
    Open-ExtensionList
    Open-ExtensionDetails
    Invoke-DevetButton $main 'Use Color Theme…'
    $null=Wait-DevetControl $main 'Preview color theme…'
    if(Test-Path -LiteralPath $settings){throw 'Preview wrote settings'}
    # Invalidate an open preview through an independent CLI process. The
    # desktop watcher must retire stale choices without saving the preview.
    & $exe --extensions-dir $profileRoot --disable-extension devettests.water
    if ($LASTEXITCODE -ne 0){throw 'CLI disable failed'}
    Wait-DevetControl $main 'Preview color theme…' -Gone
    if(Test-Path -LiteralPath $settings){throw 'Remote disable committed a stale preview'}
    & $exe --extensions-dir $profileRoot --enable-extension devettests.water
    if ($LASTEXITCODE -ne 0){throw 'CLI enable failed'}
    Write-Output 'Remote disable cancelled the preview without changing workspace preferences.'
    Open-ExtensionList
    Open-ExtensionDetails
    Invoke-DevetButton $main 'Use Color Theme…'
    $null=Wait-DevetControl $main 'Preview color theme…'
    Invoke-DevetButton $main 'Riverbank Light'
    Wait-DevetControl $main 'Preview color theme…' -Gone
    if ((Get-Content -Raw -LiteralPath $settings | ConvertFrom-Json).'workbench.colorTheme' -cne 'water.blue'){throw 'Theme ID mismatch'}
    Write-Output 'Selected a managed theme and persisted its stable ID.'
    $items=@(Read-LocalExtensions)
    if($items.Count -ne 1 -or $items[0].iconThemes[0] -cne 'water.files'){throw 'Missing icon theme in CLI listing'}
    Open-ExtensionList
    Open-ExtensionDetails
    Invoke-DevetButton $main 'Use File Icon Theme…'
    $null=Wait-DevetControl $main 'Preview file icon theme…'
    if((Get-Content -Raw -LiteralPath $settings | ConvertFrom-Json).PSObject.Properties['workbench.iconTheme']){throw 'Icon preview wrote settings'}
    Invoke-DevetButton $main 'Riverbank Files'
    Wait-DevetControl $main 'Preview file icon theme…' -Gone
    if((Get-Content -Raw -LiteralPath $settings | ConvertFrom-Json).'workbench.iconTheme' -cne 'water.files'){throw 'Icon extension selection failed'}
    Open-FileIconPicker
    Invoke-DevetButton $main 'None'
    Wait-DevetControl $main 'Preview file icon theme…' -Gone
    $prefs=Get-Content -Raw -LiteralPath $settings | ConvertFrom-Json
    if(!$prefs.PSObject.Properties['workbench.iconTheme'] -or $null -ne $prefs.'workbench.iconTheme'){throw 'None did not write null'}
    Open-FileIconPicker
    Invoke-DevetButton $main 'Riverbank Files'
    Wait-DevetControl $main 'Preview file icon theme…' -Gone
    Write-Output 'Verified file icon selection, explicit null and reselection from the command palette.'
    Open-ExtensionList
    foreach($action in @('Disable','Enable')){
        Open-ExtensionDetails
        Invoke-DevetButton $main $action
        Wait-ExtensionList
        $items=@(Read-LocalExtensions)
        if ($items.Count -ne 1 -or $items[0].enabled -ne ($action -eq 'Enable')){throw "Unexpected profile after $action"}
        Write-Output "Verified $action from a second process."
    }
    Open-ExtensionDetails
    Invoke-DevetButton $main 'Uninstall…'
    Invoke-DevetButton $main 'Cancel'
    $null=Wait-DevetControl $main 'Filter extension actions and themes…'
    if (@(Read-LocalExtensions).Count -ne 1){throw 'Cancel removed an extension'}
    Invoke-DevetButton $main 'Uninstall…'
    Invoke-DevetButton $main 'Uninstall'
    Wait-ExtensionList
    if (@(Read-LocalExtensions).Count -ne 0){throw 'Uninstall did not remove the registration'}
    if (!(Test-Path -LiteralPath $vsix)){throw 'Original VSIX is missing'}
    if ((Get-Content -Raw -LiteralPath $settings | ConvertFrom-Json).'workbench.colorTheme' -cne 'water.blue'){throw 'Uninstall changed workspace preferences'}
    if ((Get-Content -Raw -LiteralPath $settings | ConvertFrom-Json).'workbench.iconTheme' -cne 'water.files'){throw 'Uninstall changed icon preferences'}
    Write-Output 'Verified cancel, confirmed removal, original archive and workspace preferences.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0){throw 'Unexpected exit'}
}finally{
    if(!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    $child.Dispose()
}
