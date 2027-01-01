#requires -Version 7.0
param([switch]$Large,[switch]$Themes,[string]$ThemeExtension)
# Watch only the test process and mutate only its generated fixture.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='syntax-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
$path=Join-Path $dir.FullName 'source.rs'

$comment="/* open`r`nshadow_call(31415)`r`n*/`r`nfn visible_fn() {}`r`n"
$code="// open`r`nshadow_call(31415)`r`n//`r`nfn visible_fn() {}`r`n"
if($Large){
    $suffix="fn sample(i: u64) -> u64 { i + 314 }`r`n" * 25000
    $comment+=$suffix
    $code+=$suffix
}
[IO.File]::WriteAllText($path,$comment)
$themePairs=[ordered]@{}
if($ThemeExtension){
    $Themes=$true
    $ThemeExtension=(Resolve-Path -LiteralPath $ThemeExtension).Path
    $manifest=Get-Content -LiteralPath (Join-Path $ThemeExtension 'package.json') -Raw | ConvertFrom-Json
    foreach($entry in $manifest.contributes.themes){
        $label=$entry.label ?? [IO.Path]::GetFileName($entry.path)
        $themePairs[$label]=$entry.id ?? $label
    }
    if(!$themePairs.Count){throw 'No themes in test extension'}
}
if($Themes){
    foreach($label in @('Devet Light','Devet High Contrast','Devet High Contrast Light','Devet Dark')){
        $themePairs[$label]=$label
    }
    $folder=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
    $settings=Join-Path $folder.FullName 'settings.json'
    $json=@"
{
  // keep this workspace comment
  "editor.tokenColorCustomizations":{"keywords":"#d71234"},
}
"@
    [IO.File]::WriteAllText($settings,$json)
}
function Invoke-EditorCommand([string]$label){
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $query=Wait-DevetControl $main 'Type to filter…'
    $query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($label)
    Invoke-DevetButton $main $label
}
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
if($ThemeExtension){ $start.Environment['DEVET_EXTENSIONS']=$ThemeExtension }
$start.Environment['DEVET_LSP_RUST']='off'
$child=[Diagnostics.Process]::Start($start)
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$name — Devet"

    $file='source.rs'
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

    # A continuous comment is one native run. Normal code splits the
    # identifier, parentheses and number into separate accessible runs.
    $null=Wait-DevetControl $main 'visible_fn'
    $null=Wait-DevetControl $main 'shadow_call(31415)'
    Invoke-EditorCommand 'Toggle Line Comment'
    $null=Wait-DevetControl $main 'shadow_call'
    $null=Wait-DevetControl $main '31415'
    Wait-DevetControl $main 'shadow_call(31415)' -Gone
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'shadow_call(31415)'
    Wait-DevetControl $main '31415' -Gone
    if([IO.File]::ReadAllText($path) -cne $comment){throw 'Edit or undo unexpectedly saved source'}
    Write-Output "Verified comment toggle and undo in $($comment.Length) characters."
    [IO.File]::WriteAllText($path,$code)
    $null=Wait-DevetControl $main 'shadow_call'
    $null=Wait-DevetControl $main '31415'
    Wait-DevetControl $main 'shadow_call(31415)' -Gone
    [IO.File]::WriteAllText($path,$comment)
    $null=Wait-DevetControl $main 'shadow_call(31415)'
    Wait-DevetControl $main '31415' -Gone
    $null=Wait-DevetControl $main 'visible_fn'
    if([IO.File]::ReadAllText($path) -cne $comment){throw 'Unexpected source mutation'}
    Write-Output 'Verified multiline comment, restored code tokens and reapplied comment across file watcher reloads.'
    if($Themes){
        foreach($theme in $themePairs.Keys){
            Invoke-EditorCommand 'Preferences: Color Theme'
            $query=Wait-DevetControl $main 'Preview color theme…'
            $query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($theme)
            $null=Wait-DevetControl $main $theme
            $before=[IO.File]::ReadAllText($settings)
            if($before -cne $json){throw 'Preview unexpectedly changed settings'}
            Invoke-DevetButton $main $theme
            Wait-DevetControl $main 'Preview color theme…' -Gone
            $null=Wait-DevetControl $main 'visible_fn'
            $json=[IO.File]::ReadAllText($settings)
            if(!$json.Contains('// keep this workspace comment') -or !$json.Contains('"keywords":"#d71234"') -or !$json.Contains('"workbench.colorTheme": "'+$themePairs[$theme]+'"')){
                throw "Unexpected settings after applying $theme"
            }
            Write-Output "Verified theme preview and JSONC commit for $theme"
        }
    }
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0){throw 'Unexpected exit'}
}finally{
    if (!$child.HasExited) {
        [void]$child.CloseMainWindow()
        if (!$child.WaitForExit(6000)) { $child.Kill($true); [void]$child.WaitForExit(5000) }
    }
    $child.Dispose()
}
