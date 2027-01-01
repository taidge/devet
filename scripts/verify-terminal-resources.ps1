#requires -Version 7.0
# Run from the workspace root after the debug build. Do not invoke a user's external terminal.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'UI Automation requires Windows.' }
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')

$metadata = cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the workspace build directory.' }
$target = ($metadata | ConvertFrom-Json).target_directory
$exe = Join-Path $target 'debug/devet.exe'
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build devet in debug mode first.' }
$name = 'resources-uia-' + [guid]::NewGuid().ToString('N')
$dir = New-Item -ItemType Directory -Path (Join-Path $target $name)
function Wait-DevetTabCount($Window, [int]$Expected) {
    $end = [datetime]::UtcNow.AddSeconds(20)
    $groups = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Group)
    do {
        $nodes = $Window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $groups)
        $tabs = @($nodes | ForEach-Object { $_.Current.Name } | Where-Object { $_ -like 'Terminal tab *' })
        if ($tabs.Count -eq $Expected) { return }
        Start-Sleep -Milliseconds 150
    } while ([datetime]::UtcNow -lt $end)
    throw "Expected $Expected terminal tabs, found $($tabs.Count) [$($tabs -join ', ')]."
}

$child = $null
try {
    git init --quiet $dir.FullName
    if ($LASTEXITCODE -ne 0) { throw 'Cannot create temporary Git worktree.' }
    $pref = New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
    $file = Join-Path $pref.FullName 'settings.json'
    @{
        'editor.accessibilitySupport' = 'on'
        'terminal.explorerKind' = 'both'
        'terminal.sourceControlRepositoriesKind' = 'both'
        'terminal.integrated.defaultLocation' = 'editor'
    } | ConvertTo-Json | Set-Content -LiteralPath $file -Encoding UTF8
    Set-Content -LiteralPath (Join-Path $dir.FullName 'README.md') -Value 'Sample file'
    $sample = New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'sample folder')
    Set-Content -LiteralPath (Join-Path $sample.FullName 'one.txt') -Value 'one'
    Set-Content -LiteralPath (Join-Path $sample.FullName 'two.txt') -Value 'two'
    $start = [System.Diagnostics.ProcessStartInfo]::new($exe)
    $start.UseShellExecute = $false
    $start.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
    $start.WorkingDirectory = $dir.FullName
    $start.ArgumentList.Add($dir.FullName)
    $start.Environment['DEVET_SESSION'] = 'off'
    $child = [System.Diagnostics.Process]::Start($start)
    $processFilter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $child.Id)
    $main = Wait-DevetWindow "$name — Devet"
    Invoke-DevetButton $main 'File Actions'
    $null = Wait-DevetControl $main 'Open in External Terminal'
    Invoke-DevetButton $main 'Open in Integrated Terminal'
    $null = Wait-DevetControl $main 'Terminal input'
    Wait-DevetControl $main 'Terminal editor input' -Gone
    Invoke-DevetButton $main 'Kill Terminal'
    Wait-DevetControl $main 'Terminal input' -Gone
    Write-Output 'Explorer offered both choices and started the integrated terminal in the panel.'
    # Match the actual Sapid button inside the same-named context group.
    $null = Wait-DevetControl $main 'sample folder'
    $byName = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'sample folder')
    $activated = $false
    foreach ($folder in $main.FindAll([System.Windows.Automation.TreeScope]::Descendants, $byName)) {
        $pattern = $null
        if ($folder.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
            $pattern.Invoke()
        } elseif ($folder.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
            $pattern.Toggle()
        } else { continue }
        $activated = $true
        break
    }
    if (!$activated) { throw 'No invokable or toggleable folder button.' }
    $null = Wait-DevetControl $main 'two.txt'
    Invoke-DevetButton $main 'File Actions'
    Invoke-DevetButton $main 'Select All in Folder'
    Wait-DevetControl $main 'Select All in Folder' -Gone
    Invoke-DevetButton $main 'File Actions'
    $null = Wait-DevetControl $main 'Copy Relative Path'
    Wait-DevetControl $main 'Move to Trash…' -Gone
    Invoke-DevetButton $main 'Open in Integrated Terminal'
    $null = Wait-DevetControl $main 'Terminal input'
    # Five selected paths resolve to .vscode, sample folder and the root.
    Wait-DevetTabCount $main 3
    Write-Output 'Selected five visible resources and observed three distinct directory terminals.'
    Invoke-DevetButton $main 'Source Control (Ctrl+Shift+G)'
    Invoke-DevetButton $main 'Terminal actions for current repository'
    $null = Wait-DevetControl $main 'Open in External Terminal'
    Invoke-DevetButton $main 'Open in Integrated Terminal'
    $null = Wait-DevetControl $main 'Terminal input'
    Wait-DevetControl $main 'Terminal editor input' -Gone
    Wait-DevetTabCount $main 4
    Write-Output 'The repository menu offered both choices and opened its integrated terminal.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {
        throw 'Devet did not exit normally.'
    }
} finally {
    if ($null -ne $child) {
        if (!$child.HasExited) {
            [void]$child.CloseMainWindow()
            if (!$child.WaitForExit(6000)) { $child.Kill($true); [void]$child.WaitForExit(5000) }
        }
        $child.Dispose()
    }
    $expected = [System.IO.Path]::GetFullPath((Join-Path $target $name))
    $actual = (Resolve-Path -LiteralPath $dir.FullName).ProviderPath
    if ($actual -eq $expected -and $name -match '^resources-uia-[a-f0-9]{32}$' -and
        !(Get-Item -LiteralPath $actual -Force).LinkType) {
        Remove-Item -LiteralPath $actual -Recurse -Force
    }
}
