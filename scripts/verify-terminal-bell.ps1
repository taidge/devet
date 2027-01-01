#requires -Version 7.0
# Run from the workspace root after cargo build -p devet --locked.
# Exercise only our own instance, with a fixed, silent PowerShell fixture.
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'The UI Automation check requires Windows.' }

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
# UIA may invoke the listener on a thread that has no PowerShell runspace.
Add-Type -ReferencedAssemblies UIAutomationClient,UIAutomationTypes -TypeDefinition @'
using System;
using System.Windows.Automation;

public static class DevetBellListener {
    public static volatile bool Observed;
    public static readonly AutomationEventHandler Handler = OnLiveChange;
    static void OnLiveChange(object sender, AutomationEventArgs args) {
        try {
            if (sender is AutomationElement node && node.Current.Name == "Terminal Bell")
                Observed = true;
        } catch (ElementNotAvailableException) { }
    }
}
'@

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
$dir = New-Item -ItemType Directory -Path (Join-Path $target ('bell-uia-' + [guid]::NewGuid().ToString('N')))
$pref = New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
# Let the new PTY finish its initial resize, then keep the child alive
# beyond the two-second alert lifetime.
$fixture = 'Start-Sleep -Milliseconds 900; [Console]::Write([char]7); Start-Sleep -Seconds 6'
$settings = @{
    'terminal.integrated.profiles.windows' = @{
        'BellProbe' = @{
            path = (Get-Command pwsh.exe).Source
            args = @('-NoLogo', '-NoProfile', '-Command', $fixture)
            overrideName = $true
        }
    }
    'terminal.integrated.defaultProfile.windows' = 'BellProbe'
    'terminal.integrated.shellIntegration.enabled' = $false
    'terminal.integrated.enableVisualBell' = $false
    'editor.accessibilitySupport' = 'on'
    'accessibility.signals.terminalBell' = @{ sound = 'off'; announcement = 'auto' }
}
$file = Join-Path $pref.FullName 'settings.json'
$json = $settings | ConvertTo-Json -Depth 6
Set-Content -LiteralPath $file -Value $json -Encoding UTF8 -NoNewline
$previous = $env:DEVET_SESSION
try {
    $env:DEVET_SESSION = 'off'
    $child = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -WorkingDirectory $dir.FullName -ArgumentList @('"' + $dir.FullName + '"')
} finally {
    $env:DEVET_SESSION = $previous
}

$eventId = [System.Windows.Automation.AutomationElementIdentifiers]::LiveRegionChangedEvent
$listening = $false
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

    $invoke = [System.Windows.Automation.InvokePattern]::Pattern
    $terminal = Find-DevetTestElement 'Terminal (Ctrl+`)'
    $terminal.GetCurrentPattern($invoke).Invoke()
    $launch = Find-DevetTestElement 'Launch Terminal'
    [DevetBellListener]::Observed = $false
    [System.Windows.Automation.Automation]::AddAutomationEventHandler(
        $eventId, $root, [System.Windows.Automation.TreeScope]::Subtree, [DevetBellListener]::Handler)
    $listening = $true
    if ((Get-Content -LiteralPath $file -Raw) -cne $json) { throw 'Test profile changed.' }
    $launch.GetCurrentPattern($invoke).Invoke()
    $alert = Find-DevetTestElement 'Terminal Bell'
    Write-Output "UIA observed $($alert.Current.Name) in $($root.Current.Name)"
    $name = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'Terminal Bell')
    Start-Sleep -Milliseconds 2700
    if (![DevetBellListener]::Observed) { throw 'Missing LiveRegionChanged event.' }
    if ($child.HasExited -or $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $name)) {
        throw 'Expected the live window to remove the expired alert.'
    }
    Write-Output 'LiveRegionChanged received and alert removed after timeout.'
} finally {
    try {
        if ($listening) {
            [System.Windows.Automation.Automation]::RemoveAutomationEventHandler(
                $eventId, $root, [DevetBellListener]::Handler)
        }
    } finally {
        if (!$child.HasExited) {
            [void] $child.CloseMainWindow()
            if (!$child.WaitForExit(6000)) { $child.Kill() }
        }
        $child.Dispose()
    }
}
