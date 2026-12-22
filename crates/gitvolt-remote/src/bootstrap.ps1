# The remote agent's bootstrap on a Windows machine (docs/decisions/remote-agent.md, "Windows machines"): what
# bootstrap.sh does on Linux, with the same words to the app. ssh's command line only starts Windows PowerShell with a
# short loader (`bootstrap::LOADER`), which says `GITVOLT-BOOT WINDOWS`; the app answers with this script's size and
# bytes, its values first (`bootstrap::windows_script`):
#   $Version  the agent's version, which `--version` must answer ('' for any: a local build);
#   $KeyX, $KeyA  the folder keys of the x86_64 and aarch64 agents ('' when the app has none);
#   $Where    the folder: tmp (%LOCALAPPDATA%\Temp\gitvolt-agent), cache (%LOCALAPPDATA%\gitvolt-agent, only with the
#             user's OK) or an absolute path the user named;
#   $Keep     whether the agent stays after the connection ends;
#   $Session  the app's connection, in hex ('' for none).
# `$i` is the loader's: the connection's stdin, read raw. (PowerShell's names ignore case: `$w` would be `$W`.)
#
# Windows has no exec: this PowerShell starts the agent with its own stdin and stdout, waits for it, and then removes
# it when it isn't kept (a running program can't remove its own file). While it does it holds the subfolder's `.lock`
# open, sharing reads and writes but not deletion: whoever removes an agent's subfolder opens `.lock` for itself alone
# first, so it's never one another connection starts or runs from (folder.rs does the same).
#
# The folder is checked by its path, and used by it later: `$pin`, an open handle on the folder itself, keeps another
# account that may delete what's in its parent (the temp folder's ACL may let one) from putting its own in between.
#
# It reads all the app sends before it writes: sshd stops passing a program's output on while its input waits.
#
# Comments are whole lines (they're left out of what's sent), and the file is ASCII.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$out = [Console]::OpenStandardOutput()
$lock = $null
$temps = @()
$left = [long]0

function Say($s) {
  $s = "GITVOLT-BOOT $s" -replace '[\r\n]+', ' '
  if ($s.Length -gt 1000) { $s = $s.Substring(0, 1000) }
  $b = [Text.Encoding]::UTF8.GetBytes("$s`n")
  $out.Write($b, 0, $b.Length)
  $out.Flush()
}
function Line {
  $l = ''
  while (($c = $i.ReadByte()) -gt 10) { $l += [char]$c }
  $l
}
# The rest of an upload that failed, read so the app hears why.
function Drain {
  $b = New-Object byte[] 65536
  while ($script:left -gt 0 -and ($n = $i.Read($b, 0, [Math]::Min($script:left, $b.Length))) -gt 0) { $script:left -= $n }
}
function Fail($s) {
  foreach ($t in $script:temps) { try { [IO.File]::Delete($t) } catch { } }
  if ($script:lock) { $script:lock.Close(); Remove-Agent $true }
  Drain
  Say "FAIL $s"
  exit 3
}
function Why($e) { $e.Exception.GetBaseException().Message }
# What a failed write is told as: a full disk, or `$s`.
function WFail($s) {
  $free = [long]::MaxValue
  try { $free = ([IO.DriveInfo]$b.Substring(0, 1)).AvailableFreeSpace } catch { }
  if ($free -lt 20MB) { Fail "space $b" }
  Fail $s
}
# Removes the agent's subfolder unless someone else starts or runs from it; `$unused`: only one without an agent.
function Remove-Agent($unused) {
  for ($n = 0; $n -lt 20; $n++) {
    if ($unused -and [IO.File]::Exists($bin)) { return }
    try {
      $x = [IO.File]::Open("$d\.lock", 'Open', 'ReadWrite', 'Delete')
    } catch { return }
    try {
      foreach ($f in [IO.Directory]::GetFiles($d)) { if ([IO.Path]::GetFileName($f) -ne '.lock') { [IO.File]::Delete($f) } }
      [IO.File]::Delete("$d\.lock")
      $x.Close()
      [IO.Directory]::Delete($d)
      return
    } catch {
      # The system may hold the program a moment after it ends (a virus scan).
      $x.Close()
      Start-Sleep -Milliseconds 100
    }
  }
}

# The machine's own: the process's is AMD64 on ARM64 when an x86_64 shell (Git Bash) started this.
$a = [Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITECTURE', 'Machine')
if (!$a) { $a = $env:PROCESSOR_ARCHITECTURE }
switch ($a) {
  'AMD64' { $a = 'windows-x86_64'; $k = $KeyX }
  'ARM64' { $a = 'windows-aarch64'; $k = $KeyA }
  default { Fail "platform Windows $a" }
}
if (-not $k) { Fail "noagent $a" }

$local = [Environment]::GetFolderPath('LocalApplicationData')
if (-not $local -and $Where -notmatch ':') { Fail 'nofolder %LOCALAPPDATA%' }
switch ($Where) {
  'tmp' { $b = [IO.Path]::Combine($local, 'Temp', 'gitvolt-agent') }
  'cache' { $b = [IO.Path]::Combine($local, 'gitvolt-agent') }
  default { $b = $Where }
}

# The folder: this user's alone. Made with an ACL of its own (a temp folder may let other accounts in, and hands that
# down); one that's there already is checked, and refused rather than repaired: a folder, not a link or a junction, owned
# by this user or the administrators (who own what an administrator's session makes), and open to no one else.
$type = [Security.Principal.SecurityIdentifier]
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User
$trusted = @($me.Value, 'S-1-5-18', 'S-1-5-32-544')
# Whether `$p` is such a folder. `$parent`: it's the one a folder the user named is in, which others may read and add to
# (as they may to a drive's root, TrustedInstaller's), but not delete or replace, nor what's in it (DELETE, WRITE_DAC,
# WRITE_OWNER, FILE_DELETE_CHILD, GENERIC_ALL).
function Ours($p, $parent) {
  $at = [int][IO.File]::GetAttributes($p)
  if (-not ($at -band 16) -or ($at -band 1024)) { return $false }
  $may = $trusted
  if ($parent) { $may += 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464' }
  $acl = [IO.Directory]::GetAccessControl($p, 'Owner,Access')
  if ($may -notcontains $acl.GetOwner($type).Value) { return $false }
  $may += 'S-1-3-0', 'S-1-3-4'
  foreach ($r in $acl.GetAccessRules($true, $true, $type)) {
    if ($r.AccessControlType -ne 'Allow' -or $may -contains $r.IdentityReference.Value) { continue }
    if (-not $parent) { return $false }
    if (-not ([int]$r.PropagationFlags -band 2) -and ([int]$r.FileSystemRights -band 0x100D0040)) { return $false }
  }
  $true
}
# An open handle on `$p` itself (a link too, not what it leads to) that doesn't share deletion: while it's open, no one
# renames, removes or replaces it. .NET opens files only, so this is its own, private CreateFile.
function Hold($p) {
  $open = [object].Assembly.GetType('Microsoft.Win32.Win32Native')
  if ($open) { $open = $open.GetMethod('SafeCreateFile', 40) }
  if (-not $open) { Fail 'dotnet SafeCreateFile' }
  $h = $open.Invoke($null, @($p, 1, [IO.FileShare]'ReadWrite', $null, [IO.FileMode]'Open', 0x02200000, [IntPtr]::Zero))
  if ($h.IsInvalid) { Fail "folder $p" }
  $h
}
$in = [IO.Path]::GetDirectoryName($b)
if (@('tmp', 'cache') -notcontains $Where -and [IO.Directory]::Exists($in)) {
  $ok = $false
  try { $ok = Ours $in $true } catch { }
  if (-not $ok) { Fail "parent $in" }
}
if (-not [IO.Directory]::Exists($b) -and -not [IO.File]::Exists($b)) {
  if (-not [IO.Directory]::Exists($in)) { Fail "nofolder $b" }
  try {
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner($me)
    foreach ($s in $trusted) {
      $rule = New-Object Security.AccessControl.FileSystemAccessRule((New-Object $type $s), 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')
      $acl.AddAccessRule($rule)
    }
    [void][IO.Directory]::CreateDirectory($b, $acl)
  } catch { WFail "nofolder $b" }
}
$pin = Hold $b
$ok = $false
try { $ok = Ours $b } catch { }
if (-not $ok) { Fail "folder $b" }

$name = 'dev'
if ($Version) { $name = $Version }
$d = "$b\agent-$name-$k"
$bin = "$d\gitvolt-agent.exe"
$ok = $true
for ($n = 0; ; $n++) {
  try {
    [void][IO.Directory]::CreateDirectory($d)
    $ok = Ours $d
    if (-not $ok) { break }
    $lock = [IO.File]::Open("$d\.lock", 'OpenOrCreate', 'ReadWrite', 'ReadWrite')
    break
  } catch {
    # Another connection's end is removing it.
    if ($n -ge 50) { WFail "nofolder $d" }
    Start-Sleep -Milliseconds 100
  }
}
# Again, now that nothing above `.lock` can be renamed while it's open. A folder that isn't ours is left as it is.
$bad = $d
if ($ok) {
  $ok = $false
  try { if (Ours $b) { $ok = Ours $d } else { $bad = $b } } catch { }
}
if (-not $ok) {
  if ($lock) { $lock.Close(); $lock = $null }
  Fail "folder $bad"
}

# What starting the agent failed with: '' when `--version` answers as it must.
function Check {
  $p = New-Object Diagnostics.ProcessStartInfo $bin, '--version'
  $p.UseShellExecute = $false
  $p.CreateNoWindow = $true
  $p.RedirectStandardInput = $true
  $p.RedirectStandardOutput = $true
  try {
    $c = [Diagnostics.Process]::Start($p)
    $c.StandardInput.Close()
    $said = $c.StandardOutput.ReadToEnd().Trim()
    $c.WaitForExit()
  } catch {
    $e = $_.Exception.GetBaseException()
    # Blocked by a policy (AppLocker, Software Restriction, App Control), or as a virus; anything else isn't a block.
    if (@(5, 225, 226, 1260, 4551) -contains $e.NativeErrorCode) { return "blocked $b|$($e.Message)" }
    return "start $($e.Message)"
  }
  if ($Version -and $said -eq "gitvolt-agent $Version") { return '' }
  if (-not $Version -and $said -like 'gitvolt-agent ?*') { return '' }
  "start $said (exit code $($c.ExitCode))"
}

if (-not [IO.File]::Exists($bin) -or (Check)) {
  Say "NEED $a gzip raw"
  $f, $size, $sum = (Line).Split(' ')
  if (@('gzip', 'raw') -notcontains $f) { Fail "protocol unknown format $f" }
  if ($size -notmatch '^[1-9][0-9]{0,9}$') { Fail "protocol bad size $size" }
  $size = [long]$size
  $left = $size
  $t = "$d\upload-$PID.exe"
  $temps = @("$t.part", $t)
  try {
    $to = [IO.File]::Create("$t.part")
    try {
      $buf = New-Object byte[] 262144
      while ($left -gt 0) {
        $n = $i.Read($buf, 0, [Math]::Min($left, $buf.Length))
        if ($n -le 0) { break }
        $left -= $n
        $to.Write($buf, 0, $n)
      }
    } finally { $to.Close() }
  } catch { WFail "upload writing it failed: $(Why $_)" }
  if ($left -gt 0) { $left = 0; Fail 'upload it arrived short' }
  try {
    $r = [IO.File]::OpenRead("$t.part")
    try {
      $h = (New-Object Security.Cryptography.SHA256Cng).ComputeHash($r)
      if ([BitConverter]::ToString($h).Replace('-', '') -ne $sum) { $sum = '' } else {
        if ($f -eq 'gzip') {
          $r.Position = 0
          $to = [IO.File]::Create($t)
          try { (New-Object IO.Compression.GZipStream $r, ([IO.Compression.CompressionMode]::Decompress)).CopyTo($to) } finally { $to.Close() }
        }
      }
    } finally { $r.Close() }
  } catch { WFail "upload unpacking it failed: $(Why $_)" }
  if (-not $sum) { Fail 'upload it arrived damaged (SHA-256)' }
  try {
    if ($f -eq 'raw') { [IO.File]::Move("$t.part", $t) }
    # One there already is another start's of this moment (kept: this one's then goes), or damaged.
    if ([IO.File]::Exists($bin) -and (Check)) { [IO.File]::Delete($bin) }
    if (-not [IO.File]::Exists($bin)) { [IO.File]::Move($t, $bin) }
  } catch {
    if (-not [IO.File]::Exists($bin)) { WFail "upload moving it in place failed: $(Why $_)" }
  }
  foreach ($x in $temps) { try { [IO.File]::Delete($x) } catch { } }
  $why = Check
  if ($why) {
    try { [IO.File]::Delete($bin) } catch { }
    Fail $why
  }
}

$p = New-Object Diagnostics.ProcessStartInfo $bin, "--stdio --root `"$b`""
$p.UseShellExecute = $false
if (-not $Keep) { $p.Arguments += ' --remove-on-exit' }
if ($Session) { $p.Arguments += " --session $Session" }
Say 'READY'
try { $c = [Diagnostics.Process]::Start($p) } catch {
  [Console]::Error.WriteLine("gitvolt-agent: $(Why $_)")
  exit 3
}
$c.WaitForExit()
$lock.Close()
if (-not $Keep) { Remove-Agent $false }
exit $c.ExitCode
