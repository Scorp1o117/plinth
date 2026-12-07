# Minimises or restores Plinth's main window the way the taskbar does, for the "no samples while minimised" proof.
# Usage: .\winstate.ps1 -Action min|restore|state    prints the OS's answer for IsIconic (True/False).
param([Parameter(Mandatory)][ValidateSet('min', 'restore', 'state')][string]$Action)
Add-Type -TypeDefinition @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class PW {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  public static IntPtr Find(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p != pid) return true;
      var sb = new StringBuilder(256); GetWindowText(h, sb, 256);
      if (sb.ToString().EndsWith("Plinth")) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@
$h = [IntPtr]::Zero
foreach ($p in Get-Process plinth-desktop -ErrorAction SilentlyContinue) { $h = [PW]::Find([uint32]$p.Id); if ($h -ne [IntPtr]::Zero) { break } }
if ($h -eq [IntPtr]::Zero) { throw 'main window not found' }
if ($Action -eq 'min') { [void][PW]::ShowWindow($h, 6) } elseif ($Action -eq 'restore') { [void][PW]::ShowWindow($h, 9) }
[PW]::IsIconic($h)
