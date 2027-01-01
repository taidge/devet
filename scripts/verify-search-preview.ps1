#requires -Version 7.0
# Run from the workspace root after cargo build -p devet. Only the fixture
# process receives UIA actions. Keep its two-word file for inspection.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='search-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
$path=Join-Path $dir.FullName 'demo.txt'
[IO.File]::WriteAllText($path,'foo foo')
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
function Toggle-DevetSearchMatch($window, [string]$label) {
    $node=Wait-DevetControl $window $label
    $toggle=$null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern,[ref]$toggle)) {
        $toggle.Toggle()
    } elseif ($node.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$toggle)) {
        $toggle.Invoke()
    } else {
        throw "Cannot toggle $label. Available patterns: $($node.GetSupportedPatterns().ProgrammaticName)"
    }
}
$child=[Diagnostics.Process]::Start($start)
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$name — Devet"
    Invoke-DevetButton $main 'File Actions'
    Invoke-DevetButton $main 'Find in Folder…'
    foreach ($nameValue in @(@('Search in files','foo'),@('Replace with','bar'))){
        $node=Wait-DevetControl $main $nameValue[0]
        $value=$node.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        $value.SetValue($nameValue[1])
        $limit=[DateTime]::UtcNow.AddSeconds(15)
        while ($value.Current.Value -ne $nameValue[1]) {
            if ([DateTime]::UtcNow -gt $limit){throw "No update for $($nameValue[0])"}
            Start-Sleep -Milliseconds 100
        }
        Write-Output "$($nameValue[0])=$($value.Current.Value)"
    }
    Write-Output 'Opening preview.'
    Invoke-DevetButton $main 'Preview replacements'
    $null=Wait-DevetControl $main '2/2 matches · 1/1 files'
    $null=Wait-DevetControl $main 'Preview 1:5   foo → bar, foo foo, included'
    Toggle-DevetSearchMatch $main 'Include 1:5   foo → bar'
    $null=Wait-DevetControl $main '1/2 matches · 1/1 files'
    $null=Wait-DevetControl $main 'Preview 1:5   foo → bar, foo foo, excluded'
    $null=Wait-DevetControl $main 'Preview demo.txt, › 1/2, partially included'
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    do {
        $lines=$main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
            ForEach-Object { $_.Current.Name } | Where-Object {$_ -match '\+bar foo$'}
        if ($lines) {break}
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    if (!$lines) { throw 'The diff did not reflect the checked subset.' }
    Write-Output "Observed partial preview in $path"
    Toggle-DevetSearchMatch $main 'Include demo.txt'
    $null=Wait-DevetControl $main '2/2 matches · 1/1 files'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(12000) -or $child.ExitCode -ne 0) {throw "Unexpected exit"}
}finally{
    if (!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    $child.Dispose()
    if ([IO.File]::ReadAllText($path) -ne 'foo foo'){throw 'Preview wrote to disk'}
}
