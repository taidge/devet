# Shared by the process-scoped terminal desktop checks.
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
if (-not ('DevetWindowProbe' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DevetWindowProbe {
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string type, string title);
    [DllImport("user32.dll", EntryPoint = "PostMessageW")]
    private static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();
    public static bool IsForeground(uint expected) {
        uint owner;
        return GetWindowThreadProcessId(GetForegroundWindow(), out owner) != 0 && owner == expected;
    }
    public static bool RequestClose(string title, uint expected) {
        IntPtr hwnd = IntPtr.Zero;
        while ((hwnd = FindWindowEx(IntPtr.Zero, hwnd, null, title)) != IntPtr.Zero) {
            uint owner;
            if (GetWindowThreadProcessId(hwnd, out owner) != 0 && owner == expected)
                return PostMessage(hwnd, 0x0010, IntPtr.Zero, IntPtr.Zero);
        }
        return false;
    }
}
'@
}

function Wait-DevetWindow([string]$Title, [switch]$Gone, $Except = $null) {
    $end = [datetime]::UtcNow.AddSeconds(15)
    do {
        if ($child.HasExited) { throw "Devet exited while waiting for $Title." }
        $windows = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
            [System.Windows.Automation.TreeScope]::Children, $processFilter)
        $found = $null
        foreach ($window in $windows) {
            try {
                if ($window.Current.Name -ne $Title) { continue }
                if ($null -ne $Except -and [System.Windows.Automation.Automation]::Compare($window, $Except)) {
                    continue
                }
                $found = $window
                break
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                continue
            }
        }
        if ($Gone -and $null -eq $found) { return }
        if (!$Gone -and $null -ne $found) { return $found }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $end)
    throw "Unexpected window state for '$Title' (expected closed: $Gone)."
}

function Wait-DevetControl($Window, [string]$Label, [switch]$Gone, [switch]$Focused) {
    $filter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $Label)
    $end = [datetime]::UtcNow.AddSeconds(20)
    $sawForeground = $false
    $focusDeadline = [datetime]::UtcNow.AddSeconds(4)
    do {
        if ($child.HasExited) { throw "Devet exited while waiting for $Label." }
        try {
            if ($Focused -and [DevetWindowProbe]::IsForeground($child.Id)) { $sawForeground = $true }
            $node = $Window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $filter)
            if ($Gone -and $null -eq $node) { return }
            if (!$Gone -and $null -ne $node) {
                $rect = $node.Current.BoundingRectangle
                if ($rect.Width -gt 0 -and $rect.Height -gt 0) {
                    if (!$Focused) { return $node }
                    if ($node.Current.HasKeyboardFocus) {
                        Write-Output "Verified keyboard focus on $Label." | Out-Host
                        return $node
                    }
                    # UIA has no keyboard focus in any background process. Do
                    # not force a foreground change away from the user's app.
                    if (!$RequireFocus -and !$sawForeground -and [datetime]::UtcNow -ge $focusDeadline) {
                        Write-Warning "Devet stayed in the background. Keyboard focus on '$Label' was not verified."
                        return $node
                    }
                }
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            # A changing terminal layout can replace the requested node.
        }
        Start-Sleep -Milliseconds 100
    } while ([datetime]::UtcNow -lt $end)
    if ($Focused) {
        Write-Output "Devet observed in foreground during focus check=$sawForeground" | Out-Host
        $keyboard = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::HasKeyboardFocusProperty, $true)
        $windows = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
            [System.Windows.Automation.TreeScope]::Children, $processFilter)
        foreach ($candidate in $windows) {
            $active = $candidate.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $keyboard)
            $target = [System.Windows.Automation.Automation]::Compare($Window, $candidate)
            Write-Output "Target=$target window=$($candidate.Current.Name) input=$($active.Current.Name)" | Out-Host
        }
    }
    throw "Unexpected control state for '$Label' (absent=$Gone, focused=$Focused)."
}

function Invoke-DevetButton($Window, [string]$Label) {
    $node = Wait-DevetControl $Window $Label
    $node.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}
