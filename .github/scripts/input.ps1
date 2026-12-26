# The real mouse, keyboard and clipboard of Windows for app_check.mjs: one command a line, answered with one line
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class Win {
  public struct POINT { public int X, Y; }
  public struct RECT { public int L, T, R, B; }
  delegate bool Each(IntPtr h, IntPtr p);
  [DllImport("user32")] static extern bool EnumWindows(Each f, IntPtr p);
  [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool repaint);
  [DllImport("user32")] public static extern bool ShowWindow(IntPtr h, int how);
  [DllImport("user32")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32")] static extern void mouse_event(uint flags, int x, int y, int data, UIntPtr extra);
  [DllImport("user32")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32")] static extern int GetSystemMetrics(int i);
  public static string Windows(string process) {
    var found = new List<string>();
    EnumWindows(delegate(IntPtr h, IntPtr p) {
      uint pid; GetWindowThreadProcessId(h, out pid);
      if (!IsWindowVisible(h)) return true;
      try { if (!System.Diagnostics.Process.GetProcessById((int)pid).ProcessName.Equals(process, StringComparison.OrdinalIgnoreCase)) return true; } catch { return true; }
      var c = new StringBuilder(200); GetClassName(h, c, 200);
      var t = new StringBuilder(200); GetWindowText(h, t, 200);
      found.Add(h + "|" + c + "|" + t);
      return true;
    }, IntPtr.Zero);
    return string.Join("\t", found.ToArray());
  }
  public static string Client(IntPtr h) {
    var p = new POINT(); RECT r; ClientToScreen(h, ref p); GetClientRect(h, out r);
    return p.X + "\t" + p.Y + "\t" + r.R + "\t" + r.B;
  }
  public static void Move(int x, int y) {
    int w = GetSystemMetrics(0), t = GetSystemMetrics(1);
    mouse_event(0x8001, (int)Math.Round(x * 65535.0 / (w - 1)), (int)Math.Round(y * 65535.0 / (t - 1)), 0, UIntPtr.Zero);
  }
  public static void Button(uint flag) { mouse_event(flag, 0, 0, 0, UIntPtr.Zero); }
  public static void Key(byte vk, bool down) { keybd_event(vk, 0, down ? 0u : 2u, UIntPtr.Zero); }
  public static string Screen() { return GetSystemMetrics(0) + "x" + GetSystemMetrics(1); }
}
'@

# Where an item of a folder window lies, by the start of its name (the ending may be hidden)
function Find-Item($handle, $name) {
  $window = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr][int64]$handle)
  $items = $window.FindAll('Descendants', (New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::ListItem)))
  foreach ($item in $items) {
    if ($item.Current.Name.StartsWith($name)) {
      $r = $item.Current.BoundingRectangle
      # On its name: beside it, a drag draws a selection frame
      return "$([int]($r.X + [Math]::Min(45, $r.Width / 2)))`t$([int]($r.Y + [Math]::Min(30, $r.Height / 2)))"
    }
  }
  throw "no $name among $($items.Count) items"
}

while ($null -ne ($line = [Console]::In.ReadLine())) {
  $a = $line -split "`t"
  try {
    $r = switch ($a[0]) {
      'move' { [Win]::Move($a[1], $a[2]) }
      'down' { [Win]::Button(2) }
      'up' { [Win]::Button(4) }
      'keys' {
        $keys = [byte[]]$a[1..($a.Count - 1)]
        foreach ($k in $keys) { [Win]::Key($k, $true); Start-Sleep -Milliseconds 30 }
        [Array]::Reverse($keys)
        foreach ($k in $keys) { [Win]::Key($k, $false) }
      }
      'keydown' { [Win]::Key([byte]$a[1], $true) }
      'keyup' { [Win]::Key([byte]$a[1], $false) }
      'windows' { [Win]::Windows($a[1]) }
      'client' { [Win]::Client([IntPtr][int64]$a[1]) }
      'place' {
        [void][Win]::ShowWindow([IntPtr][int64]$a[1], 1)
        [void][Win]::MoveWindow([IntPtr][int64]$a[1], $a[2], $a[3], $a[4], $a[5], $true)
        [void][Win]::SetForegroundWindow([IntPtr][int64]$a[1])
      }
      'item' { Find-Item $a[1] $a[2] }
      'picture' {
        $bitmap = New-Object System.Drawing.Bitmap 640, 400
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.Clear([System.Drawing.Color]::SeaGreen)
        [System.Windows.Forms.Clipboard]::SetImage($bitmap)
      }
      'clipboard' { [System.Windows.Forms.Clipboard]::GetDataObject().GetFormats($false) -join ', ' }
      'screen' { [Win]::Screen() }
      'shot' {
        # Small enough for a note on the run's page
        $all = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $full = New-Object System.Drawing.Bitmap $all.Width, $all.Height
        [System.Drawing.Graphics]::FromImage($full).CopyFromScreen(0, 0, 0, 0, $full.Size)
        $small = New-Object System.Drawing.Bitmap $full, ([int]($all.Width / 2)), ([int]($all.Height / 2))
        $jpeg = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object MimeType -eq 'image/jpeg'
        $quality = New-Object System.Drawing.Imaging.EncoderParameters 1
        foreach ($q in 60, 45, 30, 20, 10) {
          $quality.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter ([System.Drawing.Imaging.Encoder]::Quality), ([long]$q)
          $small.Save($a[1], $jpeg, $quality)
          if ((Get-Item $a[1]).Length -le 28000) { break }
        }
      }
      default { throw "unknown: $($a[0])" }
    }
    [Console]::Out.WriteLine("ok`t$r")
  } catch { [Console]::Out.WriteLine("error`t$($_.Exception.Message -replace '\s+', ' ')") }
}
