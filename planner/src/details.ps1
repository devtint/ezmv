# Read-only query 2: everything the safety checks need about the drives.
# Runs through "powershell -Command", so it must not contain double quotes.
# Input: environment variables EZMV_TARGET, EZMV_DONOR and EZMV_STAGING (one
# letter each, EZMV_STAGING may be missing) and EZMV_PID (the planner itself,
# which is not listed as a running program). Output: ASCII JSON.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$WarningPreference = 'SilentlyContinue'   # warnings go to stdout too
function Out-Ascii($Object) {
    $json = ConvertTo-Json -InputObject $Object -Depth 6 -Compress
    [regex]::Replace($json, '[^\x00-\x7f]', { param($m) '\u{0:x4}' -f [int][char]$m.Value })
}
function Get-VolumeInfo([string]$Letter) {
    $v = Get-Volume -DriveLetter $Letter
    @{
        FileSystem = [string]$v.FileSystem
        Label      = [string]$v.FileSystemLabel
        Size       = [int64]$v.Size
        Free       = [int64]$v.SizeRemaining
    }
}
function Get-BitLockerInfo([string]$Letter) {
    try {
        $b = Get-BitLockerVolume -MountPoint ($Letter + ':')
        if ($b) {
            return @{
                Protection = [string]$b.ProtectionStatus
                Status     = [string]$b.VolumeStatus
                Lock       = [string]$b.LockStatus
            }
        }
    } catch { }
    return $null
}
try {
    $target = $env:EZMV_TARGET
    $donor = $env:EZMV_DONOR
    $staging = $env:EZMV_STAGING

    $dirty = $false
    $wmi = Get-CimInstance Win32_Volume -Filter ('DriveLetter=''' + $donor + ':''') -ErrorAction SilentlyContinue
    if ($wmi -and $wmi.DirtyBitSet -eq $true) { $dirty = $true }

    $pageFiles = @(Get-CimInstance Win32_PageFileUsage -ErrorAction SilentlyContinue | ForEach-Object { [string]$_.Name })

    $programs = @(Get-Process | Where-Object { [string]$_.Id -ne $env:EZMV_PID } | ForEach-Object {
        $path = $null
        try { $path = $_.Path } catch { }
        if ($path -and $path.ToUpper().StartsWith($donor.ToUpper() + ':\')) {
            @{ Name = [string]$_.ProcessName; Path = [string]$path }
        }
    })

    $battery = @(Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue)
    $onBattery = ($battery.Count -gt 0 -and @(1, 4, 5) -contains [int]$battery[0].BatteryStatus)

    $winRe = $null
    $text = ''
    try { $text = (& reagentc.exe /info | Out-String) } catch { }
    if ($text -match 'harddisk(\d+)\\partition(\d+)') {
        $winRe = @{ Disk = [int]$Matches[1]; Partition = [int]$Matches[2] }
    }

    # only asked for when the data drive has to shrink; it can take a while
    $sizeMin = $null
    $sizeMinError = ''
    $stagingVolume = $null
    if ($staging) {
        try { $stagingVolume = Get-VolumeInfo $staging } catch { }
    } else {
        try { $sizeMin = [int64](Get-PartitionSupportedSize -DriveLetter $donor).SizeMin }
        catch { $sizeMinError = [string]$_.Exception.Message }
    }

    Out-Ascii @{
        DonorVolume     = Get-VolumeInfo $donor
        DonorDirty      = $dirty
        DonorSizeMin    = $sizeMin
        DonorSizeError  = $sizeMinError
        PageFiles       = $pageFiles
        Programs        = $programs
        OnBattery       = $onBattery
        TargetBitLocker = Get-BitLockerInfo $target
        DonorBitLocker  = Get-BitLockerInfo $donor
        WinRe           = $winRe
        StagingVolume   = $stagingVolume
    }
} catch {
    Out-Ascii @{ Error = [string]$_.Exception.Message }
}
