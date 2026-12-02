# smoke.sh's screenshot taker on Windows (`GITVOLT_SHOT_CMD`, bench.rs): the whole desktop, at a script's `shot`
# line. With -Resolution, sets the screen's size instead (a runner's starts at 1024x768), best effort.
#   smoke-shot.ps1 <pid> <out.png>
#   smoke-shot.ps1 -Resolution 1920x1080
param([string]$AppPid, [string]$Out, [string]$Resolution)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SmokeScreen {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] public struct DEVMODE {
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string dmDeviceName;
    public short dmSpecVersion, dmDriverVersion, dmSize, dmDriverExtra; public int dmFields;
    public int dmPositionX, dmPositionY, dmDisplayOrientation, dmDisplayFixedOutput;
    public short dmColor, dmDuplex, dmYResolution, dmTTOption, dmCollate;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string dmFormName;
    public short dmLogPixels; public int dmBitsPerPel, dmPelsWidth, dmPelsHeight, dmDisplayFlags, dmDisplayFrequency;
    public int dmICMMethod, dmICMIntent, dmMediaType, dmDitherType, dmReserved1, dmReserved2, dmPanningWidth, dmPanningHeight;
  }
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool EnumDisplaySettings(string d, int m, ref DEVMODE dm);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettings(ref DEVMODE d, int f);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public static int Resolution(int w, int h) {
    var d = new DEVMODE(); d.dmSize = (short)Marshal.SizeOf(d);
    EnumDisplaySettings(null, -1, ref d);
    d.dmPelsWidth = w; d.dmPelsHeight = h; d.dmFields = 0x80000 | 0x100000;
    return ChangeDisplaySettings(ref d, 0);
  }
}
'@
# The screen's pixels, whatever its scale.
[SmokeScreen]::SetProcessDPIAware() | Out-Null
if ($Resolution) {
  $w, $h = $Resolution -split 'x'
  $set = [SmokeScreen]::Resolution([int]$w, [int]$h)
  Write-Host "smoke: resolution $Resolution, ChangeDisplaySettings=$set; the screen is $([SmokeScreen]::GetSystemMetrics(0))x$([SmokeScreen]::GetSystemMetrics(1))"
  exit 0
}
# The virtual screen: every monitor.
$x = [SmokeScreen]::GetSystemMetrics(76); $y = [SmokeScreen]::GetSystemMetrics(77)
$w = [SmokeScreen]::GetSystemMetrics(78); $h = [SmokeScreen]::GetSystemMetrics(79)
$bmp = New-Object System.Drawing.Bitmap $w, $h
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
