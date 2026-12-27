# Read-only query 1: the disk that holds the target drive.
# Runs through "powershell -Command", so it must not contain double quotes.
# Input: environment variable EZMV_TARGET (one letter). Output: ASCII JSON.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$WarningPreference = 'SilentlyContinue'   # warnings go to stdout too
function Out-Ascii($Object) {
    $json = ConvertTo-Json -InputObject $Object -Depth 6 -Compress
    [regex]::Replace($json, '[^\x00-\x7f]', { param($m) '\u{0:x4}' -f [int][char]$m.Value })
}
function Get-LetterText($Value) { ([string]$Value).Trim([char]0).Trim() }
try {
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        Out-Ascii @{ NotAdmin = $true }
        exit
    }

    # an unfinished ezmv run
    $state = $null
    $stateFolder = Join-Path $env:ProgramData 'ezmv'
    $statePath = Join-Path $stateFolder 'state.json'
    $folderOwner = $null
    if (Test-Path -LiteralPath $stateFolder) {
        $folderOwner = [string](Get-Acl -LiteralPath $stateFolder).GetOwner([Security.Principal.SecurityIdentifier]).Value
    }
    if (Test-Path -LiteralPath $statePath) {
        $owner = (Get-Acl -LiteralPath $statePath).GetOwner([Security.Principal.SecurityIdentifier]).Value
        $state = @{
            Text  = [System.IO.File]::ReadAllText($statePath)
            Owner = [string]$owner
        }
    }

    Update-HostStorageCache
    $target = Get-Partition -DriveLetter $env:EZMV_TARGET
    $disk = Get-Disk -Number $target.DiskNumber
    $partitions = @(Get-Partition -DiskNumber $target.DiskNumber | Sort-Object Offset | ForEach-Object {
        @{
            Number  = [int]$_.PartitionNumber
            Letter  = Get-LetterText $_.DriveLetter
            Type    = [string]$_.Type
            GptType = [string]$_.GptType
            Offset  = [int64]$_.Offset
            Size    = [int64]$_.Size
        }
    })
    $letters = @(Get-Volume | ForEach-Object { Get-LetterText $_.DriveLetter } | Where-Object { $_ })
    $letters += @(Get-PSDrive -PSProvider FileSystem | ForEach-Object { [string]$_.Name })

    Out-Ascii @{
        Disk = @{
            Number            = [int]$disk.Number
            Name              = [string]$disk.FriendlyName
            Size              = [int64]$disk.Size
            PartitionStyle    = [string]$disk.PartitionStyle
            LargestFreeExtent = [int64]$disk.LargestFreeExtent
        }
        TargetLetter = $env:EZMV_TARGET
        Partitions   = $partitions
        UsedLetters  = $letters
        ResumeFile   = $state
        ResumeFolderOwner = $folderOwner
        SystemLetters     = @($env:SystemDrive.Substring(0, 1), $env:ProgramData.Substring(0, 1))
    }
} catch {
    Out-Ascii @{ Error = [string]$_.Exception.Message }
}
