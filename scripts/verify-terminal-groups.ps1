#requires -Version 7.0
# From the workspace root, after cargo build -p devet --locked.
# In persistence mode, isolate all instances from the user's saved workspace.
param([switch]$CheckPersistence)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'The UI Automation check requires Windows.' }

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
function Find-DevetTestElement([string]$Label) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $Label)
    $limit = [datetime]::UtcNow.AddSeconds(10)
    do {
        if ($child.HasExited) { throw 'Devet exited during the UIA test.' }
        $match = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
        if ($null -ne $match) { return $match }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $limit)
    throw "Missing '$Label' in the test window."
}

$target = (cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the workspace build directory.' }
$exe = Join-Path $target 'debug/devet.exe'
if (!(Test-Path -LiteralPath $exe)) { throw 'Build devet in debug mode first.' }
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('groups-uia-' + [guid]::NewGuid().ToString('N')))
$pref = New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
$settings = @{
    'editor.accessibilitySupport' = 'on'
    'accessibility.signals.terminalBell' = @{ sound = 'off'; announcement = 'off' }
}
$file = Join-Path $pref.FullName 'settings.json'
$json = $settings | ConvertTo-Json -Depth 6
Set-Content -LiteralPath $file -Value $json -Encoding UTF8 -NoNewline
$local = New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'local')
$passes = if ($CheckPersistence) { 3 } else { 1 }
foreach ($pass in 1..$passes) {
    if ($pass -eq 3) {
        if (!(Test-Path -LiteralPath $files[0].FullName)) { throw 'Missing snapshot before opt-out.' }
        $settings['terminal.integrated.enablePersistentSessions'] = $false
        $settings | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $file -Encoding UTF8
    }
    $previous = $env:DEVET_SESSION
    $savedLocal = $env:LOCALAPPDATA
    try {
        if ($CheckPersistence) {
            $env:DEVET_SESSION = $null
            $env:LOCALAPPDATA = $local.FullName
        } else {
            $env:DEVET_SESSION = 'off'
        }
        $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -WorkingDirectory $dir.FullName -ArgumentList @('"' + $dir.FullName + '"')
    } finally {
        $env:DEVET_SESSION = $previous
        $env:LOCALAPPDATA = $savedLocal
    }
    try {
        $limit = [datetime]::UtcNow.AddSeconds(12)
        $filter = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $child.Id)
        $root = $null
        do {
            Start-Sleep -Milliseconds 160
            if ($child.HasExited) { throw 'Devet exited during startup.' }
            $windows = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
                [System.Windows.Automation.TreeScope]::Children, $filter)
            foreach ($entry in $windows) {
                if ($entry.Current.Name -eq "$($dir.Name) — Devet") {
                    $root = $entry
                    break
                }
            }
        } while ($null -eq $root -and [datetime]::UtcNow -lt $limit)
        if ($null -eq $root) { throw 'Devet test window missing.' }
        if ($pass -eq 3) {
            $null = Find-DevetTestElement 'Terminal (Ctrl+`)'
            if (Test-Path -LiteralPath $files[0].FullName) { throw 'Terminal history survived opt-out.' }
            foreach ($label in $labels) {
                $check = [System.Windows.Automation.PropertyCondition]::new(
                    [System.Windows.Automation.AutomationElement]::NameProperty, $label)
                if ($root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $check)) {
                    throw "Unexpected $label after opt-out."
                }
            }
            Write-Output 'Opt-out removed terminal history and no terminal grids reopened.'
            continue
        }
        $invoke = [System.Windows.Automation.InvokePattern]::Pattern
        if ($pass -eq 1) {
            $terminal = Find-DevetTestElement 'Terminal (Ctrl+`)'
            $terminal.GetCurrentPattern($invoke).Invoke()
            $null = Find-DevetTestElement 'Terminal input'
            (Find-DevetTestElement 'Split Terminal (Ctrl+Shift+5)').GetCurrentPattern($invoke).Invoke()
            $null = Find-DevetTestElement 'Right terminal input'
            (Find-DevetTestElement 'Move Terminal into Editor').GetCurrentPattern($invoke).Invoke()
            $null = Find-DevetTestElement 'Terminal editor input'
            (Find-DevetTestElement 'Split Terminal Editor').GetCurrentPattern($invoke).Invoke()
            $null = Find-DevetTestElement 'Side terminal editor input'
            # Focus is in the right editor. Splitting from the panel must affect the panel only.
            (Find-DevetTestElement 'Split Terminal (Ctrl+Shift+5)').GetCurrentPattern($invoke).Invoke()
            $null = Find-DevetTestElement 'Right terminal input'
        }
        $labels = @('Terminal editor input', 'Side terminal editor input', 'Terminal input', 'Right terminal input')
        $limit = [datetime]::UtcNow.AddSeconds(10)
        do {
            Start-Sleep -Milliseconds 150
            $nodes = @($labels | ForEach-Object { Find-DevetTestElement $_ })
            $rects = @($nodes | ForEach-Object { $_.Current.BoundingRectangle })
            $ready = $nodes[3].Current.HasKeyboardFocus -and $rects[0].X -lt $rects[1].X -and
                $rects[2].X -lt $rects[3].X -and $rects[0].Y -lt $rects[2].Y -and $rects[1].Y -lt $rects[3].Y
        } while (!$ready -and [datetime]::UtcNow -lt $limit)
        foreach ($node in $nodes) {
            Write-Output "$($node.Current.Name) $($node.Current.BoundingRectangle) focused=$($node.Current.HasKeyboardFocus)"
        }
        if (!$ready) { throw 'Expected two terminal editors above a split panel with the lower right input focused.' }
        if ($CheckPersistence -and $pass -eq 1) {
            if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {
                throw 'Could not exit the first instance normally.'
            }
            $files = @(Get-ChildItem -LiteralPath (Join-Path $local.FullName 'Devet/sessions') -Filter '*.terminals.json')
            if ($files.Count -ne 1) { throw 'Missing isolated workspace snapshot.' }
            $layout = (Get-Content -LiteralPath $files[0].FullName -Raw | ConvertFrom-Json).layout
            if ($layout.tabs.Count -ne 4 -or $layout.pairs.Count -ne 1 -or !$layout.focused) {
                throw 'Incorrect saved layout.'
            }
            Write-Output 'Saved four grids and one split. Reopening the same workspace.'
            continue
        }
        if ($CheckPersistence) {
            Write-Output 'Restored four grids and keyboard focus after desktop restart.'
        }
        foreach ($tool in @(
            @{ Tab = 'Problems'; Control = 'Filter problems · text, *.rs, @source:name' }
            @{ Tab = 'Tasks'; Control = 'Rerun Last Task' }
            @{ Tab = 'Console'; Control = 'Evaluate expression (Enter)' }
        )) {
            (Find-DevetTestElement $tool.Tab).GetCurrentPattern($invoke).Invoke()
            $control = Find-DevetTestElement $tool.Control
            foreach ($label in $labels[0..1]) {
                $editor = Find-DevetTestElement $label
                if ($editor.Current.BoundingRectangle.Y -ge $control.Current.BoundingRectangle.Y) {
                    throw "$label is not above $($tool.Tab)"
                }
            }
            foreach ($label in $labels[2..3]) {
                $check = [System.Windows.Automation.PropertyCondition]::new(
                    [System.Windows.Automation.AutomationElement]::NameProperty, $label)
                if ($root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $check)) {
                    throw "$label still visible under $($tool.Tab)"
                }
            }
            Write-Output "Both terminal editors remain visible above $($tool.Tab)."
        }
        (Find-DevetTestElement 'Find in Side Terminal (Ctrl+F)').GetCurrentPattern($invoke).Invoke()
        $closeFind = Find-DevetTestElement 'Close Terminal Find (Escape)'
        $console = Find-DevetTestElement 'Evaluate expression (Enter)'
        if ($closeFind.Current.BoundingRectangle.Y -ge $console.Current.BoundingRectangle.Y) {
            throw 'Side editor search opened in the lower panel.'
        }
        $closeFind.GetCurrentPattern($invoke).Invoke()
        (Find-DevetTestElement 'Terminal').GetCurrentPattern($invoke).Invoke()
        $limit = [datetime]::UtcNow.AddSeconds(10)
        do {
            Start-Sleep -Milliseconds 100
            $right = Find-DevetTestElement 'Right terminal input'
        } while (!$right.Current.HasKeyboardFocus -and [datetime]::UtcNow -lt $limit)
        if (!$right.Current.HasKeyboardFocus) { throw 'The previous panel focus was lost.' }
        $null = Find-DevetTestElement 'Terminal input'
        Write-Output 'Side editor search preserved the console. Reopening the terminal restored both lower panes.'
        (Find-DevetTestElement 'Move Side Terminal into Panel').GetCurrentPattern($invoke).Invoke()
        $null = Find-DevetTestElement 'Split Terminal (Ctrl+Shift+5)'
        $null = Find-DevetTestElement 'Terminal editor input'
        $null = Find-DevetTestElement 'Terminal input'
        foreach ($label in @('Side terminal editor input', 'Right terminal input')) {
            $check = [System.Windows.Automation.PropertyCondition]::new(
                [System.Windows.Automation.AutomationElement]::NameProperty, $label)
            if ($root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $check)) {
                throw "Unexpected $label after moving the side editor into the panel."
            }
        }
        Write-Output 'Verified four grids and moved the side terminal while the lower right pane had focus.'
    } finally {
        if (!$child.HasExited) {
            [void] $child.CloseMainWindow()
            if (!$child.WaitForExit(6000)) { $child.Kill() }
        }
        $child.Dispose()
    }
}
