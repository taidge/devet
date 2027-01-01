#requires -Version 7.0
# Run from the workspace root after cargo build -p devet. Only the fixture
# process receives UIA actions. Keep its UTF-8 file for inspection.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$target=(cargo metadata --no-deps --format-version 1 --locked --offline | ConvertFrom-Json).target_directory
if (!$IsWindows -or $LASTEXITCODE -ne 0 -or !$target){throw 'Workspace unavailable'}
$name='search-editor-uia-'+[Guid]::NewGuid().ToString("N")
$dir=New-Item -ItemType Directory -Path (Join-Path $target $name)
$path=Join-Path $dir.FullName 'demo.txt'
[IO.File]::WriteAllText($path,"foo foo β`nend")
$file='sample.code-search'
$searchPath=Join-Path $dir.FullName $file
$raw="# Query: foo`r`n`r`n2 results - 1 file`r`n`r`ndemo.txt:`r`n  1: foo foo β`r`n"
[IO.File]::WriteAllText($searchPath,$raw)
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
    Invoke-DevetButton $main 'File Actions'
    Invoke-DevetButton $main 'Find in Folder…'

    function Set-SearchValue([string]$label,[string]$text){
        $node=Wait-DevetControl $main $label
        $value=$node.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        $value.SetValue($text)
        $deadline=[DateTime]::UtcNow.AddSeconds(15)
        while ($value.Current.Value -ne $text) {
            if ([DateTime]::UtcNow -gt $deadline){throw "No update for $label"}
            Start-Sleep -Milliseconds 100
        }
    }
    Set-SearchValue 'Search in files' 'foo'
    Invoke-DevetButton $main 'Open in Search Editor (Ctrl+Shift+Enter)'
    $query=Wait-DevetControl $main 'Search Editor Query'
    if ($query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'foo') {
        throw 'The query was not transferred'
    }
    $null=Wait-DevetControl $main '2 results - 1 file'
    Invoke-DevetButton $main 'Next Search Result (F4)'
    $null=Wait-DevetControl $main 'Match 1 of 2'
    Invoke-DevetButton $main 'Select All Search Matches (Ctrl+Shift+L)'
    # AccessKit may expose the status as a static text leaf without bounds.
    $limit=[DateTime]::UtcNow.AddSeconds(15)
    do {
        $cursor=$main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
            ForEach-Object { $_.Current.Name } | Where-Object {$_ -match '^Ln 4, Col 9\s+\(2 cursors\)$'}
        if ($cursor){ break }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $limit)
    if (!$cursor) { throw 'Multiple cursors not present in editor' }
    Write-Output $cursor
    Set-SearchValue 'Search Editor Query' 'β'
    $null=Wait-DevetControl $main '1 result - 1 file'
    $sidebar=Wait-DevetControl $main 'Search in files'
    if ($sidebar.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'foo') {
        throw 'Search editor overwrote sidebar query'
    }
    Set-SearchValue 'Search Editor Query' 'absent'
    $null=Wait-DevetControl $main 'No Results'
    Set-SearchValue 'Search Editor Query' "β`nend"
    $null=Wait-DevetControl $main '1 result - 1 file'
    Write-Output 'Verified a multiline query in the native query control.'
    Set-SearchValue 'Search Editor Query' 'absent'
    $null=Wait-DevetControl $main 'No Results'
    Write-Output "Verified independent search editor, Unicode query, match navigation and multiple cursors in $path"
    Invoke-DevetButton $main 'Explorer (Ctrl+Shift+E)'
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
    $null=Wait-DevetControl $main '2 match spans'
    $restored=Wait-DevetControl $main 'Search Editor Query'
    if ($restored.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'foo') {
        throw 'The saved query was not restored'
    }
    Invoke-DevetButton $main 'Previous Search Result (Shift+F4)'
    $null=Wait-DevetControl $main 'Match 2 of 2'
    Write-Output 'Reopened a CRLF search document and restored the query and both result spans.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(12000) -or $child.ExitCode -ne 0) {throw "Unexpected exit"}
}finally{
    if (!$child.HasExited){[void]$child.CloseMainWindow();[void]$child.WaitForExit(6000)}
    $child.Dispose()
    if ([IO.File]::ReadAllText($searchPath) -cne $raw) {throw "Saved search was rewritten"}
    if ([IO.File]::ReadAllText($path) -ne "foo foo β`nend"){throw 'Preview wrote to disk'}
}
