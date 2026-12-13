# Window helper for the browser-close smoke test (ASCII only: Windows PowerShell 5.1 mis-parses
# UTF-8 scripts without a BOM). Finds the app's main window (the largest visible top-level window
# of the process, so the small pet window is ignored), activates it, verifies it is really in the
# foreground, then sends keys (SendKeys syntax) or resizes the window once (forces a re-layout).
# Keys are only sent when the foreground window belongs to the target process.
param(
  [Parameter(Mandatory = $true)][int]$AppPid,
  [string]$Text = "",
  [switch]$Resize,
  [switch]$ClickSend
)

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class SmokeWin {
  delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hWnd);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hWnd, int x, int y, int w, int h, bool repaint);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);

  public struct RECT { public int Left, Top, Right, Bottom; }

  public static IntPtr MainWindow(int pid) {
    IntPtr best = IntPtr.Zero;
    long bestArea = 0;
    EnumWindows((h, l) => {
      uint wpid;
      GetWindowThreadProcessId(h, out wpid);
      if (wpid != (uint)pid || !IsWindowVisible(h)) return true;
      RECT rect;
      if (!GetWindowRect(h, out rect)) return true;
      long area = (long)(rect.Right - rect.Left) * (rect.Bottom - rect.Top);
      if (area > bestArea) { bestArea = area; best = h; }
      return true;
    }, IntPtr.Zero);
    return best;
  }

  public static bool ForegroundIs(int pid) {
    uint fpid;
    GetWindowThreadProcessId(GetForegroundWindow(), out fpid);
    return fpid == (uint)pid;
  }

  public static bool ClickAt(int x, int y) {
    SetCursorPos(x, y);
    mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
    mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
    return true;
  }
  [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
}
'@ -ErrorAction Stop | Out-Null

$hwnd = [SmokeWin]::MainWindow($AppPid)
if ($hwnd -eq [IntPtr]::Zero) {
  Write-Error "no visible window for pid $AppPid"
  exit 2
}

if ($Resize) {
  [SmokeWin]::MoveWindow($hwnd, 80, 60, 1320, 880, $true) | Out-Null
  Write-Output "resized"
  exit 0
}

if ($ClickSend) {
  # The IME swallows the Enter key (keyCode 229 -> the composer treats it as composing and inserts a
  # newline), so press the send button through UI Automation instead. Retry: the Chromium a11y tree
  # is built on demand, so the first lookups can come back empty.
  Add-Type -AssemblyName UIAutomationClient -ErrorAction Stop
  Add-Type -AssemblyName UIAutomationTypes -ErrorAction Stop
  $root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
  $scope = [System.Windows.Automation.TreeScope]::Descendants
  $button = $null
  for ($i = 0; $i -lt 40 -and $null -eq $button; $i++) {
    # "发送" built from code points: keep this script ASCII-only (PowerShell 5.1 mis-reads UTF-8 without a BOM).
    $sendLabel = [string]([char]0x53D1) + [string]([char]0x9001)
    foreach ($name in @($sendLabel, "Send")) {
      $condition = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::NameProperty, $name)
      $button = $root.FindFirst($scope, $condition)
      if ($null -ne $button) { break }
    }
    if ($null -eq $button) { Start-Sleep -Milliseconds 250 }
  }
  if ($null -eq $button) {
    Write-Error "send button not found"
    exit 4
  }
  try {
    $pattern = $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    $pattern.Invoke()
  } catch {
    $rect = $button.Current.BoundingRectangle
    [SmokeWin]::ClickAt([int]($rect.Left + $rect.Width / 2), [int]($rect.Top + $rect.Height / 2)) | Out-Null
  }
  Write-Output "clicked send"
  exit 0
}

if ($Text -eq "") {
  Write-Output "window $hwnd"
  exit 0
}

for ($i = 0; $i -lt 30; $i++) {
  [SmokeWin]::SetForegroundWindow($hwnd) | Out-Null
  Start-Sleep -Milliseconds 120
  if ([SmokeWin]::ForegroundIs($AppPid)) { break }
}

if (-not [SmokeWin]::ForegroundIs($AppPid)) {
  Write-Error "app window is not in the foreground"
  exit 3
}

$shell = New-Object -ComObject WScript.Shell
$shell.SendKeys($Text)
Write-Output "sent"
