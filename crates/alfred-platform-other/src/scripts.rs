//! Fixed PowerShell. Values arrive through ALFRED_* environment variables or stdin, never in the
//! text of a script.

/// Prefixed to every script: a failure is a non-zero exit and output is UTF-8.
pub const HEAD: &str = "$ErrorActionPreference='Stop';$ProgressPreference='SilentlyContinue';\
[Console]::OutputEncoding=New-Object Text.UTF8Encoding $false;";

/// user32: windows, keys, mouse and a few broadcasts.
pub const USER32: &str = r#"Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class U {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int size);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool repaint);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, string l, uint flags, uint ms, IntPtr result);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int x, int y, int data, IntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern bool LockWorkStation();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool SystemParametersInfo(uint a, uint p, string v, uint f);
  public static string Title(IntPtr h) {
    var s = new StringBuilder(512);
    GetWindowText(h, s, 512);
    return s.ToString().Replace('\t', ' ').Replace('\r', ' ').Replace('\n', ' ');
  }
  // 14 = DWMWA_CLOAKED: a suspended Store app counts as visible, but nobody sees it.
  static bool Shown(IntPtr h) {
    int cloaked;
    return IsWindowVisible(h) && h != GetShellWindow() && Title(h).Length > 0
      && (DwmGetWindowAttribute(h, 14, out cloaked, 4) != 0 || cloaked == 0);
  }
  public static List<IntPtr> Titled() {
    var all = new List<IntPtr>();
    EnumWindows((h, l) => { if (Shown(h)) all.Add(h); return true; }, IntPtr.Zero);
    return all;
  }
}
'@;"#;

pub const FRONTMOST: &str = "$h=[U]::GetForegroundWindow();if($h -eq [IntPtr]::Zero){exit 1};$p=0;[void][U]::GetWindowThreadProcessId($h,[ref]$p);\
$n=(Get-Process -Id $p).ProcessName;$n+[char]9+[U]::Title($h)";

pub const WINDOWS: &str = "foreach($h in [U]::Titled()){$r=New-Object U+RECT;[void][U]::GetWindowRect($h,[ref]$r);\
$p=0;[void][U]::GetWindowThreadProcessId($h,[ref]$p);$n=(Get-Process -Id $p -ErrorAction SilentlyContinue).ProcessName;\
($h.ToInt64(),$r.L,$r.T,($r.R-$r.L),($r.B-$r.T),$n,[U]::Title($h)) -join [char]9}";

/// Exit 3: no such window.
pub const WINDOW: &str = "$h=[IntPtr][long]$env:ALFRED_ID;if(-not [U]::IsWindow($h)){exit 3};";
/// The height stops at the taskbar of the screen the window goes to.
pub const MOVE: &str = "[void][U]::ShowWindow($h,9);\
$x,$y,$w,$t=[int[]]($env:ALFRED_X,$env:ALFRED_Y,$env:ALFRED_W,$env:ALFRED_H);\
Add-Type -AssemblyName System.Windows.Forms,System.Drawing;\
$b=[Windows.Forms.Screen]::FromRectangle((New-Object Drawing.Rectangle $x,$y,$w,$t)).WorkingArea.Bottom;\
if($y -lt $b){$t=[Math]::Min($t,$b-$y)};\
if(-not [U]::MoveWindow($h,$x,$y,$w,$t,$true)){exit 1}";
pub const SHOW: &str = "[void][U]::ShowWindow($h,[int]$env:ALFRED_CMD)";
pub const CLOSE: &str = "if(-not [U]::PostMessage($h,16,[IntPtr]::Zero,[IntPtr]::Zero)){exit 1}";

/// Windows lets a background process take the foreground only right after a key, so Alt is tapped.
/// Not for the window in front: there the tap opens its menu, which then takes the next keys.
pub const FOCUS: &str = "$t=$env:ALFRED_TITLE;foreach($h in [U]::Titled()){\
if([U]::Title($h).IndexOf($t,[StringComparison]::OrdinalIgnoreCase) -ge 0){\
if([U]::IsIconic($h)){[void][U]::ShowWindow($h,9)};\
if([U]::GetForegroundWindow() -eq $h){exit 0};\
[U]::keybd_event(18,0,0,[IntPtr]::Zero);[U]::keybd_event(18,0,2,[IntPtr]::Zero);\
if([U]::SetForegroundWindow($h)){exit 0};exit 1}};exit 3";

pub const SCREEN: &str = "([U]::GetSystemMetrics(0),[U]::GetSystemMetrics(1)) -join ' '";

/// Keys go down in order and up in reverse; 33..46 and the Windows key are "extended".
pub const KEYS: &str = "$k=@($env:ALFRED_KEYS.Split(',')|ForEach-Object{[byte]$_});\
function f($v){if(($v -ge 33 -and $v -le 46) -or $v -eq 91){1}else{0}};\
foreach($v in $k){[U]::keybd_event($v,0,(f $v),[IntPtr]::Zero)};[array]::Reverse($k);\
foreach($v in $k){[U]::keybd_event($v,0,((f $v) -bor 2),[IntPtr]::Zero)}";

pub const MOVE_MOUSE: &str = "if(-not [U]::SetCursorPos([int]$env:ALFRED_X,[int]$env:ALFRED_Y)){exit 1};";
pub const CLICK: &str = "$d=[uint32]$env:ALFRED_DOWN;for($i=0;$i -lt [int]$env:ALFRED_COUNT;$i++){\
[U]::mouse_event($d,0,0,0,[IntPtr]::Zero);[U]::mouse_event($d*2,0,0,0,[IntPtr]::Zero)}";
pub const SCROLL: &str =
    "[U]::mouse_event([uint32]$env:ALFRED_WHEEL,0,0,[int]$env:ALFRED_DATA,[IntPtr]::Zero)";

pub const LOCK: &str = "if(-not [U]::LockWorkStation()){exit 1}";
/// WM_SYSCOMMAND, SC_MONITORPOWER, off.
pub const SLEEP_DISPLAY: &str =
    "if(-not [U]::PostMessage([IntPtr]0xFFFF,274,[IntPtr]0xF170,[IntPtr]2)){exit 1}";

/// WM_SETTINGCHANGE makes open windows repaint.
pub const DARK_MODE: &str = "$k='HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize';\
$l=if((Get-ItemProperty $k).AppsUseLightTheme){0}else{1};\
foreach($n in 'AppsUseLightTheme','SystemUsesLightTheme'){Set-ItemProperty $k $n $l -Type DWord};\
[void][U]::SendMessageTimeout([IntPtr]0xFFFF,26,[IntPtr]::Zero,'ImmersiveColorSet',2,200,[IntPtr]::Zero);\
if($l){'off'}else{'on'}";

/// SPI_SETDESKWALLPAPER; 3 = save to the profile and tell open windows.
pub const WALLPAPER: &str = "if(-not [U]::SystemParametersInfo(20,0,$env:ALFRED_PATH,3)){exit 1}";

pub const WIFI: &str = "$a=Get-NetAdapter -Physical|Where-Object{$_.PhysicalMediaType -eq 'Native 802.11'}|\
Select-Object -First 1;if(-not $a){exit 3};\
if($a.Status -eq 'Disabled'){Enable-NetAdapter -Name $a.Name -Confirm:$false;'on'}\
else{Disable-NetAdapter -Name $a.Name -Confirm:$false;'off'}";

pub const BRIGHTNESS: &str = "$b=(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness).CurrentBrightness;\
$n=[Math]::Max(0,[Math]::Min(100,$b+[int]$env:ALFRED_DELTA));\
Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods|\
Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{Timeout=1;Brightness=[byte]$n}|Out-Null";

pub const NOTIFY: &str = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing;\
$n=New-Object Windows.Forms.NotifyIcon;$n.Icon=[Drawing.SystemIcons]::Information;$n.Visible=$true;\
$n.ShowBalloonTip(5000,$env:ALFRED_TITLE,$env:ALFRED_TEXT,'None');Start-Sleep -Seconds 6;$n.Dispose()";

/// Only fixed drives have a Recycle Bin; elsewhere this call would delete for good (exit 3).
pub const RECYCLE: &str = "$p=$env:ALFRED_PATH;if(-not (Test-Path -LiteralPath $p)){exit 1};\
if((New-Object IO.DriveInfo([IO.Path]::GetPathRoot($p))).DriveType -ne 'Fixed'){exit 3};\
Add-Type -AssemblyName Microsoft.VisualBasic;$f=[Microsoft.VisualBasic.FileIO.FileSystem];\
if(Test-Path -LiteralPath $p -PathType Container){$f::DeleteDirectory($p,'OnlyErrorDialogs','SendToRecycleBin')}\
else{$f::DeleteFile($p,'OnlyErrorDialogs','SendToRecycleBin')}";

pub const CLIP_GET: &str = "Get-Clipboard -Raw";
pub const CLIP_SET: &str = "[Console]::InputEncoding=New-Object Text.UTF8Encoding $false;\
$t=[Console]::In.ReadToEnd();if($t){Set-Clipboard -Value $t}else{Set-Clipboard -Value $null}";

/// The named browser, which fails when it is not installed; without a name the default one.
pub const OPEN_URL: &str = "if($env:ALFRED_EXE){Start-Process $env:ALFRED_EXE -ArgumentList $env:ALFRED_URL}\
else{Start-Process $env:ALFRED_URL}";
/// The Start menu entry of that name, with or without "Microsoft" before it, else a program Windows can find, else an entry that begins
/// with the name as whole words ("Telegram" is "Telegram Desktop", but "Word" is not "WordPad").
/// "YouTube" is not "YouTube Music": the caller opens the website when this fails.
pub const OPEN_APP: &str = "$n=$env:ALFRED_NAME;$all=@();try{$all=@(Get-StartApps)}catch{};\
function open($a){Start-Process ('shell:AppsFolder\\'+$a.AppID);exit 0};\
foreach($w in $n,('Microsoft '+$n)){\
$a=$all|Where-Object{$_.Name -eq $w}|Select-Object -First 1;if($a){open $a}};\
try{Start-Process -FilePath $env:ALFRED_APP;exit 0}catch{};\
$a=$all|Where-Object{$_.Name.StartsWith($n+' ','OrdinalIgnoreCase') -and $_.Name -ne 'YouTube Music'}|\
Select-Object -First 1;\
if($a){open $a};exit 1";
/// Asks every window of the program to close, as its X does. Exit 3: it has no window.
/// shortcut: for "explorer" this may reach the desktop too, leave that out if a caller ever closes it.
pub const QUIT: &str = "$p=@(Get-Process|Where-Object{$_.ProcessName -eq $env:ALFRED_APP -and \
$_.MainWindowHandle -ne 0});if($p.Count -eq 0){exit 3};$bad=0;\
foreach($x in $p){taskkill /PID $x.Id|Out-Null;if($LASTEXITCODE){$bad=1}};exit $bad";

pub const DEFAULT_BROWSER: &str = "(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\Shell\\Associations\\\
UrlAssociations\\https\\UserChoice').ProgId";

const RUN_KEY: &str = "$k='HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run';";
pub fn run_key(rest: &str) -> String {
    format!("{RUN_KEY}{rest}")
}
/// An empty ALFRED_CMD turns it off. JARVIS_AI is the legacy entry.
pub const AUTOSTART_SET: &str = "if($env:ALFRED_CMD){Set-ItemProperty $k 'ALFRED_AI' $env:ALFRED_CMD}\
else{Remove-ItemProperty $k 'ALFRED_AI' -ErrorAction SilentlyContinue};\
Remove-ItemProperty $k 'JARVIS_AI' -ErrorAction SilentlyContinue;exit 0";
pub const AUTOSTART_GET: &str = "(Get-ItemProperty $k).ALFRED_AI";

/// Core Audio through COM. Only the methods that are called have real signatures; the others are
/// placeholders that keep the vtable order.
pub const AUDIO: &str = r#"Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IVol {
  int a(); int b(); int c(); int d();
  int SetLevel(float v, IntPtr ctx);
  int e();
  int GetLevel(out float v);
  int f(); int g(); int h(); int i();
  int SetMute([MarshalAs(UnmanagedType.Bool)] bool m, IntPtr ctx);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IDev { int Activate(ref Guid iid, int cls, IntPtr p, [MarshalAs(UnmanagedType.IUnknown)] out object o); }
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IEnum { int a(); int Default(int flow, int role, out IDev d); }
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class Devices {}
[Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMan { int a(); int b(); int Sessions(out ISessions s); }
[Guid("E2F5BB11-0570-40CA-ACDD-3AA01277DEE8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface ISessions { int Count(out int n); int Get(int i, [MarshalAs(UnmanagedType.IUnknown)] out object s); }
[Guid("bfb7ff88-7239-4fc9-8fa2-07c950be9c6d"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface ICtl { int a(); int b(); int c(); int d(); int e(); int f(); int g(); int h(); int i(); int j(); int k(); int Pid(out uint p); }
[Guid("87CE5498-68D6-44E5-9215-6DA47EF883D8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface ISimple { int Set(float v, IntPtr ctx); int Get(out float v); }
public static class A {
  static object Activate(Guid iid) {
    IDev d; Marshal.ThrowExceptionForHR(((IEnum)new Devices()).Default(0, 1, out d));
    object o; Marshal.ThrowExceptionForHR(d.Activate(ref iid, 23, IntPtr.Zero, out o));
    return o;
  }
  static IVol Speaker() { return (IVol)Activate(typeof(IVol).GUID); }
  public static int Get() { float v; Marshal.ThrowExceptionForHR(Speaker().GetLevel(out v)); return (int)Math.Round(v * 100); }
  public static void Set(int p) { Marshal.ThrowExceptionForHR(Speaker().SetLevel(p / 100f, IntPtr.Zero)); }
  public static void Mute(bool m) { Marshal.ThrowExceptionForHR(Speaker().SetMute(m, IntPtr.Zero)); }
  // set < 0 only lists; lines are "name<TAB>percent".
  public static List<string> Apps(string name, int set) {
    var found = new List<string>();
    ISessions all; Marshal.ThrowExceptionForHR(((IMan)Activate(typeof(IMan).GUID)).Sessions(out all));
    int n; all.Count(out n);
    for (int i = 0; i < n; i++) {
      object s; all.Get(i, out s);
      uint pid; ((ICtl)s).Pid(out pid);
      if (pid == 0) continue;
      string app;
      try { app = Process.GetProcessById((int)pid).ProcessName; } catch { continue; }
      var vol = (ISimple)s;
      if (set >= 0) {
        if (!string.Equals(app, name, StringComparison.OrdinalIgnoreCase)) continue;
        Marshal.ThrowExceptionForHR(vol.Set(set / 100f, IntPtr.Zero));
      }
      float v; vol.Get(out v);
      found.Add(app + "\t" + (int)Math.Round(v * 100));
    }
    return found;
  }
}
'@;"#;

pub const VOLUME_GET: &str = "[A]::Get()";
pub const VOLUME_SET: &str = "[A]::Set([int]$env:ALFRED_PERCENT)";
pub const VOLUME_MUTE: &str = "[A]::Mute($env:ALFRED_MUTED -eq '1')";
pub const MEDIA_LIST: &str = "[A]::Apps('',-1)";
/// Lines of "percent<TAB>name". One failure does not stop the others. Exit 3: none of them is playing.
pub const MEDIA_SET: &str = "$n=0;$bad=0;foreach($l in ($env:ALFRED_VOLUMES -split [char]10)){\
$v,$a=$l -split [char]9,2;try{$n+=[A]::Apps($a,[int]$v).Count}catch{$bad=1}};\
if($bad){exit 1};if($n -eq 0){exit 3}";
