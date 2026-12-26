# A restore point before Windows is changed. Prints why there is none and ends with 1.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
$key = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore'
$often = 'SystemRestorePointCreationFrequency'
function Read-Points { try { @(Get-ComputerRestorePoint) } catch { @() } }
function Read-Newest { $n = 0; foreach ($p in Read-Points) { $n = [Math]::Max($n, [int]$p.SequenceNumber) }; $n }
# Checkpoint-Computer alone does not prove there is a point: it only warns when it makes none
function New-Point {
    $old = Read-Newest
    Checkpoint-Computer -Description 'WinRust' -RestorePointType MODIFY_SETTINGS -WarningAction SilentlyContinue
    foreach ($i in 1..10) { if ((Read-Newest) -gt $old) { return }; Start-Sleep -Milliseconds 500 }
    $day = (Get-Date).AddHours(-24)
    if (-not @(Read-Points | Where-Object { $_.ConvertToDateTime($_.CreationTime) -gt $day })) { throw 'no restore point from the last 24 hours' }
}
$set = $false
try {
    # Windows makes none when the last is less than a day old, unless this says 0; put back afterwards
    try {
        $was = (Get-ItemProperty $key -Name $often -ErrorAction SilentlyContinue).$often
        if ($was -ne 0 -or $null -eq $was) { Set-ItemProperty $key -Name $often -Value 0 -Type DWord; $set = $true }
    } catch { }
    try { New-Point } catch {
        $first = $_.Exception.Message
        # System Protection is off on many computers: the window said it would be turned on
        try { Enable-ComputerRestore -Drive ($env:SystemDrive + '\') } catch { throw ($first + ' / ' + $_.Exception.Message) }
        New-Point
    }
} catch {
    $why = $_.Exception.Message
    $off = @(Get-Service VSS, swprv -ErrorAction SilentlyContinue | Where-Object { $_.StartType -eq 'Disabled' } | ForEach-Object { $_.Name })
    if ($off) { $why += ' (services disabled: ' + ($off -join ', ') + ')' }
    [Console]::Out.Write($why)
    exit 1
} finally {
    if ($set) {
        try { if ($null -eq $was) { Remove-ItemProperty $key -Name $often } else { Set-ItemProperty $key -Name $often -Value $was -Type DWord } } catch { }
    }
}
