#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default',[switch]$Navigation,[switch]$DefinitionHover,[switch]$Edit,[switch]$Hierarchy,[switch]$TypeHierarchy,[switch]$Completion,[switch]$ParameterHints,[switch]$CodeActions,[switch]$ResourceEdits,[switch]$ServerEdits,[switch]$GroupEdits,[switch]$BackgroundEdits,[switch]$ClosedEdits,[switch]$PathEdits)
if ($TypeHierarchy) { $Hierarchy=$true }
$ErrorActionPreference='Stop'
if (!$IsWindows) {throw 'Requires Windows UI Automation'}
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata=cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) {throw 'Cannot resolve workspace'}
$target=($metadata|ConvertFrom-Json).target_directory
$dir=New-Item -ItemType Directory -Path (Join-Path $target ('reference-peek-uia-'+[guid]::NewGuid().ToString('N')))
$src=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')
$config=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
$settings=@{}
if ($Theme -ne 'Default') { $settings['workbench.colorTheme']=$Theme }
if ($Navigation) {
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'navigation'),'yes')
    $settings['editor.gotoLocation.multipleImplementations']='goto'
    $settings['[rust]']=@{'editor.gotoLocation.multipleTypeDefinitions'='gotoAndPeek'}
}
[IO.File]::WriteAllText((Join-Path $config.FullName 'settings.json'),($settings|ConvertTo-Json))
. (Join-Path $PSScriptRoot 'pointer-uia.ps1')
$mainSource="fn main() {`n    caller_before();`n    caller_after();`n}`n"
$otherSource="fn target_helper() {}`n"
[IO.File]::WriteAllText((Join-Path $src.FullName 'main.rs'),$mainSource)
[IO.File]::WriteAllText((Join-Path $src.FullName 'other.rs'),$otherSource)
if ($BackgroundEdits) {
    # Keep the Quick Open result distinct from the initially expanded source tree.
    $notes=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'notes')
    $noteFile=Join-Path $notes.FullName 'note.txt'
    [IO.File]::WriteAllText($noteFile,'note_remains_active')
}
if ($PathEdits) {
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'path-edits'),'yes')
}
if ($ResourceEdits) {
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'resource-edits'),'yes')
}
if ($CodeActions) {
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'code-actions'),'yes')
}
if ($Completion -or $ParameterHints) {
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'completion'),'yes')
}
if ($Hierarchy) {
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'hierarchy'),'yes')
    [IO.File]::AppendAllText((Join-Path $src.FullName 'other.rs'),"fn second_site() {}`n")
}
function Invoke-EditorCommand([string]$label){
    Invoke-DevetButton $main 'Command Palette (Ctrl+Shift+P)'
    $query=Wait-DevetControl $main 'Type to filter…'
    $value=$query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($label)
    # Commands can also appear in the initial, unfiltered list. Invoking an
    # old row during filtering may send the event to a detached control.
    $deadline=[datetime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 100
        if ([datetime]::UtcNow -gt $deadline) {throw "Command filter did not settle on $label"}
    } while ($value.Current.Value -cne $label)
    Invoke-DevetButton $main $label
}
function Wait-ReviewCheckbox([string]$label) {
    # A tab caption may expose exactly the same accessible text as its row.
    $name=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,$label)
    $kind=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty,[System.Windows.Automation.ControlType]::CheckBox)
    $filter=[System.Windows.Automation.AndCondition]::new($name,$kind)
    $deadline=[datetime]::UtcNow.AddSeconds(15)
    do {
        $node=$main.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$filter)
        if ($node) { return $node }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $deadline)
    $matchesFound=$main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$name)
    $types=@($matchesFound | ForEach-Object { $_.Current.ControlType.ProgrammaticName })
    throw "No checkbox named $label. Matched $types"
}
function Set-ReviewCheck([string]$label,[string]$state) {
    $pattern = [System.Windows.Automation.TogglePattern]::Pattern
    # A review generation rebuilds all rows. Wait for the same live row
    # across two UIA snapshots before acting on a second checkbox.
    $deadline=[DateTime]::UtcNow.AddSeconds(15)
    $lastId=''
    do {
        $node=Wait-ReviewCheckbox $label
        $liveId=$node.GetRuntimeId() -join '.'
        if ($liveId -eq $lastId) {break}
        $lastId=$liveId
        if ([DateTime]::UtcNow -gt $deadline) {throw "Checkbox $label did not settle"}
        Start-Sleep -Milliseconds 350
    } while ($true)
    # AccessKit can expose the optimistic checkbox state before the new review
    # generation has replaced its controls. Wait for the new row as well.
    $previousId = $node.GetRuntimeId() -join '.'
    if ($node.GetCurrentPattern($pattern).Current.ToggleState.ToString() -eq $state) { throw "$label already $state before toggle" }
    Write-Output "Changing $label to $state"
    $node.GetCurrentPattern($pattern).Toggle()
    $deadline=[DateTime]::UtcNow.AddSeconds(8)
    do {
        Start-Sleep -Milliseconds 100
        try {
            $node=Wait-ReviewCheckbox $label
            if (($node.GetRuntimeId() -join '.') -ne $previousId -and
                $node.GetCurrentPattern($pattern).Current.ToggleState.ToString() -eq $state) {return}
        } catch [System.Windows.Automation.ElementNotAvailableException] {}
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Checkbox $label expected $state, observed $($node.GetCurrentPattern($pattern).Current.ToggleState), previous ID $previousId, current ID $($node.GetRuntimeId() -join '.')."
}
function Select-ReviewButton([string]$label) {
    $node=Wait-DevetControl $main $label
    $pattern=$null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern,[ref]$pattern)) {
        Write-Output "Selecting $label via TogglePattern"
        $pattern.Toggle()
    } elseif ($node.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)) {
        $pattern.Invoke()
    } else {throw "Cannot activate $label"}
}
function Wait-ReviewText([string]$contains,[string]$exclude=''){
    $deadline=[datetime]::UtcNow.AddSeconds(16)
    do {
        try {
            $texts=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
                ForEach-Object { $_.Current.Name } | Where-Object { $_ -and $_.Contains($contains) -and (!$exclude -or !$_.Contains($exclude)) })
            if ($texts.Count) { return }
        } catch [System.Windows.Automation.ElementNotAvailableException] {}
        Start-Sleep -Milliseconds 150
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Diff did not show $contains without $exclude"
}
function Get-ServerPackets {
    # A concurrent append might be visible before the terminating newline.
    $trace=[IO.File]::ReadAllText($events)
    $trace.Substring(0,$trace.LastIndexOf([char]10)+1).Split([char]10) |
        Where-Object { $_.Trim() } | ForEach-Object { $_ | ConvertFrom-Json }
}
function Wait-ServerReply([string]$token,[bool]$applied) {
    $deadline=[datetime]::UtcNow.AddSeconds(15)
    do {
        $answers=@(Get-ServerPackets | Where-Object { !$_.method -and [string]$_.id -ceq $token })
        if ($answers.Count) {
            $response=$answers[0]
            if ($answers.Count -ne 1 -or $response.error -or $response.result.applied -isnot [bool] -or
                $response.result.applied -ne $applied -or (!$applied -and [string]::IsNullOrWhiteSpace($response.result.failureReason))) {
                throw "Invalid response to workspace/applyEdit $token · $($answers | ConvertTo-Json -Compress)"
            }
            return
        }
        if ($child.HasExited) {throw "Devet exited before replying to $token"}
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $deadline)
    throw "Timed out waiting for workspace/applyEdit $token in $events"
}
function Assert-ServerTrace {
    $packets=@(Get-ServerPackets)
    $answers=@($packets | Where-Object { !$_.method })
    if ($answers.Count -ne 6) {throw "Expected exactly six server request responses, got $($answers.Count)"}
    foreach ($token in 'stale','cancel','591','approve','create','barrier') {
        $reply=@($answers | Where-Object { [string]$_.id -ceq $token })
        if ($reply.Count -ne 1 -or ($reply[0].id -is [string]) -ne ($token -ne '591')) {
            throw "Duplicate, missing or mistyped server request id $token"
        }
    }
    $opened=@($packets | Where-Object method -eq 'textDocument/didOpen')
    $changes=@($packets | Where-Object method -eq 'textDocument/didChange')
    $closed=@($packets | Where-Object { $_.method -eq 'textDocument/didClose' -and $_.params.textDocument.uri -like '*/src/generated.rs' })
    if ($opened.Count -ne 2 -or $opened[0].params.textDocument.uri -notlike '*/src/main.rs' -or
        $opened[1].params.textDocument.uri -notlike '*/src/generated.rs' -or
        $opened[1].params.textDocument.text -cne "fn from_server() {}`n" -or $closed.Count -ne 1) {
        throw 'Expected one main document, one generated unsaved buffer and its close on undo.'
    }
    $doc=$opened[0].params.textDocument
    $expected=$doc.text.Replace('caller_before','server_before').Replace('caller_after','server_after')
    if ($changes.Count -ne 2 -or $changes[0].params.contentChanges[0].text -cne $expected -or
        $changes[1].params.contentChanges[0].text -cne $doc.text -or
        @($packets | Where-Object method -eq 'textDocument/didSave').Count) {
        throw 'Expected exactly one approved didChange and one undo, without a save.'
    }
    $approved=@($answers | Where-Object id -eq 'approve')[0]
    $created=@($answers | Where-Object id -eq 'create')[0]
    if ([array]::IndexOf($packets,$changes[0]) -ge [array]::IndexOf($packets,$approved) -or
        [array]::IndexOf($packets,$opened[1]) -ge [array]::IndexOf($packets,$created)) {
        throw 'The server received success before the document notification.'
    }
    $version=$doc.version
    foreach ($change in $changes) {
        if ($change.params.textDocument.uri -cne $doc.uri -or $change.params.textDocument.version -le $version -or
            $change.params.contentChanges.Count -ne 1) {throw 'Wrong document, version or incremental edit in didChange'}
        $version=$change.params.textDocument.version
    }
    if ([IO.File]::ReadAllText((Join-Path $src.FullName 'main.rs')) -cne $doc.text -or
        [IO.File]::Exists((Join-Path $src.FullName 'generated.rs'))) {throw 'Unexpected server edit on disk after undo'}
}
function Test-ServerEdits {
    $file=Join-Path $src.FullName 'main.rs'
    $created=Join-Path $src.FullName 'generated.rs'
    $original=[IO.File]::ReadAllText($file)
    $apply='Apply Workspace Changes'
    $init=@(Get-ServerPackets | Where-Object method -eq 'initialize')
    $caps=$init[0].params.capabilities.workspace
    if ($init.Count -ne 1 -or $caps.applyEdit -ne $true -or $caps.workspaceEdit.documentChanges -ne $true -or
        !$caps.workspaceEdit.changeAnnotationSupport -or
        @('create','rename','delete' | Where-Object { $_ -notin $caps.workspaceEdit.resourceOperations }).Count) {
        throw 'The client did not advertise workspace edits, annotations and file operations.'
    }
    Wait-ServerReply 'stale' $false
    Wait-ServerReply '591' $false
    Wait-ReviewText 'Language Server Edit · Cancel this change'
    $null=Wait-DevetControl $main $apply
    Invoke-DevetButton $main 'Cancel'
    Wait-ServerReply 'cancel' $false
    # The next request can arrive before UIA observes the old dialog closing.
    Wait-ReviewText 'Language Server Edit · Update both calls'
    $toggle=[System.Windows.Automation.TogglePattern]::Pattern
    if ((Wait-ReviewCheckbox 'Ln 2, Col 5').GetCurrentPattern($toggle).Current.ToggleState.ToString() -ne 'Off' -or
        (Wait-ReviewCheckbox 'Ln 3, Col 5').GetCurrentPattern($toggle).Current.ToggleState.ToString() -ne 'On' -or
        (Wait-DevetControl $main $apply).Current.IsEnabled) {throw 'A partially selected server request must be blocked'}
    if (@(Get-ServerPackets | Where-Object { $_.method -eq 'textDocument/didChange' -or [string]$_.id -ceq 'approve' }).Count) {
        throw 'A change or an approval response was sent before confirmation.'
    }
    Set-ReviewCheck 'Ln 2, Col 5' 'On'
    Wait-ReviewText '+    server_before();'
    Wait-ReviewText '+    server_after();'
    if (!(Wait-DevetControl $main $apply).Current.IsEnabled) {throw 'Fully selected server edit is still disabled'}
    Invoke-DevetButton $main $apply
    Wait-ServerReply 'approve' $true
    Wait-DevetControl $main $apply -Gone
    $null=Wait-DevetControl $main 'server_before'
    $null=Wait-DevetControl $main 'server_after'
    if ([IO.File]::ReadAllText($file) -cne $original) {throw 'Server text edit unexpectedly saved main.rs'}
    Invoke-EditorCommand 'Undo'
    Wait-ReviewText 'Language Server Edit · Add generated module'
    Wait-ReviewText '+fn from_server() {}'
    if ([IO.File]::Exists($created)) {throw 'Server file was created before approval'}
    Invoke-DevetButton $main $apply
    Wait-ServerReply 'create' $true
    Wait-DevetControl $main $apply -Gone
    $deadline=[datetime]::UtcNow.AddSeconds(15)
    do {
        $opened=@(Get-ServerPackets | Where-Object {
            $_.method -eq 'textDocument/didOpen' -and $_.params.textDocument.uri -like '*/src/generated.rs'
        })
        if ($opened.Count) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {throw 'Missing didOpen for generated.rs'}
        Start-Sleep -Milliseconds 100
    } while ($true)
    if ([IO.File]::ReadAllBytes($created).Length -ne 0) {throw 'Server content must remain unsaved'}
    Invoke-EditorCommand 'Explorer: Undo File Operation'
    Invoke-DevetButton $main 'Undo File Operation'
    Wait-ServerReply 'barrier' $false
    $null=Wait-DevetControl $main 'caller_before'
    Assert-ServerTrace
    Write-Output 'Verified server edit capabilities, stale and concurrent refusal, cancellation, complete approval, unsaved content and both undo paths.'
}
# The main tab is already open. other.rs is first opened, with its edited
# text, on approval. A negative count means it must still be unopened.
function Wait-GroupState([int]$mainCount,[int]$otherCount) {
    $deadline=[datetime]::UtcNow.AddSeconds(12)
    $openCount=if ($otherCount -lt 0) {1} else {2}
    $expected=$openCount+$mainCount+[Math]::Max(0,$otherCount)
    do {
        $packets=@(Get-ServerPackets)
        $sync=@($packets | Where-Object { $_.method -in 'textDocument/didOpen','textDocument/didChange' })
        if ($sync.Count -ge $expected) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {
            throw "Expected $expected open/change packets, got $($sync.Count) in $events"
        }
        Start-Sleep -Milliseconds 100
    } while ($true)
    $answers=@($packets | Where-Object { !$_.method })
    if ($sync.Count -ne $expected -or @($packets | Where-Object method -eq 'textDocument/didSave').Count -or
        $answers.Count -ne ($openCount-1)) {
        throw "Unexpected workspace edit response, save or extra LSP event in $events"
    }
    foreach ($name in 'main.rs','other.rs') {
        $primary=$name -eq 'main.rs'
        $original=if ($primary) {$mainSource} else {$otherSource}
        $edited=if ($primary) {$original.Replace('caller_before','group_caller')} else {$original.Replace('target_helper','group_target')}
        $count=if ($primary) {$mainCount} else {$otherCount}
        $updates=@($sync | Where-Object { $_.params.textDocument.uri -like "*/src/$name" })
        if ([IO.File]::ReadAllText((Join-Path $src.FullName $name)) -cne $original) {throw "Unexpected write to $name"}
        if ($updates.Count -ne ($count+1)) {throw "Expected $count change packets after opening $name, got $($updates.Count) total packets"}
        $version=$null
        for ($n=0; $n -lt $updates.Count; $n++) {
            $packet=$updates[$n]
            $doc=$packet.params.textDocument
            if ($null -eq $doc.version -or ($null -ne $version -and $doc.version -le $version)) {
                throw "Invalid version for $name at event $n"
            }
            $version=$doc.version
            if ($n -eq 0) {
                if ($packet.method -ne 'textDocument/didOpen') {throw "Missing didOpen for $name"}
                $text=$doc.text
            } else {
                if ($packet.method -ne 'textDocument/didChange' -or $packet.params.contentChanges.Count -ne 1) {
                    throw "Expected a single full change for $name at event $n"
                }
                $text=$packet.params.contentChanges[0].text
            }
            $wanted=if (($n % 2 -eq 0) -eq $primary) {$original} else {$edited}
            if ($text -cne $wanted) {throw "Unexpected text for $name at event $n in $events"}
        }
    }
}
function Test-GroupEdits {
    $apply='Apply Workspace Changes'
    Wait-ReviewText 'Language Server Edit · Update two documents'
    Wait-ReviewText '+    group_caller();'
    Wait-ReviewText '+fn group_target() {}'
    Wait-GroupState 0 -1
    Invoke-DevetButton $main $apply
    Wait-ServerReply 'group' $true
    Wait-DevetControl $main $apply -Gone
    $null=Wait-DevetControl $main 'group_caller'
    Wait-GroupState 1 0

    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'Undo in 2 Files'
    $null=Wait-DevetControl $main 'Undo This File'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Undo in 2 Files' -Gone
    $null=Wait-DevetControl $main 'group_caller'
    Wait-GroupState 1 0

    Invoke-EditorCommand 'Undo'
    Invoke-DevetButton $main 'Undo in 2 Files'
    Wait-DevetControl $main 'Undo in 2 Files' -Gone
    $null=Wait-DevetControl $main 'caller_before'
    Wait-GroupState 2 1
    Invoke-EditorCommand 'Redo'
    Invoke-DevetButton $main 'Redo in 2 Files'
    Wait-DevetControl $main 'Redo in 2 Files' -Gone
    $null=Wait-DevetControl $main 'group_caller'
    Wait-GroupState 3 2

    Invoke-EditorCommand 'Undo'
    Invoke-DevetButton $main 'Undo This File'
    Wait-DevetControl $main 'Undo in 2 Files' -Gone
    $null=Wait-DevetControl $main 'caller_before'
    Wait-GroupState 4 2
    Invoke-EditorCommand 'Redo'
    $null=Wait-DevetControl $main 'group_caller'
    Wait-DevetControl $main 'Redo in 2 Files' -Gone
    Wait-GroupState 5 2

    # Both histories are now independent. Undo each in its own tab to
    # leave the disposable workspace clean without saving either document.
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'caller_before'
    Wait-GroupState 6 2
    Invoke-EditorCommand 'Next Editor'
    $null=Wait-DevetControl $main 'Browse siblings · other.rs •'
    $null=Wait-DevetControl $main 'group_target'
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'target_helper'
    Wait-GroupState 6 3
    Write-Output 'Verified cancellation, two-document undo and redo, splitting history and independent recovery without saving.'
}
function Wait-ClosedState([int]$mainEvents,[int]$otherEvents,[switch]$Shutdown) {
    # Per-document ordering matters. The order of edits across documents does not.
    $deadline=[datetime]::UtcNow.AddSeconds(12)
    do {
        $packets=@(Get-ServerPackets)
        $sync=@($packets | Where-Object { $_.method -like 'textDocument/did*' })
        if ($sync.Count -ge ($mainEvents+$otherEvents)) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {
            throw "Missing close/reopen events (main=$mainEvents, other=$otherEvents) in $events"
        }
        Start-Sleep -Milliseconds 100
    } while ($true)
    if (@($packets | Where-Object { !$_.method }).Count -ne 1 -or
        @($sync | Where-Object { $_.params.textDocument.uri -notmatch '/src/(main|other)\.rs$' }).Count) {
        throw "Unexpected response or document in $events"
    }
    foreach ($name in 'main.rs','other.rs') {
        if ($name -eq 'main.rs') {
            $original=$mainSource
            $edited=$mainSource.Replace('caller_before','group_caller')
            $count=$mainEvents
            $sequence='open','edit','undo','edit','undo'
        } else {
            $original=$otherSource
            $edited=$otherSource.Replace('target_helper','group_target')
            $count=$otherEvents
            $sequence='open-edited','undo','close','open-edited','undo','close','open','edit','undo'
        }
        if ([IO.File]::ReadAllText((Join-Path $src.FullName $name)) -cne $original) {throw "Unexpected save to $name"}
        $updates=@($sync | Where-Object { $_.params.textDocument.uri -like "*/src/$name" })
        if ($Shutdown -and $updates.Count -eq ($count+1) -and $updates[-1].method -eq 'textDocument/didClose') {
            $sequence+='close'
            $count++
        }
        if ($updates.Count -ne $count) {
            # Only these two scripted fixture files are included in the trace.
            $trace=foreach ($update in $updates) {
                $document=$update.params.textDocument
                $body=if ($update.method -eq 'textDocument/didChange') {
                    $update.params.contentChanges[0].text
                } else {$document.text}
                "$($update.method) v$($document.version) $(ConvertTo-Json -Compress -InputObject $body)"
            }
            throw "Expected $count LSP packets for $name, got $($updates.Count) in $events`n$($trace -join [Environment]::NewLine)"
        }
        # The same server retains the last version for a closed path.
        # Reopening must not reuse a version from the previous document ID.
        $version=0
        for ($i=0; $i -lt $count; $i++) {
            $packet=$updates[$i]
            $doc=$packet.params.textDocument
            $phase=$sequence[$i]
            if ($phase -eq 'close') {
                if ($packet.method -ne 'textDocument/didClose') {throw "Expected didClose for $name at $i"}
                continue
            }
            if ($phase -like 'open*') {
                if ($packet.method -ne 'textDocument/didOpen') {throw "Expected didOpen for $name at $i"}
                $text=$doc.text
            } else {
                if ($packet.method -ne 'textDocument/didChange' -or $packet.params.contentChanges.Count -ne 1) {
                    throw "Expected a full didChange for $name at $i"
                }
                $text=$packet.params.contentChanges[0].text
            }
            $expected=if ($phase -in 'edit','open-edited') {$edited} else {$original}
            if ($text -cne $expected -or $doc.version -ne ($version+1)) {
                throw "Wrong text or version during $phase for $name at $i, expected v$($version+1), got v$($doc.version) $(ConvertTo-Json -Compress -InputObject $text)"
            }
            $version=$doc.version
        }
    }
}
function Close-OtherEditor {
    Invoke-EditorCommand 'Next Editor'
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    $null=Wait-DevetControl $main 'target_helper'
    Invoke-EditorCommand 'Close Editor'
    $null=Wait-DevetControl $main 'Browse siblings · main.rs'
    $null=Wait-DevetControl $main 'caller_before'
}
function Open-OtherEditor {
    Invoke-DevetButton $main 'Go to File (Ctrl+P)'
    $query=Wait-DevetControl $main 'Type to filter…'
    $value=$query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue('other.rs')
    # The Explorer also contains other.rs. Activate the Quick Open row
    # beneath the query, never a same-named tree item.
    $name=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,'other.rs')
    $deadline=[datetime]::UtcNow.AddSeconds(12)
    do {
        Start-Sleep -Milliseconds 120
        if ($value.Current.Value -cne 'other.rs') {continue}
        $inputRect=$query.Current.BoundingRectangle
        $center=$inputRect.X+$inputRect.Width/2
        try {
            foreach ($item in $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$name)) {
                $rect=$item.Current.BoundingRectangle
                $invoke=$null
                if ($rect.Left -lt $center -and $rect.Right -gt $center -and $rect.Top -ge ($inputRect.Bottom-1) -and
                    $item.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$invoke)) {
                    $invoke.Invoke()
                    return
                }
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] {}
    } while ([datetime]::UtcNow -lt $deadline)
    throw 'Could not open other.rs from Quick Open'
}
function Test-ClosedEdits {
    Wait-ReviewText 'Language Server Edit · Update two documents'
    Wait-GroupState 0 -1
    Invoke-DevetButton $main 'Apply Workspace Changes'
    Wait-ServerReply 'group' $true
    Wait-DevetControl $main 'Apply Workspace Changes' -Gone
    $null=Wait-DevetControl $main 'group_caller'
    Wait-GroupState 1 0
    Invoke-EditorCommand 'Undo'
    Invoke-DevetButton $main 'Undo in 2 Files'
    Wait-DevetControl $main 'Undo in 2 Files' -Gone
    Wait-GroupState 2 1
    Close-OtherEditor
    Wait-ClosedState 3 3
    foreach ($decision in 'cancel','external-change','accept') {
        Invoke-EditorCommand 'Redo'
        $null=Wait-DevetControl $main 'Redo in 2 Files'
        Wait-ReviewText 'Reopen'
        Wait-ClosedState 3 3
        if ($decision -eq 'cancel') {
            Invoke-DevetButton $main 'Cancel'
            Wait-DevetControl $main 'Redo in 2 Files' -Gone
            $null=Wait-DevetControl $main 'caller_before'
            Wait-ClosedState 3 3
        } elseif ($decision -eq 'external-change') {
            # Keep the same file identity and normalized editor text. Only
            # the saved line ending changes between preview and confirmation.
            $peer=Join-Path $src.FullName 'other.rs'
            $external=$otherSource.Replace("`n","`r`n")
            [IO.File]::WriteAllText($peer,$external)
            Invoke-DevetButton $main 'Redo in 2 Files'
            Wait-DevetControl $main 'Redo in 2 Files' -Gone
            $null=Wait-DevetControl $main 'caller_before'
            if ([IO.File]::ReadAllText($peer) -cne $external) {throw 'Redo overwrote an external edit'}
            [IO.File]::WriteAllText($peer,$otherSource)
            Wait-ClosedState 3 3
            Write-Output 'Verified rejection of an external line-ending change during redo confirmation.'
        } else {
            Invoke-DevetButton $main 'Redo in 2 Files'
            Wait-DevetControl $main 'Redo in 2 Files' -Gone
            $null=Wait-DevetControl $main 'Browse siblings · main.rs •'
            $null=Wait-DevetControl $main 'group_caller'
            Wait-ClosedState 4 4
        }
    }
    Invoke-EditorCommand 'Undo'
    Invoke-DevetButton $main 'Undo in 2 Files'
    Wait-DevetControl $main 'Undo in 2 Files' -Gone
    Wait-ClosedState 5 5
    Close-OtherEditor
    Wait-ClosedState 5 6
    Open-OtherEditor
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    $null=Wait-DevetControl $main 'target_helper'
    Wait-ClosedState 5 7
    Invoke-EditorCommand 'Redo'
    $null=Wait-DevetControl $main 'Redo in 2 Files'
    Invoke-DevetButton $main 'Redo This File'
    Wait-DevetControl $main 'Redo in 2 Files' -Gone
    $null=Wait-DevetControl $main 'group_target'
    Wait-ClosedState 5 8
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    $null=Wait-DevetControl $main 'target_helper'
    Wait-ClosedState 5 9
    Write-Output 'Verified closed-file redo cancellation, automatic and manual reopening, independent redo and clean recovery.'
}
function Wait-BackgroundState([int]$count) {
    $deadline=[datetime]::UtcNow.AddSeconds(12)
    do {
        $packets=@(Get-ServerPackets)
        $changes=@($packets | Where-Object method -eq 'textDocument/didChange')
        if ($changes.Count -ge $count) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {throw "Missing background didChange $count in $events"}
        Start-Sleep -Milliseconds 100
    } while ($true)
    $opened=@($packets | Where-Object method -eq 'textDocument/didOpen')
    $answers=@($packets | Where-Object { !$_.method })
    if ($opened.Count -ne 1 -or $opened[0].params.textDocument.uri -notlike '*/src/main.rs' -or
        $opened[0].params.textDocument.text -cne $mainSource -or $changes.Count -ne $count -or
        $answers.Count -ne [int]($count -gt 0) -or @($packets | Where-Object method -eq 'textDocument/didSave').Count) {
        throw "Expected only the original Rust session, $count change(s) and no saves in $events"
    }
    $doc=$opened[0].params.textDocument
    $version=$doc.version
    for ($i=0; $i -lt $changes.Count; $i++) {
        $update=$changes[$i].params
        $expected=if ($i -eq 0) {$mainSource.Replace('caller_before','background_call')} else {$mainSource}
        if ($update.textDocument.uri -cne $doc.uri -or $update.textDocument.version -le $version -or
            $update.contentChanges.Count -ne 1 -or $update.contentChanges[0].text -cne $expected) {
            throw "Unexpected background edit or version at didChange $i"
        }
        $version=$update.textDocument.version
    }
    if ([IO.File]::ReadAllText((Join-Path $src.FullName 'main.rs')) -cne $mainSource -or
        [IO.File]::ReadAllText($noteFile) -cne 'note_remains_active') {throw 'A background edit unexpectedly changed a disk file'}
}
function Test-BackgroundEdits {
    Invoke-DevetButton $main 'Go to File (Ctrl+P)'
    $query=Wait-DevetControl $main 'Type to filter…'
    $inputValue=$query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $inputValue.SetValue('note.txt')
    $deadline=[datetime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 100
        if ([datetime]::UtcNow -gt $deadline) {throw 'Quick Open did not filter files'}
    } while ($inputValue.Current.Value -cne 'note.txt')
    Invoke-DevetButton $main 'note.txt'
    $null=Wait-DevetControl $main 'Browse siblings · note.txt'
    $null=Wait-DevetControl $main 'note_remains_active'
    Wait-BackgroundState 0
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'background-ready'),'go')
    Wait-ReviewText 'Language Server Edit · Edit background Rust file'
    Wait-ReviewText '+    background_call();'
    Wait-BackgroundState 0
    Invoke-DevetButton $main 'Apply Workspace Changes'
    Wait-ServerReply 'background' $true
    Wait-DevetControl $main 'Apply Workspace Changes' -Gone
    Wait-BackgroundState 1
    $null=Wait-DevetControl $main 'Browse siblings · note.txt'
    $null=Wait-DevetControl $main 'note_remains_active'
    Wait-DevetControl $main 'background_call' -Gone
    Invoke-EditorCommand 'Next Editor'
    $null=Wait-DevetControl $main 'Browse siblings · main.rs •'
    $null=Wait-DevetControl $main 'background_call'
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'caller_before'
    Wait-DevetControl $main 'background_call' -Gone
    Wait-BackgroundState 2
    Write-Output 'Verified a versioned background Rust edit, unchanged plain-text foreground tab, undo and both disk originals.'
}
function Wait-PathState([int]$moves,[switch]$Shutdown) {
    $files='main.rs','renamed.rs'
    $active=$files[$moves%2]
    $absent=$files[1-($moves%2)]
    if (!$Shutdown) {
        $null=Wait-DevetControl $main "Browse siblings · $active"
        $null=Wait-DevetControl $main 'caller_before'
    }
    $expectedCount=1+2*$moves
    $deadline=[datetime]::UtcNow.AddSeconds(12)
    do {
        $sync=@(Get-ServerPackets | Where-Object { $_.method -like 'textDocument/did*' })
        if ($sync.Count -ge $expectedCount) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {
            throw "Missing path notifications for $active after $moves moves in $events"
        }
        Start-Sleep -Milliseconds 100
    } while ($true)
    if ($Shutdown -and $sync.Count -eq ($expectedCount+1)) { $expectedCount++ }
    if ($sync.Count -ne $expectedCount) {
        throw "Unexpected path notification count after $moves moves in $events, got $($sync.method -join ', ')"
    }
    # Each move closes the old URI before opening the new one. The server
    # tracks versions per URI even after a close. No didChange or didSave.
    for ($i=0; $i -lt $sync.Count; $i++) {
        $packet=$sync[$i]
        $doc=$packet.params.textDocument
        $file=$files[($i -shr 1)%2]
        $version=1+($i -shr 2)
        $method=if ($i%2) {'textDocument/didClose'} else {'textDocument/didOpen'}
        if ($packet.method -cne $method -or $doc.uri -cnotlike "*/src/$file" -or
            ($i%2 -eq 0 -and ($doc.version -ne $version -or $doc.text -cne $mainSource))) {
            throw "Unexpected path event $i in $events, expected $method for $file v$version, got $(ConvertTo-Json -Depth 8 -Compress -InputObject $packet)"
        }
    }
    $path=Join-Path $src.FullName $active
    if ((Test-Path -LiteralPath (Join-Path $src.FullName $absent)) -or
        [Convert]::ToBase64String([IO.File]::ReadAllBytes($path)) -cne [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($mainSource)) -or
        [IO.File]::ReadAllText((Join-Path $src.FullName 'other.rs')) -cne $otherSource) {
        throw "Unexpected disk state after $moves moves in $src"
    }
}
function Test-PathEdits {
    Wait-PathState 0
    Invoke-EditorCommand 'Quick Fix and Code Actions…'
    Invoke-DevetButton $main 'Move active source file'
    $null=Wait-DevetControl $main 'Apply Workspace Changes'
    Wait-ReviewText 'Rename · src\main.rs → src\renamed.rs'
    Invoke-DevetButton $main 'Apply Workspace Changes'
    Wait-DevetControl $main 'Apply Workspace Changes' -Gone
    $moves=1
    Wait-PathState $moves
    foreach ($command in 'Undo','Redo') {
        $button="$command File Operation"
        $pair=if ($command -eq 'Undo') {'src/renamed.rs → src/main.rs'} else {'src/main.rs → src/renamed.rs'}
        foreach ($approve in $false,$true) {
            Invoke-EditorCommand $command
            $null=Wait-DevetControl $main $button
            Wait-ReviewText $pair 'Also change unsaved text'
            if ($approve) {
                Invoke-DevetButton $main $button
                $moves++
            } else {
                Invoke-DevetButton $main 'Cancel'
            }
            Wait-DevetControl $main $button -Gone
            Wait-PathState $moves
        }
    }
    Write-Output 'Verified editor rename undo and redo, cancellation, unchanged disk bytes and per-URI close/open versions.'
}
function Write-ResourceChecks([string]$stage) {
    # Snapshot the live tree without toggling or restoring any selection.
    $kind=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty,[System.Windows.Automation.ControlType]::CheckBox)
    $states=foreach ($row in $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$kind)) {
        try {
            $toggle=$null
            if ($row.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern,[ref]$toggle)) {
                "$($row.Current.Name)=$($toggle.Current.ToggleState)"
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] { '<replaced>' }
    }
    Write-Output "Resource selection [$stage] $($states -join ', ')"
}
# Every accepted step toggles the same three buffers. Ordering between paths
# is unspecified, but each path must close before reopening at a new version.
function Wait-ResourceState([int]$steps,[switch]$Shutdown) {
    $expectedCount=1+3*$steps+[Math]::Max(0,$steps-1)
    $deadline=[datetime]::UtcNow.AddSeconds(12)
    do {
        $sync=@(Get-ServerPackets | Where-Object { $_.method -like 'textDocument/did*' })
        if ($sync.Count -ge $expectedCount) {break}
        if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {
            throw "Expected $expectedCount document events after $steps resource changes, got $($sync.Count) in $events"
        }
        Start-Sleep -Milliseconds 100
    } while ($true)
    if (@($sync | Where-Object { $_.params.textDocument.uri -notmatch '/src/(main|moved|generated|other)\.rs$' }).Count) {
        throw "Temporary, excluded or unknown URI reached the language service in $events"
    }
    $contents=@{
        'main.rs'=$mainSource
        'other.rs'=$otherSource
        'moved.rs'="fn moved_helper() {}`n"
        'generated.rs'="fn generated() {}`n"
    }
    foreach ($name in $contents.Keys) {
        $packets=@($sync | Where-Object { $_.params.textDocument.uri -like "*/src/$name" })
        $count=switch ($name) {
            'main.rs' { $steps+1 }
            'other.rs' { [Math]::Max(0,$steps-1) }
            default { $steps }
        }
        $open=$name -eq 'main.rs' -or $count%2 -eq 1
        # The last close is optional when the entire server shuts down.
        $lastClose=$Shutdown -and $open -and $packets.Count -eq ($count+1) -and $packets[-1].method -eq 'textDocument/didClose'
        if (!$lastClose -and $packets.Count -ne $count) {
            $foreground=[DevetWindowProbe]::IsForeground($child.Id)
            $updates=foreach ($packet in $packets) {
                $doc=$packet.params.textDocument
                $text=if ($packet.method -eq 'textDocument/didChange') {
                    $packet.params.contentChanges[0].text
                } else { $doc.text }
                "$($packet.method) v$($doc.version) $(ConvertTo-Json -Compress -InputObject $text)"
            }
            throw "Expected $count packets for $name after $steps resource changes, got $($packets.Count) in $events, foreground at check=$foreground`n$($updates -join [Environment]::NewLine)"
        }
        $version=0
        for ($i=0; $i -lt $count; $i++) {
            $packet=$packets[$i]
            $doc=$packet.params.textDocument
            $expected=$contents[$name]
            if ($name -eq 'main.rs' -and $i -gt 0) {
                if ($packet.method -ne 'textDocument/didChange' -or $packet.params.contentChanges.Count -ne 1) {
                    throw "Expected a full change for $name at $i in $events"
                }
                if ($i%2) { $expected=$mainSource.Replace('caller_before','generated') }
                $actual=$packet.params.contentChanges[0].text
            } elseif ($i%2) {
                if ($packet.method -ne 'textDocument/didClose') {throw "Expected close for $name at $i in $events"}
                continue
            } else {
                if ($packet.method -ne 'textDocument/didOpen') {throw "Expected open for $name at $i in $events"}
                $actual=$doc.text
            }
            $version++
            if ($expected -cne $actual -or $doc.version -ne $version) {
                throw "Unexpected $name text or version at $i in $events, expected v$version, got v$($doc.version) $(ConvertTo-Json -Compress -InputObject $actual)"
            }
        }
    }
}
function Test-ResourceEdits {
    $file=Join-Path $src.FullName 'main.rs'
    $old=Join-Path $src.FullName 'other.rs'
    $new=Join-Path $src.FullName 'moved.rs'
    $added=Join-Path $src.FullName 'generated.rs'
    $original=[IO.File]::ReadAllText($file)
    $helper=[IO.File]::ReadAllText($old)
    function Assert-ResourceFiles([bool]$applied) {
        $deadline=[datetime]::UtcNow.AddSeconds(12)
        while ([IO.File]::Exists($old) -eq $applied -or [IO.File]::Exists($new) -ne $applied -or [IO.File]::Exists($added) -ne $applied) {
            if ($child.HasExited -or [datetime]::UtcNow -gt $deadline) {throw "File operations did not reach applied=$applied"}
            Start-Sleep -Milliseconds 120
        }
        foreach ($name in 'intermediate.rs','excluded.rs') {
            if ([IO.File]::Exists((Join-Path $src.FullName $name))) {throw "Unexpected workspace file $name"}
        }
        $module=if ($applied) {$new} else {$old}
        if ([IO.File]::ReadAllText($module) -cne $helper -or [IO.File]::ReadAllText($file) -cne $original -or
            ($applied -and [IO.File]::ReadAllText($added).Length -ne 0)) {throw 'Buffer change unexpectedly written to disk'}
    }
    Invoke-EditorCommand 'Quick Fix and Code Actions…'
    Invoke-DevetButton $main 'Remove helper file'
    $null=Wait-DevetControl $main 'Apply Workspace Changes'
    $trash=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
        ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '*Move to Trash*other.rs*' })
    if (!$trash.Count) {throw 'Missing explicit recycle operation in file review'}
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Apply Workspace Changes' -Gone
    Assert-ResourceFiles $false
    Wait-ResourceState 0
    foreach ($approve in $false,$true) {
        Invoke-EditorCommand 'Quick Fix and Code Actions…'
        Invoke-DevetButton $main 'Extract helper file'
        $null=Wait-DevetControl $main 'Apply Workspace Changes'
        Assert-ResourceFiles $false
        $sourceRow=Wait-DevetControl $main 'src\other.rs'
        if ($sourceRow.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -ne 'Off') {
            throw 'A file with a confirmation-required rename must start unchecked'
        }
        Set-ReviewCheck 'src\other.rs' 'On'
        # TogglePattern can report the requested state before the model has
        # accepted the edit. Require each regenerated diff before the next
        # toggle; never repair or retry a lost selection behind the test.
        Wait-ReviewText '+fn moved_helper'
        Write-ResourceChecks 'after including move'
        Set-ReviewCheck 'src\excluded.rs' 'Off'
        Wait-ReviewText '+fn moved_helper' 'excluded.rs'
        Write-ResourceChecks 'after excluding creation'
        Set-ReviewCheck 'Ln 3, Col 5' 'Off'
        Wait-ReviewText '+fn moved_helper' 'excluded_call'
        Write-ResourceChecks "file grouping, approve=$approve"
        if (!$approve) {
            Invoke-DevetButton $main 'Group Changes By Type'
            $null=Wait-DevetControl $main 'Group Changes By File'
            Write-ResourceChecks 'type grouping before collapse'
            Invoke-DevetButton $main 'Collapse Move helper module'
            Wait-DevetControl $main 'Collapse Move helper module' -Gone
            Invoke-DevetButton $main 'Expand Move helper module'
            Wait-DevetControl $main 'Expand Move helper module' -Gone
            $null=Wait-DevetControl $main 'Collapse Move helper module'
            Write-ResourceChecks 'type grouping after collapse and expand'
            Invoke-DevetButton $main 'Group Changes By File'
            $null=Wait-DevetControl $main 'Group Changes By Type'
            Write-ResourceChecks 'file grouping before source diff'
            Write-Output 'Restored file grouping. Opening source diff.'
            Invoke-DevetButton $main 'Open Diff for src\other.rs'
            $null=Wait-DevetControl $main 'Back to Refactor Preview'
            $single=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
                ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '*moved_helper*' -and $_ -like '*target_helper*' })
            if (!$single.Count -or $single[0] -like '*generated.rs*') {throw 'Incorrect selected resource diff'}
            Invoke-DevetButton $main 'Back to Refactor Preview'
            $null=Wait-DevetControl $main 'Apply Workspace Changes'
            Write-ResourceChecks 'after source diff, before generated diff'
            Invoke-DevetButton $main 'Open Diff for src\generated.rs'
            $null=Wait-DevetControl $main 'Close Diff Tab src\generated.rs'
            Wait-ReviewText '+fn generated()' 'moved_helper'
            Select-ReviewButton 'Show Diff Tab src\other.rs'
            Wait-ReviewText '+fn moved_helper' 'fn generated()'
            Invoke-DevetButton $main 'Close Diff Tab src\other.rs'
            Wait-DevetControl $main 'Show Diff Tab src\other.rs' -Gone
            Wait-ReviewText '+fn generated()' 'moved_helper'
            Invoke-DevetButton $main 'Close Diff Tab src\generated.rs'
            $null=Wait-DevetControl $main 'Apply Workspace Changes'
            Wait-DevetControl $main 'Back to Refactor Preview' -Gone
            Write-ResourceChecks 'after closing both diff tabs'
        }
        # The command row and the rebuilt preview can be exposed in different UIA updates.
        $deadline=[datetime]::UtcNow.AddSeconds(16)
        do {
            $summary=@()
            try {
                $summary=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
                    ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '*moved_helper*' -or $_ -like '*generated.rs*' })
            } catch [System.Windows.Automation.ElementNotAvailableException] {}
            $body=@($summary | Where-Object { $_ -like '*Move helper module*' -and $_ -like '*moved_helper*' -and $_ -like '*generated.rs*' })
            if ($body.Count -and !($body -like '*excluded*')) {break}
            if ([datetime]::UtcNow -gt $deadline) {throw "Selected resource preview and checked rows disagree: $summary"}
            Start-Sleep -Milliseconds 120
        } while ($true)
        if (!$approve) {
            Invoke-DevetButton $main 'Cancel'
            Wait-DevetControl $main 'Apply Workspace Changes' -Gone
            Assert-ResourceFiles $false
            Wait-ResourceState 0
        } else {
            Invoke-DevetButton $main 'Apply Workspace Changes'
            Wait-DevetControl $main 'Apply Workspace Changes' -Gone
            Assert-ResourceFiles $true
            $null=Wait-DevetControl $main 'generated'
        }
    }
    $steps=1
    Wait-ResourceState $steps
    foreach ($command in 'Undo','Redo') {
        $redo=$command -eq 'Redo'
        $button="$command File Operation"
        foreach ($approve in $false,$true) {
            Invoke-EditorCommand $command
            $null=Wait-DevetControl $main $button
            Wait-ReviewText 'Also change unsaved text'
            Assert-ResourceFiles (!$redo)
            Wait-ResourceState $steps
            if ($approve) {
                Invoke-DevetButton $main $button
                $steps++
            } else {
                Invoke-DevetButton $main 'Cancel'
            }
            Wait-DevetControl $main $button -Gone
            $applied=$steps%2 -eq 1
            Assert-ResourceFiles $applied
            $null=Wait-DevetControl $main $(if ($applied) {'Browse siblings · main.rs •'} else {'Browse siblings · main.rs'})
            $null=Wait-DevetControl $main $(if ($applied) {'generated'} else {'caller_before'})
            Wait-ResourceState $steps
        }
    }
    Write-Output 'Verified editor Undo and Redo with cancellation, independent file checks and unsaved buffers.'
    foreach ($redo in $false,$true,$false) {
        if ($redo) {
            Invoke-EditorCommand 'Explorer: Redo File Operation'
        } else {
            Invoke-EditorCommand 'Explorer: Undo File Operation'
            Invoke-DevetButton $main 'Undo File Operation'
        }
        Assert-ResourceFiles $redo
        $null=Wait-DevetControl $main $(if ($redo) {'generated'} else {'caller_before'})
        $steps++
        Wait-ResourceState $steps
    }
    Write-Output 'Verified selective file changes, delete cancellation, rename chain, grouped undo and redo, and LSP buffer contents.'
}
function Test-CodeActionPreview {
    $file=Join-Path $src.FullName 'main.rs'
    $original=[IO.File]::ReadAllText($file)
    Invoke-EditorCommand 'Rename Symbol'
    $null=Wait-DevetControl $main 'Preview Rename'
    $query=Wait-DevetControl $main 'Type to filter…'
    $query.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('renamed_main')
    $null=Wait-DevetControl $main 'main  →  renamed_main'
    Invoke-DevetButton $main 'Preview Rename'
    $null=Wait-DevetControl $main 'Apply Rename'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Apply Rename' -Gone
    if ([IO.File]::ReadAllText($file) -cne $original) { throw 'Rename preview wrote to disk.' }
    foreach ($resolved in $false,$true) {
        Invoke-EditorCommand 'Quick Fix and Code Actions…'
        if ($resolved) {
            Invoke-DevetButton $main 'Resolve helper change'
        } else {
            Invoke-DevetButton $main 'Preview Replace helper'
        }
        $null=Wait-DevetControl $main 'Apply Code Action'
        if ($resolved) {
            $marked=Wait-DevetControl $main 'Ln 2, Col 5'
            if ($marked.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -ne 'Off') {throw 'Confirmation-required edit was selected automatically.'}
            Write-Output 'Verified unchecked annotation. Testing category controls.'
            Invoke-DevetButton $main 'Group Changes By Type'
            $null=Wait-DevetControl $main 'Group Changes By File'
            Invoke-DevetButton $main 'Collapse Review call site'
            $null=Wait-DevetControl $main 'Expand Review call site'
            Wait-DevetControl $main 'Ln 2, Col 5' -Gone
            Set-ReviewCheck 'Review call site' 'On'
            Write-Output 'Selected the collapsed category. Restoring its children.'
            Invoke-DevetButton $main 'Expand Review call site'
            $null=Wait-DevetControl $main 'Ln 2, Col 5'
            Invoke-DevetButton $main 'Group Changes By File'
            $null=Wait-DevetControl $main 'Group Changes By Type'
            Invoke-DevetButton $main 'Collapse src\main.rs'
            Wait-DevetControl $main 'Ln 3, Col 5' -Gone
            Invoke-DevetButton $main 'Expand src\main.rs'
            $null=Wait-DevetControl $main 'Collapse src\main.rs'
            Invoke-DevetButton $main 'Open Diff for Ln 2, Col 5'
            $null=Wait-DevetControl $main 'Back to Refactor Preview'
            Wait-DevetControl $main 'Apply Code Action' -Gone
            $single=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
                ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '*Ln 2, Col 5*' -and $_ -like '*caller_after_fix*' })
            if (!$single.Count -or $single[0] -like '*exclude_this_file*' -or $single[0] -notlike '*caller_before*') {
                throw 'Focused diff must show the original and replacement, and exclude other files.'
            }
            $null=Wait-DevetControl $main 'Show Diff Tab src\main.rs'
            Select-ReviewButton 'Show All Changes'
            $null=Wait-DevetControl $main 'All · 1'
            Invoke-DevetButton $main 'Back to Refactor Preview'
            $null=Wait-DevetControl $main 'Apply Code Action'
            Invoke-DevetButton $main 'Open Diff for src\other.rs'
            Wait-ReviewText '+fn exclude_this_file' 'caller_after_fix'
            Select-ReviewButton 'Show Diff Tab src\main.rs'
            Wait-ReviewText '+    caller_after_fix' 'exclude_this_file'
            Invoke-DevetButton $main 'Back to Refactor Preview'
            $null=Wait-DevetControl $main 'Apply Code Action'
        }
        $texts=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
            ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '*caller_after_fix*' -and $_ -like '*caller_before*' })
        if (!$texts.Count -or ($resolved -and $texts[0] -notlike '*Review call site*')) {
            throw 'The preview did not show both versions or required confirmation.'
        }
        if ([IO.File]::ReadAllText($file) -cne $original) { throw 'Preview modified the source file.' }
        if (!$resolved) {
            Invoke-DevetButton $main 'Cancel'
            Wait-DevetControl $main 'Apply Code Action' -Gone
            $null=Wait-DevetControl $main 'caller_before'
            Wait-DevetControl $main 'caller_after_fix' -Gone
        } else {
            Set-ReviewCheck 'All edits' 'Off'
            if ((Wait-DevetControl $main 'Apply Code Action').Current.IsEnabled) {throw 'Empty selection can be accepted.'}
            Set-ReviewCheck 'All edits' 'On'
            Set-ReviewCheck 'src\other.rs' 'Off'
            Set-ReviewCheck 'Ln 3, Col 5' 'Off'
            $mainRow=Wait-ReviewCheckbox 'src\main.rs'
            if ($mainRow.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -ne 'Indeterminate') {
                throw 'Expected partially selected main.rs.'
            }
            $diff=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
                ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '*Review call site*' -and $_ -like '*caller_after_fix*' })
            if (!$diff.Count -or $diff[0] -like '*exclude_this*') {throw 'Diff and selection disagree.'}
            Invoke-DevetButton $main 'Apply Code Action'
            Wait-DevetControl $main 'Apply Code Action' -Gone
            $null=Wait-DevetControl $main 'caller_after_fix'
            if ([IO.File]::ReadAllText($file) -cne $original) { throw 'Confirmation wrote directly to disk.' }
            Invoke-EditorCommand 'Undo'
            $null=Wait-DevetControl $main 'caller_before'
            Wait-DevetControl $main 'caller_after_fix' -Gone
        }
    }
    $packets=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $queried=@($packets | Where-Object method -eq 'textDocument/codeAction')
    $changed=@($packets | Where-Object method -eq 'textDocument/didChange')
    if ($queried.Count -ne 2 -or @($packets | Where-Object method -eq 'codeAction/resolve').Count -ne 1 -or
        @($packets | Where-Object method -eq 'textDocument/rename').Count -ne 1 -or
        @($packets | Where-Object { $_.method -eq 'textDocument/didOpen' -and $_.params.textDocument.uri -like '*/other.rs' }).Count -or
        $changed.Count -ne 2 -or $changed[0].params.contentChanges[0].text -cne $original.Replace('caller_before','caller_after_fix') -or
        $changed[-1].params.contentChanges[0].text -cne $original) {
        throw 'Unexpected code action request, resolution or change sequence.'
    }
    Write-Output 'Verified rename preview, cancellation, required confirmation, grouping, folding, single-file diff, file and edit selection, unsaved application and undo.'
}
function Test-ParameterHints {
    foreach ($split in @($false,$true)) {
        if ($split) {
            Invoke-EditorCommand 'Split Editor Right'
            Wait-DevetControl $main 'Editor Hover' -Gone
        }
        Invoke-EditorCommand 'Show Parameter Hints'
        $card=Wait-DevetControl $main 'Editor Hover'
        $null=Wait-DevetControl $card 'Signature · 2/2'
        $null=Wait-DevetControl $card 'Parameter: value'
        $null=Wait-DevetControl $card 'Preview argument'
        $null=Wait-DevetControl $card 'value'
        $null=Wait-DevetControl $main 'value, Preview argument, hint'
        Invoke-DevetButton $card 'Previous Signature'
        $null=Wait-DevetControl $card 'Signature · 1/2'
        Wait-DevetControl $main 'value, Preview argument, hint' -Gone
        Invoke-DevetButton $card 'Next Signature'
        $null=Wait-DevetControl $card 'Signature · 2/2'
        $null=Wait-DevetControl $main 'value, Preview argument, hint'
        Wait-DevetControl $main 'Type to filter…' -Gone
        Write-Output "Verified signature in editor (split=$split)."
        if ($split) {
            $null=Wait-DevetControl $main 'Right code input'
            $filter=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,'caller_before')
            $locations=@($main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$filter) | ForEach-Object { $_.Current.BoundingRectangle.Left } | Sort-Object -Unique)
            if ($locations.Count -lt 2 -or $card.Current.BoundingRectangle.Left -lt $locations[0]+($locations[-1]-$locations[0])/2) {
                throw "Signature missing on active split, columns $locations"
            }
        }
    }
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $hints=@($requests | Where-Object method -eq 'textDocument/signatureHelp')
    if ($hints.Count -ne 2) {throw "Unexpected number of signature requests $($hints.Count)"}
    foreach ($packet in $hints) {
        $p=$packet.params
        if ($p.textDocument.uri -notlike '*/src/main.rs' -or $p.position.line -ne 0 -or $p.position.character -ne 0 -or $p.context.triggerKind -ne 1 -or $p.context.isRetrigger) {
            throw 'Unexpected signature document, position or trigger'
        }
    }
    Write-Output 'Verified non-modal parameter hints in the main editor and active right split.'
}
function Test-DefinitionHover {
    Invoke-EditorCommand 'Show Definition Preview Hover'
    $null=Wait-DevetControl $main 'Definition · src/other.rs'
    $null=Wait-DevetControl $main 'fn target_helper() {}'
    $null=Wait-DevetControl $main 'Browse siblings · main.rs'
    Wait-DevetControl $main 'References Peek' -Gone
    Write-Output 'Verified the full definition range in a hover over the original source.'
    [IO.File]::WriteAllText((Join-Path $dir.FullName 'multiple'),'yes')
    Invoke-EditorCommand 'Show Definition Preview Hover'
    $null=Wait-DevetControl $main 'Click to show 2 definitions.'
    Wait-DevetControl $main 'Definition · src/other.rs' -Gone
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $opened=@($requests | Where-Object method -eq 'textDocument/didOpen')
    $definitions=@($requests | Where-Object method -eq 'textDocument/definition')
    if ($opened.Count -ne 1 -or $definitions.Count -ne 2 -or
        $definitions[1].params.textDocument.uri -notlike '*/src/main.rs' -or
        $definitions[1].params.position.line -ne 0 -or $definitions[1].params.position.character -ne 0) {
        throw 'Unexpected cursor move, query count or target editor activation'
    }
    Invoke-EditorCommand 'Peek Definition'
    Wait-DevetControl $main 'Click to show 2 definitions.' -Gone
    $peek=Wait-DevetControl $main 'References Peek'
    $null=Wait-DevetControl $peek '2 of 2 · 2 files'
    Invoke-DevetButton $peek 'Close References Peek'
    Wait-DevetControl $main 'References Peek' -Gone
    Write-Output 'Verified multiple results, unchanged caret and handoff to Peek Definition.'
}
function Test-SymbolNavigation {
    $null=Wait-DevetControl $main 'Show usages, line 1'
    Invoke-EditorCommand 'Go to Definition'
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    Wait-DevetControl $main 'References Peek' -Gone
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $refs=@($requests | Where-Object method -eq 'textDocument/references')
    if ($refs.Count -ne 2 -or $refs[0].params.context.includeDeclaration -ne $true -or
        $refs[1].params.context.includeDeclaration -ne $false -or
        $refs[1].params.textDocument.uri -notlike '*/src/main.rs') {
        throw 'Expected a self-definition to start a compact references query'
    }
    Write-Output 'Verified asynchronous alternative command and compact declaration retry.'
    Invoke-EditorCommand 'Go to Implementations'
    $null=Wait-DevetControl $main 'Symbol 1 of 2, F12 for next'
    $null=Wait-DevetControl $main 'Browse siblings · main.rs'
    Invoke-EditorCommand 'Go to Next Symbol from Result'
    $null=Wait-DevetControl $main 'Symbol 2 of 2, F12 for next'
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    Invoke-EditorCommand 'Cancel Symbol Navigation'
    Wait-DevetControl $main 'Symbol 2 of 2, F12 for next' -Gone
    Write-Output 'Verified goto, cross-file next and cancellation.'
    Invoke-EditorCommand 'Go to Type Definition'
    $null=Wait-DevetControl $main 'Browse siblings · main.rs'
    $peek=Wait-DevetControl $main 'References Peek'
    $null=Wait-DevetControl $peek 'Type Definitions'
    $null=Wait-DevetControl $peek '1 of 2 · 2 files'
    $null=Wait-DevetControl (Wait-DevetControl $peek 'Reference Preview') 'caller_before'
    Invoke-DevetButton $main 'Close References Peek'
    Wait-DevetControl $main 'References Peek' -Gone
    Write-Output 'Verified gotoAndPeek in the destination editor.'
    Invoke-DevetButton $main 'Show usages, line 1'
    $peek=Wait-DevetControl $main 'References Peek'
    $null=Wait-DevetControl $peek 'Locations'
    $null=Wait-DevetControl (Wait-DevetControl $peek 'Reference Preview') 'target_helper'
    Invoke-DevetButton $main 'Open Reference'
    Wait-DevetControl $main 'References Peek' -Gone
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    if (@($requests | Where-Object method -eq 'textDocument/references').Count -ne 2) {
        throw 'CodeLens must use its supplied locations without another language server request'
    }
    Write-Output 'Verified CodeLens arguments and direct target preview.'
}
function Test-EditableReference {
    $title='Ln 1, Col 4 · Peek'
    if ($Hierarchy) {
        if ($TypeHierarchy) {
            Invoke-EditorCommand 'Show Type Hierarchy'
            $null=Wait-DevetControl $main 'Subtypes of main'
            $null=Wait-DevetControl $main 'src/other.rs  ·  1:4'
            Invoke-DevetButton $main 'Switch direction (Tab)'
            $null=Wait-DevetControl $main 'Supertypes of main'
            $null=Wait-DevetControl $main 'src/other.rs  ·  2:4'
            Invoke-DevetButton $main 'Switch direction (Tab)'
            $null=Wait-DevetControl $main 'src/other.rs  ·  1:4'
        } else {
            Invoke-EditorCommand 'Show Call Hierarchy'
            $null=Wait-DevetControl $main '1 / 2'
            $null=Wait-DevetControl (Wait-DevetControl $main 'Hierarchy Preview') 'target_helper'
            Invoke-DevetButton $main 'Next call site (F4)'
            $null=Wait-DevetControl $main '2 / 2'
            Invoke-DevetButton $main 'Previous call site (Shift+F4)'
            $null=Wait-DevetControl $main '1 / 2'
        }
        $preview=Wait-DevetControl $main 'Hierarchy Preview'
        $null=Wait-DevetControl $preview 'target_helper'
        $toggle=Wait-DevetControl $main 'Toggle Hierarchy Focus'
        $toggle.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
        $title='Ln 1, Col 4 · Hierarchy'
    } else {
        Invoke-EditorCommand 'Peek Definition'
        $preview=Wait-DevetControl $main 'Reference Preview'
        $null=Wait-DevetControl $preview 'target_helper'
        Invoke-DevetButton $main 'Toggle Peek Focus'
    }
    # The status label is a child of Go to Line. It has no separate hit
    # rectangle. Wait for its text before sending input to the test window.
    $label=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty,$title)
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    while (!$main.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$label)) {
        if ($child.HasExited -or [DateTime]::UtcNow -gt $deadline) {throw 'Preview caret did not reach the reference'}
        Start-Sleep -Milliseconds 100
    }
    $other=Join-Path $src.FullName 'other.rs'
    $before=[IO.File]::ReadAllText($other)
    $changed=$before.Replace('target_helper','arget_helper')
    if ($Completion) {
        Invoke-EditorCommand 'Show Hover Information'
        $helpCard=Wait-DevetControl $preview 'Editor Hover'
        $null=Wait-DevetControl $helpCard 'Preview target warning'
        $null=Wait-DevetControl $helpCard 'Preview documentation'
        Invoke-EditorCommand 'Show Parameter Hints'
        # The palette can close and remount the help group between queries.
        # Wait on the persistent preview before resolving the new group.
        $null=Wait-DevetControl $preview 'Signature · 2/2'
        $helpCard=Wait-DevetControl $preview 'Editor Hover'
        $null=Wait-DevetControl $helpCard 'Parameter: value'
        $null=Wait-DevetControl $helpCard 'Preview argument'
        $null=Wait-DevetControl $helpCard 'value'
        Invoke-DevetButton $helpCard 'Previous Signature'
        $null=Wait-DevetControl $helpCard 'Signature · 1/2'
        Invoke-DevetButton $helpCard 'Next Signature'
        $null=Wait-DevetControl $helpCard 'Signature · 2/2'
        Write-Output 'Verified preview diagnostics, documentation and active signature.'
        Invoke-EditorCommand 'Trigger Completion'
        Wait-DevetControl $preview 'Editor Hover' -Gone
        $popup=Wait-DevetControl $preview 'Embedded Suggestions'
        $item=Wait-DevetControl $popup 'Preview replacement'
        $item.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    } else {
        [DevetTestPointer]::DeleteKey($main.Current.NativeWindowHandle,$child.Id)
    }
    $null=Wait-DevetControl $preview 'arget_helper'
    $null=Wait-DevetControl $main 'Browse siblings · main.rs'
    if ([IO.File]::ReadAllText($other) -cne $before) {throw 'Unexpected early save'}
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $preview 'target_helper'
    Invoke-EditorCommand 'Redo'
    $null=Wait-DevetControl $preview 'arget_helper'
    Invoke-EditorCommand 'Save'
    $deadline=[DateTime]::UtcNow.AddSeconds(10)
    while ([IO.File]::ReadAllText($other) -cne $changed) {
        if ([DateTime]::UtcNow -gt $deadline) {throw 'Save did not write the preview buffer'}
        Start-Sleep -Milliseconds 100
    }
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $opened=@($requests | Where-Object { $_.method -eq 'textDocument/didOpen' -and $_.params.textDocument.uri -like '*/src/other.rs' })
    if (!$opened.Count -or $opened[-1].params.textDocument.text -cne $before) {throw 'Expected original preview document before editing'}
    if ($Completion) {
        foreach($method in 'textDocument/hover','textDocument/signatureHelp') {
            $helpRequests=@($requests | Where-Object { $_.method -eq $method -and $_.params.textDocument.uri -like '*/src/other.rs' -and
                $_.params.position.line -eq 0 -and $_.params.position.character -eq 3 })
            if (!$helpRequests.Count) {throw "Missing preview request at expected position for $method"}
        }
        $queries=@($requests | Where-Object method -eq 'textDocument/completion')
        $semantic=@($requests | Where-Object { $_.method -eq 'textDocument/semanticTokens/full' -and $_.params.textDocument.uri -like '*/src/other.rs' })
        if ($queries.Count -ne 1 -or $queries[0].params.textDocument.uri -notlike '*/src/other.rs' -or
            $queries[0].params.position.line -ne 0 -or $queries[0].params.position.character -ne 3 -or !$semantic.Count) {
            throw 'Incorrect completion position, document or missing semantic query'
        }
    }
    Write-Output 'Verified preview key input, undo, redo, explicit save and one LSP buffer.'
    if ($Hierarchy) {
        Invoke-DevetButton $main 'Open preview location (Enter)'
        Wait-DevetControl $main 'Hierarchy Preview' -Gone
    } else {
        Invoke-DevetButton $main 'Open Reference'
        Wait-DevetControl $main 'References Peek' -Gone
    }
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    $null=Wait-DevetControl $main 'arget_helper'
    Invoke-EditorCommand 'Undo'
    $null=Wait-DevetControl $main 'target_helper'
    Invoke-EditorCommand 'Redo'
    $null=Wait-DevetControl $main 'arget_helper'
    $deadline=[DateTime]::UtcNow.AddSeconds(10)
    do {
        $packets=@(Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.params.textDocument.uri -like '*/src/other.rs' -and $_.method -match '^textDocument/did' })
        $closed=0
        for ($i=0;$i -lt $packets.Count;$i++) {
            if ($packets[$i].method -eq 'textDocument/didClose') {$closed=$i+1}
        }
        $packets=@($packets | Select-Object -Skip $closed)
        if ($packets.Count -ge 7) {break}
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    $mainChanges=@(Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.params.textDocument.uri -like '*/src/main.rs' -and $_.method -eq 'textDocument/didChange' })
    if ($mainChanges.Count -ne 0) {throw 'Source file changed during preview editing'}
    $order=($packets.method -replace '^textDocument/','') -join ','
    if ($order -ne 'didOpen,didChange,didChange,didChange,didSave,didChange,didChange') {throw "Unexpected LSP messages $order"}
    $version=$packets[0].params.textDocument.version+1
    foreach ($i in @(1,2,3,5,6)) {
        $expected=if ($i -in @(2,5)) {$before} else {$changed}
        if ($packets[$i].params.textDocument.version -ne $version -or
            $packets[$i].params.contentChanges[0].text -cne $expected) {
            throw "Incorrect content or language service version at $version"
        }
        $version++
    }
    Write-Output 'Verified shared undo and redo in the opened editor and continuous LSP versions from preview through promotion.'
}
function Test-ReferencePeek {
    Invoke-EditorCommand 'Peek Definition'
    $peek=Wait-DevetControl $main 'References Peek'
    $null=Wait-DevetControl (Wait-DevetControl $peek 'Reference Preview') 'target_helper'
    $null=Wait-DevetControl (Wait-DevetControl $peek 'Reference Results') '1:4'
    $requests=Get-Content -LiteralPath $events | ForEach-Object { $_ | ConvertFrom-Json }
    $opened=@($requests | Where-Object method -eq 'textDocument/didOpen')
    if ($opened.Count -ne 2 -or $opened[1].params.textDocument.uri -notlike '*/src/other.rs') {
        throw 'Language service did not attach the preview document'
    }
    $null=Wait-DevetControl $main 'Browse siblings · main.rs'
    $tab=(Wait-DevetControl $main 'Go to Definition (F12)').Current.BoundingRectangle
    $filter=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty,'other.rs')
    foreach ($entry in $main.FindAll([System.Windows.Automation.TreeScope]::Descendants,$filter)) {
        $r=$entry.Current.BoundingRectangle
        if ($r.Height -gt 0 -and $r.Top -lt $tab.Bottom -and $r.Bottom -gt $tab.Top) {throw 'Preview opened an editor tab'}
    }
    Write-Output 'Verified unopened LocationLink selection without opening a tab.'
    $divider=(Wait-DevetControl $peek 'Resize Reference Preview').Current.BoundingRectangle
    $x=[int]($divider.Left+$divider.Width/2)
    $y=[int]($divider.Top+$divider.Height/2)
    foreach ($event in @(@($x,0x200,0),@($x,0x201,1),@(($x-9),0x200,1),@(($x-50),0x200,1),@(($x-50),0x202,0))) {
        [DevetTestPointer]::Send($main.Current.NativeWindowHandle,$child.Id,$event[0],$y,$event[1],$event[2])
        Start-Sleep -Milliseconds 85
    }
    $deadline=[DateTime]::UtcNow.AddSeconds(10)
    do {
        $after=(Wait-DevetControl $main 'Resize Reference Preview').Current.BoundingRectangle
        if ([Math]::Abs($divider.Left-$after.Left-50) -le 2) {break}
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    if ([Math]::Abs($divider.Left-$after.Left-50) -gt 2) {throw "Divider did not follow drag ($divider to $after)"}
    Write-Output 'Verified native horizontal sash drag.'
    Invoke-DevetButton $main 'Close References Peek'
    Wait-DevetControl $main 'References Peek' -Gone
    Invoke-EditorCommand 'Peek References'
    $peek=Wait-DevetControl $main 'References Peek'
    $null=Wait-DevetControl $peek '1 of 3 · 2 files'
    $null=Wait-DevetControl (Wait-DevetControl $peek 'Reference Preview') 'caller_before'
    $row=Wait-DevetControl (Wait-DevetControl $peek 'Reference Results') '3:5'
    $row.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
    $null=Wait-DevetControl $main '2 of 3 · 2 files'
    $null=Wait-DevetControl (Wait-DevetControl $main 'Reference Preview') 'caller_after'
    Invoke-DevetButton $main 'Next Reference'
    $null=Wait-DevetControl $main '3 of 3 · 2 files'
    $null=Wait-DevetControl (Wait-DevetControl $main 'Reference Preview') 'target_helper'
    Invoke-DevetButton $main 'Previous Reference'
    $null=Wait-DevetControl $main '2 of 3 · 2 files'
    Invoke-DevetButton $main 'Toggle Peek Focus'
    Invoke-DevetButton $main 'Open Reference'
    Wait-DevetControl $main 'References Peek' -Gone
    Write-Output 'Verified deduplication, tree selection, cross-file cycling and open.'
    Invoke-EditorCommand 'Peek Definition'
    $null=Wait-DevetControl $main 'Open Reference to Side'
    Invoke-DevetButton $main 'Open Reference to Side'
    $null=Wait-DevetControl $main 'Browse siblings · other.rs'
    $null=Wait-DevetControl $main 'Close References Peek'
    Invoke-DevetButton $main 'Close References Peek'
    Wait-DevetControl $main 'References Peek' -Gone
    $left=(Wait-DevetControl $main 'caller_before').Current.BoundingRectangle
    $right=(Wait-DevetControl $main 'target_helper').Current.BoundingRectangle
    if ($left.Right -ge $right.Left) {throw "Expected side-by-side editors ($left and $right)"}
    Write-Output 'Verified opening a definition to the side and closing the original peek.'
}
$events=Join-Path $dir.FullName 'events.jsonl'
$server=Join-Path $PSScriptRoot $(if ($BackgroundEdits) {'background-edits-peer.py'} elseif ($GroupEdits -or $ClosedEdits) {'group-edits-peer.py'} elseif ($ServerEdits) {'server-edits-peer.py'} else {'reference-peer.py'})
$python=(python -c 'import sys; print(sys.executable)')
if ($LASTEXITCODE -ne 0) {throw 'Python 3 is required for the local LSP peer'}
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
$start.Environment['RUST_BACKTRACE']='0'
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$start.Environment['DEVET_LSP_RUST']=ConvertTo-Json -Compress -InputObject @($python,'-I','-B',$server)
$child=[Diagnostics.Process]::Start($start)
$diagnostic = $child.StandardError.ReadToEndAsync()
$outputText = $child.StandardOutput.ReadToEndAsync()
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$($dir.Name) — Devet"
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    while (!(Test-Path -LiteralPath $events) -or !(Select-String -LiteralPath $events -SimpleMatch 'textDocument/didOpen')) {
        if ([DateTime]::UtcNow -gt $deadline) {throw 'Language service did not open main.rs'}
        Start-Sleep -Milliseconds 120
    }
    if ($PathEdits) {Test-PathEdits} elseif ($ClosedEdits) {Test-ClosedEdits} elseif ($BackgroundEdits) {Test-BackgroundEdits} elseif ($GroupEdits) {Test-GroupEdits} elseif ($ServerEdits) {Test-ServerEdits} elseif ($ResourceEdits) {Test-ResourceEdits} elseif ($CodeActions) {Test-CodeActionPreview} elseif ($ParameterHints) {Test-ParameterHints} elseif ($Edit -or $Hierarchy -or $Completion) {Test-EditableReference} elseif ($DefinitionHover) {Test-DefinitionHover} elseif ($Navigation) {Test-SymbolNavigation} else {Test-ReferencePeek}
    $child.Refresh()
    if (!$child.CloseMainWindow()) {throw "Cannot request close for Devet process $($child.Id)"}
    if (!$child.WaitForExit(15000)) {throw "Devet did not exit within 15 seconds after close"}
    if ($child.ExitCode -ne 0) {throw "Unexpected Devet exit $($child.ExitCode)"}
    if ($PathEdits) {Wait-PathState 3 -Shutdown} elseif ($ClosedEdits) {Wait-ClosedState 5 9 -Shutdown} elseif ($BackgroundEdits) {Wait-BackgroundState 2} elseif ($GroupEdits) {Wait-GroupState 6 3} elseif ($ServerEdits) {Assert-ServerTrace} elseif ($ResourceEdits) {Wait-ResourceState 6 -Shutdown}
    Write-Output 'Verified cleanup and normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    # If a dialog or a minimized test window prevented shutdown, only clean up
    # the test process created above with its disposable, session-free workspace.
    if (!$child.HasExited) { $child.Kill($true); [void]$child.WaitForExit(5000) }
    if ($child.HasExited -and $child.ExitCode -ne 0) {
        Write-Warning "Devet exit $($child.ExitCode)"
        Write-Host ($diagnostic.GetAwaiter().GetResult())
        Write-Host ($outputText.GetAwaiter().GetResult())
    }
    $child.Dispose()
}
