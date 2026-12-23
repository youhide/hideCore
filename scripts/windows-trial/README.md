# Trials of ADR 0033 on Windows: not finished

Begun as scripts for the first points of
[ADR 0033](../../docs/adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md), and left
as they were when the trials went on by hand on a Windows computer. **None of them has run
on Windows, and none has run whole anywhere.** They are for reading.

- `1-reload.ps1`, `common.ps1`, `remove.ps1`: file events. PowerShell reads them without an
  error, which is all that was checked.
- `linux/watch.py`, `linux/vsock.py`, `linux/box.sh`: the Linux side of the first three trials.
  Nothing on Windows calls the last two yet.
