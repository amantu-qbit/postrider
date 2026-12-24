# Installs what is in .\files as a user would, starts it, and removes it again. For release.yml, on a machine that is
# thrown away afterwards.
$ErrorActionPreference = 'Stop'
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"$' | Select-Object -First 1).Matches[0].Groups[1].Value
$scratch = Join-Path $env:RUNNER_TEMP 'postrider'
New-Item -ItemType Directory $scratch | Out-Null
$env:POSTRIDER_LOG = 'info'

$setup = Get-Item files\*.exe
$done = Start-Process $setup.FullName -ArgumentList '/S' -Wait -PassThru
if ($done.ExitCode -ne 0) { throw "The installer ends with $($done.ExitCode)" }

$entry = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' | Where-Object DisplayName -eq 'Postrider'
if (-not $entry) { throw 'Windows does not know that Postrider is installed' }
if ($entry.DisplayVersion -ne $version) { throw "Windows knows version $($entry.DisplayVersion) instead of $version" }
$folder = $entry.InstallLocation.Trim('"')
$program = Join-Path $folder 'postrider.exe'
"Installed in $folder"

# Start it with an empty folder, and see that a window comes up and stays.
$run = Start-Process $program -ArgumentList '--data-dir', "$scratch\data" -PassThru `
  -RedirectStandardOutput "$scratch\out.txt" -RedirectStandardError "$scratch\err.txt"
$seen = $false
foreach ($second in 1..60) {
  Start-Sleep 1
  $run.Refresh()
  if ($run.HasExited) { break }
  if ($run.MainWindowTitle -like '*Postrider*') { $seen = $true; break }
}
Start-Sleep 5
$run.Refresh()
if ($run.HasExited -or -not $seen) {
  Get-Content "$scratch\out.txt", "$scratch\err.txt"
  $how = if ($run.HasExited) { "It has ended with $($run.ExitCode)" } else { "Its window is called '$($run.MainWindowTitle)'" }
  throw "The program does not start. $how"
}
"It has started"
Stop-Process -Id $run.Id -Force
Start-Sleep 2

$uninstall = $entry.UninstallString.Trim('"')
Start-Process $uninstall -ArgumentList '/S' -Wait
foreach ($second in 1..30) { if (Test-Path $program) { Start-Sleep 1 } }
if (Test-Path $program) { throw 'The program is still there after it was removed' }
"It is gone again"
