#requires -Version 7.0
param([ValidateSet('Default','Devet High Contrast Light')][string]$Theme='Default')
$ErrorActionPreference='Stop'
if (!$IsWindows) {throw 'Requires Windows UI Automation'}
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata=cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) {throw 'Cannot resolve workspace'}
$target=($metadata|ConvertFrom-Json).target_directory
$dir=New-Item -ItemType Directory -Path (Join-Path $target ('file-participants-'+[guid]::NewGuid().ToString('N')))
$src=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')
$config=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
$settings=@{}
if ($Theme -ne 'Default') {$settings['workbench.colorTheme']=$Theme}
[IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'),($settings|ConvertTo-Json))
$mainSource="fn main() {}`n"
$otherSource="fn target_helper() {}`n"
$updatedSource="fn renamed_helper() {}`n"
$events=Join-Path $dir.FullName 'events.jsonl'
[IO.File]::WriteAllText((Join-Path $src.FullName 'main.rs'),$mainSource)
[IO.File]::WriteAllText((Join-Path $src.FullName 'other.rs'),$otherSource)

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

function Wait-ReviewText([string]$text) {
    $deadline=[datetime]::UtcNow.AddSeconds(16)
    do {
        try {
            foreach ($row in $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)) {
                if ($row.Current.Name -and $row.Current.Name.Contains($text)) {return}
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] {}
        Start-Sleep -Milliseconds 150
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Missing preview content $text"
}

function Assert-FileUri([string]$uri,[string]$leaf) {
    $actual=[uri]$uri
    if (!$actual.IsFile -or $actual.LocalPath -ne (Join-Path $src.FullName $leaf)) {
        throw "Expected fixture URI for $leaf, got $uri in $events"
    }
}

function Assert-Rename($packet,[bool]$before,[bool]$forward) {
    $method=if ($before) {'workspace/willRenameFiles'} else {'workspace/didRenameFiles'}
    if ($packet.method -cne $method -or $packet.params.files.Count -ne 1 -or
        ($null -ne $packet.id) -ne $before) {throw "Expected $method in $events"}
    $pair=$packet.params.files[0]
    $names='main.rs','renamed.rs'
    Assert-FileUri $pair.oldUri $names[[int](!$forward)]
    Assert-FileUri $pair.newUri $names[[int]$forward]
    $moved=$forward -ne $before
    if ($packet.observed.main -ne (!$moved) -or $packet.observed.renamed -ne $moved -or
        $packet.observed.other -cne $otherSource) {throw "Incorrect disk state observed by $method in $events"}
}

function Wait-ParticipantState([int]$requests,[int]$moves,[switch]$Shutdown) {
    $names='main.rs','renamed.rs'
    $active=$names[$moves%2]
    if (!$Shutdown) {$null=Wait-DevetControl $main "Browse siblings · $active"}
    $count=1+$requests+4*$moves
    $deadline=[datetime]::UtcNow.AddSeconds(20)
    do {
        $packets=@()
        if ([IO.File]::Exists($events)) {
            $trace=[IO.File]::ReadAllText($events)
            $packets=@($trace.Substring(0,$trace.LastIndexOf([char]10)+1).Split([char]10) |
                Where-Object { $_.Trim() } | ForEach-Object { $_|ConvertFrom-Json })
        }
        $sync=@($packets | Where-Object { $_.method -match '^(textDocument/did|workspace/(will|did).+Files$)' })
        if ($sync.Count -ge $count) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {
            throw "Expected $count events after $moves moves, got $($sync.method -join ', ') in $events"
        }
        Start-Sleep -Milliseconds 100
    } while ($true)
    $init=@($packets|Where-Object method -eq 'initialize')
    $caps=$init[0].params.capabilities.workspace.fileOperations
    if ($init.Count -ne 1 -or $caps.willRename -ne $true -or $caps.didRename -ne $true) {
        throw "Missing file operation capabilities in $events"
    }
    if ($sync[0].method -cne 'textDocument/didOpen' -or $sync[0].params.textDocument.text -cne $mainSource -or
        $sync[0].params.textDocument.version -ne 1) {throw "Unexpected initial document in $events"}
    Assert-FileUri $sync[0].params.textDocument.uri 'main.rs'
    for ($i=1; $i -le $requests; $i++) {Assert-Rename $sync[$i] $true $true}
    for ($step=1; $step -le $moves; $step++) {
        $index=1+$requests+4*($step-1)
        $close=$sync[$index]
        if ($close.method -cne 'textDocument/didClose') {throw "Expected old document close at $index in $events"}
        Assert-FileUri $close.params.textDocument.uri $names[($step-1)%2]
        # Either document may be synchronized first, but both must precede didRenameFiles.
        $pair=$sync[($index+1)..($index+2)]
        $opens=@($pair|Where-Object { $_.params.textDocument.uri -like "*/src/$($names[$step%2])" })
        $edits=@($pair|Where-Object { $_.params.textDocument.uri -like '*/src/other.rs' })
        if ($opens.Count -ne 1 -or $edits.Count -ne 1) {throw "Expected source and participant documents at step $step in $events"}
        $source=$opens[0].params.textDocument
        Assert-FileUri $source.uri $names[$step%2]
        if ($opens[0].method -cne 'textDocument/didOpen' -or $source.version -ne (1+($step -shr 1)) -or
            $source.text -cne $mainSource) {throw "Unexpected source reopen at step $step in $events"}
        $edit=$edits[0]
        Assert-FileUri $edit.params.textDocument.uri 'other.rs'
        $expected=if ($step%2) {$updatedSource} else {$otherSource}
        if ($step -eq 1) {
            if ($edit.method -cne 'textDocument/didOpen') {throw "Expected participant open in $events"}
            $actual=$edit.params.textDocument.text
        } else {
            if ($edit.method -cne 'textDocument/didChange' -or $edit.params.contentChanges.Count -ne 1) {
                throw "Expected a single participant change at step $step in $events"
            }
            $actual=$edit.params.contentChanges[0].text
        }
        if ($edit.params.textDocument.version -ne $step -or $actual -cne $expected) {
            throw "Incorrect participant edit at step $step in $events"
        }
        Assert-Rename $sync[$index+3] $false ([bool]($step%2))
    }
    # A server may receive final close events before shutdown.
    $remaining=@($active,'other.rs')
    for ($i=$count; $i -lt $sync.Count; $i++) {
        $uri=$sync[$i].params.textDocument.uri
        $leaf=[IO.Path]::GetFileName(([uri]$uri).LocalPath)
        if (!$Shutdown -or $sync[$i].method -cne 'textDocument/didClose' -or $leaf -notin $remaining) {
            throw "Unexpected $($sync[$i].method) at $i in $events"
        }
        Assert-FileUri $uri $leaf
        $remaining=@($remaining|Where-Object { $_ -ne $leaf })
    }
    if (Test-Path -LiteralPath (Join-Path $src.FullName $names[1-($moves%2)])) {throw "Old path still exists in $src"}
    foreach ($leaf in $active,'other.rs') {
        $expected=if ($leaf -eq $active) {$mainSource} else {$otherSource}
        $bytes=[IO.File]::ReadAllBytes((Join-Path $src.FullName $leaf))
        if ([Convert]::ToBase64String($bytes) -cne [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($expected))) {
            throw "Unexpected disk write to $leaf in $src"
        }
    }
}

$python=python -c 'import sys; print(sys.executable)'
if ($LASTEXITCODE -ne 0) {throw 'Python 3 is required for the local LSP peer'}
$server=Join-Path $PSScriptRoot 'file-participants-peer.py'
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
$start.Environment['DEVET_LSP_RUST']=ConvertTo-Json -Compress -InputObject @($python,'-I','-B',$server)
$child=[Diagnostics.Process]::Start($start)
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$($dir.Name) — Devet"
    Wait-ParticipantState 0 0
    $requests=0
    foreach ($approve in $false,$true) {
        Invoke-EditorCommand 'Quick Fix and Code Actions…'
        Invoke-DevetButton $main 'Move active source file'
        $null=Wait-DevetControl $main 'Apply Workspace Changes'
        Wait-ReviewText 'Rename · src\main.rs → src\renamed.rs'
        Wait-ParticipantState $requests 0
        Invoke-DevetButton $main 'Apply Workspace Changes'
        $requests++
        $null=Wait-DevetControl $main 'Apply File and Text Changes'
        Wait-ReviewText 'renamed_helper'
        Wait-ParticipantState $requests 0
        Invoke-DevetButton $main $(if ($approve) {'Apply File and Text Changes'} else {'Cancel'})
        Wait-DevetControl $main 'Apply File and Text Changes' -Gone
        Wait-ParticipantState $requests ([int]$approve)
        Write-Output "Verified participant approval=$approve and disk state ($Theme)."
    }
    $moves=1
    foreach ($command in 'Undo','Redo','Undo') {
        Invoke-EditorCommand $command
        $button="$command File Operation"
        $null=Wait-DevetControl $main $button
        Wait-ReviewText 'Also change unsaved text'
        Wait-ParticipantState $requests $moves
        Invoke-DevetButton $main $button
        Wait-DevetControl $main $button -Gone
        $moves++
        Wait-ParticipantState $requests $moves
    }
    $child.Refresh()
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected exit'}
    Wait-ParticipantState 2 4 -Shutdown
    Write-Output "Verified two will requests, four ordered did notifications, per-URI versions and normal exit. $events"
} finally {
    if (!$child.HasExited) {[void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000)}
    if (!$child.HasExited) {$child.Kill($true); [void]$child.WaitForExit(5000)}
    $child.Dispose()
}
