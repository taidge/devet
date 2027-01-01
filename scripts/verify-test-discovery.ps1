#requires -Version 7.0
param([ValidateSet('Devet Light','Devet High Contrast','Devet High Contrast Light','Default')][string]$Theme='Default')
$ErrorActionPreference='Stop'
if (!$IsWindows) {throw 'Requires Windows UI Automation'}
. (Join-Path $PSScriptRoot 'terminal-uia.ps1')
$metadata=cargo metadata --no-deps --format-version 1 --locked --offline
if ($LASTEXITCODE -ne 0) {throw 'Cannot resolve workspace'}
$target=($metadata|ConvertFrom-Json).target_directory
$dir=New-Item -ItemType Directory -Path (Join-Path $target ('test-discovery-uia-'+[guid]::NewGuid().ToString('N')))
$src=New-Item -ItemType Directory -Path (Join-Path $dir.FullName 'src')
$settings=New-Item -ItemType Directory -Path (Join-Path $dir.FullName '.vscode')
$options=@{'testing.rustProfiles'=@(@{label='With macro';features=@('extra')})}
if ($Theme -ne 'Default') {$options['workbench.colorTheme']=$Theme}
[IO.File]::WriteAllText((Join-Path $settings.FullName 'settings.json'),($options|ConvertTo-Json -Depth 8))
[IO.File]::WriteAllText((Join-Path $dir.FullName 'Cargo.toml'),@'
[package]
name="devet_macro"
version="0.1.0"
edition="2024"
[workspace]
[features]
extra=[]
'@)
[IO.File]::WriteAllText((Join-Path $src.FullName 'lib.rs'),@'
macro_rules! define {
    ($name:ident) => {
        #[test]
        fn $name() {
            let mut log = std::fs::read_to_string("ran.txt").unwrap_or_default();
            log.push_str(stringify!($name));
            std::fs::write("ran.txt",log).unwrap();
        }
    }
}
#[cfg(feature="extra")]
define!(generated);
#[cfg(not(feature="extra"))]
define!(plain);
define!(sibling);
'@)
$marker=Join-Path $dir.FullName 'ran.txt'
$start=[Diagnostics.ProcessStartInfo]::new((Join-Path $target 'debug/devet.exe'))
$start.UseShellExecute=$false
$start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
$start.WorkingDirectory=$dir.FullName
$start.ArgumentList.Add($dir.FullName)
$start.Environment['DEVET_SESSION']='off'
$start.Environment['RUST_BACKTRACE']='0'
$start.RedirectStandardError = $true
$start.RedirectStandardOutput = $true
$child=[Diagnostics.Process]::Start($start)
$diagnostic = $child.StandardError.ReadToEndAsync()
$outputText = $child.StandardOutput.ReadToEndAsync()
function Select-ResultRow([string]$Label) {
    $node = Wait-DevetControl $main $Label
    $pattern = $null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        $pattern.Toggle()
    } else {
        $node.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
}
try {
    $processFilter=[System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty,$child.Id)
    $main=Wait-DevetWindow "$($dir.Name) — Devet"
    Invoke-DevetButton $main 'Testing'
    $null=Wait-DevetControl $main 'No Rust tests found in this workspace'
    Invoke-DevetButton $main 'Choose Test Profile'
    Invoke-DevetButton $main 'With macro'
    Invoke-DevetButton $main 'Discover Compiled Tests'
    $null=Wait-DevetControl $main 'Build and List Tests'
    Invoke-DevetButton $main 'Cancel'
    Wait-DevetControl $main 'Build and List Tests' -Gone
    if (Test-Path -LiteralPath (Join-Path $dir.FullName 'Cargo.lock')) {throw 'Discovery started without confirmation'}
    Invoke-DevetButton $main 'Discover Compiled Tests'
    Invoke-DevetButton $main 'Build and List Tests'
    $null=Wait-DevetControl $main 'Run generated'
    $null=Wait-DevetControl $main 'Run sibling'
    Wait-DevetControl $main 'Run plain' -Gone
    if (Test-Path -LiteralPath $marker) {throw 'Discovery executed a test body'}
    Write-Output 'Verified passive scan, cancellation, feature-specific listing and absent test side effects.'
    Invoke-DevetButton $main 'Run generated'
    Invoke-DevetButton $main 'Run tests'
    $null=Wait-DevetControl $main 'Passed · generated'
    if ([IO.File]::ReadAllText($marker) -ne 'generated') {throw 'Wrong test ran'}
    Select-ResultRow 'Passed · generated'
    Wait-DevetControl $main 'Go to Test' -Gone
    Invoke-DevetButton $main 'Rerun Test'
    Invoke-DevetButton $main 'Run tests'
    $end=[DateTime]::UtcNow.AddSeconds(20)
    do {
        Start-Sleep -Milliseconds 100
        $value=[IO.File]::ReadAllText($marker)
    } while ($value -eq 'generated' -and [DateTime]::UtcNow -lt $end)
    if ($value -ne 'generatedgenerated') {throw "Unexpected rerun result $value"}
    $null=Wait-DevetControl $main 'Passed · generated'
    Write-Output 'Verified exact macro test selection and history rerun without its sibling.'
    if (!$child.CloseMainWindow() -or !$child.WaitForExit(15000) -or $child.ExitCode -ne 0) {throw 'Unexpected shutdown'}
    Write-Output 'Verified cleanup and normal exit.'
} finally {
    if (!$child.HasExited) { [void]$child.CloseMainWindow(); [void]$child.WaitForExit(6000) }
    if ($child.HasExited -and $child.ExitCode -ne 0) {
        Write-Warning "Devet exit $($child.ExitCode)"
        Write-Host ($diagnostic.GetAwaiter().GetResult())
        Write-Host ($outputText.GetAwaiter().GetResult())
    }
    $child.Dispose()
}
