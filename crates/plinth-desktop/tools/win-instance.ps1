# The OS's own answer about one Plinth process's window, for the single-instance proof (issue #179): the top-level window the
# process owns, whether Windows shows it, whether it is minimised, and whether it is the foreground window. `close` sends the
# same WM_CLOSE the window's own X button sends, i.e. the "hide to the tray" path of a running app.
#
# Usage: .\win-instance.ps1 -Action probe -ProcessId 1234      prints JSON: {"hwnd":N,"visible":bool,"iconic":bool,"foreground":bool}
#        .\win-instance.ps1 -Action close -ProcessId 1234      sends WM_CLOSE, prints nothing
# `hwnd` is 0 when the process has no window (yet, or any more).
param([Parameter(Mandatory)][ValidateSet('probe', 'close')][string]$Action, [Parameter(Mandatory)][int]$ProcessId)
Add-Type -TypeDefinition @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class WI179 {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, IntPtr l, uint flags, uint timeout, out IntPtr result);
  // The app's own window is the top-level one titled "Plinth"; the single-instance window this process also owns is never
  // shown and carries the app id, so the exact title tells them apart.
  public static IntPtr WindowOf(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p != pid) return true;
      var sb = new StringBuilder(256); GetWindowText(h, sb, 256);
      if (sb.ToString() == "Plinth") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@
$hwnd = [WI179]::WindowOf([uint32]$ProcessId)
if ($Action -eq 'close') {
  if ($hwnd -eq [IntPtr]::Zero) { throw 'the process has no main window to close' }
  $result = [IntPtr]::Zero
  # SMTO_ABORTIFHUNG (2) with a 5 s wait: a wedged app must fail the proof, not hang it.
  [void][WI179]::SendMessageTimeout($hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero, 2, 5000, [ref]$result)
  exit 0
}
$fg = [WI179]::GetForegroundWindow()
[pscustomobject]@{
  hwnd       = $hwnd.ToInt64()
  visible    = ($hwnd -ne [IntPtr]::Zero) -and [WI179]::IsWindowVisible($hwnd)
  iconic     = ($hwnd -ne [IntPtr]::Zero) -and [WI179]::IsIconic($hwnd)
  foreground = ($hwnd -ne [IntPtr]::Zero) -and ($hwnd -eq $fg)
} | ConvertTo-Json -Compress
