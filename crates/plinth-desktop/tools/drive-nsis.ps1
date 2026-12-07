# Drives an NSIS setup (or uninstaller) through its own GUI pages with Windows UI Automation (to find the window and read the pages) and BM_CLICK on the page buttons (the NSIS controls are plain Win32 buttons that expose no Invoke pattern): finds the installer window,
# saves a screenshot of every page, and presses the default button (control id 1: Next, I Agree, Install, Finish; for the
# uninstaller's confirm page, Uninstall) until the process ends. Check boxes on the finish page are set by -Uncheck (a pattern
# matched against their text, for example the "Run Plinth" box) and -Check.
#   powershell -File tools\drive-nsis.ps1 -Exe <setup.exe> -Args '/D=D:\x' -Shots <dir> -Prefix install -Uncheck 'Run|...'
# Writes <Shots>\<Prefix>-gui-log.txt: one line per page (title, buttons, check boxes with their state). Exit code 0 when the
# process ended by itself, 3 when it did not finish in -TimeoutSec, 4 when no window could be found.
param(
  [Parameter(Mandatory)][string]$Exe,
  [string]$SetupArgs = '',
  [Parameter(Mandatory)][string]$Shots,
  [string]$Prefix = 'gui',
  [string]$Uncheck = '',
  [string]$Check = '',
  [int]$TimeoutSec = 180,
  [int]$AttachPid = 0,
  # The uninstaller copies itself to a temp folder and starts that copy, so the started process ends at once: find the window by its title instead.
  [string]$ByTitle = ''
)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms
Add-Type -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, int m, IntPtr w, IntPtr l); [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f); [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, int m, IntPtr w, IntPtr l); [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, int m, IntPtr w, IntPtr l, int fl, int t, out IntPtr r);' -Name D -Namespace W | Out-Null
[W.D]::SetProcessDPIAware() | Out-Null
$AE = [System.Windows.Automation.AutomationElement]
$CT = [System.Windows.Automation.ControlType]
$null = New-Item -ItemType Directory -Force $Shots
$log = Join-Path $Shots "$Prefix-gui-log.txt"
Set-Content $log "driving $([IO.Path]::GetFileName($Exe)) $SetupArgs" -Encoding UTF8
$p = if ($AttachPid) { Get-Process -Id $AttachPid } elseif ($SetupArgs) { Start-Process $Exe -ArgumentList $SetupArgs -PassThru } else { Start-Process $Exe -PassThru }
$t0 = Get-Date; $n = 0; $seen = $false; $lastKey = ''; $stuck = 0
function Win($procId) {
  if ($ByTitle) {
    $kids = $AE::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($k in $kids) { if ($k.Current.ClassName -eq '#32770' -and $k.Current.Name -match $ByTitle) { return $k } }
    return $null
  }
  $c = New-Object System.Windows.Automation.PropertyCondition($AE::ProcessIdProperty, $procId)
  $AE::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Children, $c)
}
function Shot($el, $name) {
  # PrintWindow draws the installer window itself, so another window on top of it (a system prompt) does not end up in the picture
  $r = $el.Current.BoundingRectangle
  if ($r.Width -lt 50 -or $r.Height -lt 50) { return }
  $bmp = New-Object System.Drawing.Bitmap([int]$r.Width, [int]$r.Height)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $dc = $g.GetHdc()
  [void][W.D]::PrintWindow([IntPtr]$el.Current.NativeWindowHandle, $dc, 2)
  $g.ReleaseHdc($dc)
  $bmp.Save($name, [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose()
}
function Controls($w) {
  $c = New-Object System.Windows.Automation.PropertyCondition($AE::ClassNameProperty, 'Button')
  $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, $c) | Where-Object { $_.Current.NativeWindowHandle -ne 0 }
}
$BM_GETCHECK = 0xF0; $BM_SETCHECK = 0xF1; $BM_CLICK = 0xF5
$gone = 0
while ((($ByTitle -and $gone -lt 8) -or (-not $ByTitle -and -not $p.HasExited)) -and ((Get-Date) - $t0).TotalSeconds -lt $TimeoutSec) {
  Start-Sleep -Milliseconds 700
  $w = Win $p.Id
  if (-not $w) { if ($seen) { $gone++ }; continue }
  $gone = 0; $seen = $true
  $ctl = @(Controls $w)
  $btns = @($ctl | Where-Object { $_.Current.AutomationId -in '1', '2', '3' })
  $chks = @($ctl | Where-Object { $_.Current.AutomationId -notin '1', '2', '3' })
  $title = $w.Current.Name
  $bdesc = ($btns | ForEach-Object { "$($_.Current.AutomationId):$($_.Current.Name)" + $(if (-not $_.Current.IsEnabled) { '(off)' } else { '' }) }) -join ' | '
  $cdesc = ($chks | ForEach-Object { $st = [W.D]::SendMessage([IntPtr]$_.Current.NativeWindowHandle, $BM_GETCHECK, [IntPtr]::Zero, [IntPtr]::Zero); "$($_.Current.Name)=$st" }) -join ' | '
  $key = "$title|$bdesc|$cdesc"
  $ok = $btns | Where-Object { $_.Current.AutomationId -eq '1' } | Select-Object -First 1
  if ($key -ne $lastKey) {
    $n++; $lastKey = $key; $stuck = 0
    $png = Join-Path $Shots ("{0}-gui-{1:00}.png" -f $Prefix, $n)
    Start-Sleep -Milliseconds 300
    Shot $w $png
    Add-Content $log ("page {0}: title [{1}] buttons [{2}] checkboxes [{3}]" -f $n, $title, $bdesc, $cdesc) -Encoding UTF8
  } else { $stuck++ }
  if (-not $ok -or -not $ok.Current.IsEnabled) { continue } # the install step: wait until the button is enabled
  foreach ($c in $chks) {
    $h = [IntPtr]$c.Current.NativeWindowHandle
    $now = [int][W.D]::SendMessage($h, $BM_GETCHECK, [IntPtr]::Zero, [IntPtr]::Zero)
    $want = $null
    if ($Uncheck -and $c.Current.Name -match $Uncheck) { $want = 0 }
    if ($Check -and $c.Current.Name -match $Check) { $want = 1 }
    if ($null -ne $want -and $now -ne $want) { $rr = [IntPtr]::Zero; [void][W.D]::SendMessageTimeout($h, $BM_CLICK, [IntPtr]::Zero, [IntPtr]::Zero, 2, 5000, [ref]$rr); Add-Content $log ("clicked check box [{0}] -> {1}" -f $c.Current.Name, $want) -Encoding UTF8; Start-Sleep -Milliseconds 400; Shot $w (Join-Path $Shots ("{0}-gui-{1:00}-set.png" -f $Prefix, $n)) }
  }
  if ($stuck -ge 1) { # the page was seen and recorded in an earlier round: press the default button
    Add-Content $log ("press [{0}]" -f $ok.Current.Name) -Encoding UTF8
    # WM_COMMAND(IDOK) to the setup window: the same message a click sends, and it also ends the finish page, where BM_CLICK did not
    [void][W.D]::PostMessage([IntPtr]$w.Current.NativeWindowHandle, 0x111, [IntPtr]1, [IntPtr]$ok.Current.NativeWindowHandle)
    $stuck = 0; $lastKey = ''
    Start-Sleep -Milliseconds 800
  }
}
if (-not $seen) { Add-Content $log 'no window found'; try { $p.Kill() } catch {}; exit 4 }
if (-not $ByTitle -and -not $p.HasExited) { Add-Content $log 'timed out'; exit 3 }
if ($ByTitle -and $gone -lt 8) { Add-Content $log 'timed out'; exit 3 }
Add-Content $log ("finished, {0} pages" -f $n) -Encoding UTF8
exit 0