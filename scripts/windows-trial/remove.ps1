# Takes away what the trials made: the distribution hidecore-trial and its folder. The
# results are kept unless -Results is given.
#
#   powershell -ExecutionPolicy Bypass -File remove.ps1 [-Results]
param([switch]$Results)

. (Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) 'common.ps1')

if (-not (Test-Path $Mark)) {
    Say "There is no $Mark`: these scripts made nothing here, and nothing is removed."
    exit 0
}
if ((Get-Distributions) -contains $Name) {
    $gone = Invoke-Wsl @('--unregister', $Name) 300
    if ($gone.Code -ne 0) { throw "WSL did not remove ${Name}: $($gone.Out) $($gone.Err)" }
    Say "The distribution $Name is gone, with its disk."
}
foreach ($one in Get-ChildItem -Force $Room) {
    if ($one.Name -eq 'results' -and -not $Results) { continue }
    if ($one.FullName -eq $Mark) { continue }
    Remove-Item -Recurse -Force $one.FullName
}
if (Test-Path (Join-Path $Room 'results')) {
    Say "The results are still in $(Join-Path $Room 'results')."
} else {
    Remove-Item -Recurse -Force $Room
    Say "$Room is gone."
}
Say (Invoke-Wsl @('--list', '--verbose')).Out
