#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Checks that the Rust planner (planner\) gives the same plan as
    ezmv.ps1 -PlanOnly, on a throw-away virtual disk (VHD file).

.DESCRIPTION
    Builds an 8 GB virtual disk with the layout  target | recovery | data,
    runs both programs against it, compares their plans line by line, and
    checks that the planner left the disk as it was. Your real disks are never
    selected.

.EXAMPLE
    cargo build --release --manifest-path planner\Cargo.toml
    powershell -ExecutionPolicy Bypass -File .\tests\Test-Planner.ps1
#>
param(
    [string]$Planner = (Join-Path (Split-Path $PSScriptRoot -Parent) 'planner\target\release\ezmv-plan.exe'),
    [string]$WorkDir = (Join-Path $env:TEMP 'ezmv-planner-test')
)
$ErrorActionPreference = 'Stop'
$ezmv = Join-Path (Split-Path $PSScriptRoot -Parent) 'ezmv.ps1'
. $ezmv

$script:Failed = 0
function Check([string]$Name, [bool]$Condition) {
    if ($Condition) {
        Write-Host ('  PASS  ' + $Name) -ForegroundColor Green
    } else {
        Write-Host ('  FAIL  ' + $Name) -ForegroundColor Red
        $script:Failed++
    }
}

# The numbered steps and the result line, with single spaces and without the
# separators in numbers, which depend on the regional format in ezmv.ps1.
function Get-PlanLines($Output) {
    return @($Output | ForEach-Object { ("$_" -replace '\s+', ' ' -replace '(?<=\d)[.,](?=\d)', '').Trim() } | Where-Object { $_ -match '^(\d+\. |Result: )' })
}

function Get-DiskText([int]$DiskNumber) {
    return ((Get-Layout $DiskNumber | ForEach-Object { "$($_.Guid) $($_.Offset) $($_.Size) $($_.GptType)" }) -join '; ')
}

function Compare-Plan([string]$Name, [string[]]$ScriptArgs, [string[]]$PlannerArgs) {
    Write-Host ''
    Write-Host $Name -ForegroundColor Cyan
    $old = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ezmv -PlanOnly -Yes -StatePath $statePath @ScriptArgs
    $new = & $Planner @PlannerArgs
    $code = $LASTEXITCODE
    $new | ForEach-Object { Write-Host ('    ' + $_) }
    $a = Get-PlanLines $old
    $b = Get-PlanLines $new
    Check 'planner exits with 0' ($code -eq 0)
    Check 'ezmv.ps1 printed 10 steps and a result' ($a.Count -eq 11)
    Check 'both plans are the same' (($a -join "`n") -ceq ($b -join "`n"))
    if (($a -join "`n") -cne ($b -join "`n")) {
        Write-Host '  ezmv.ps1 printed:' -ForegroundColor Yellow
        $old | ForEach-Object { Write-Host ('    ' + $_) }
    }
}

$recoveryType = '{de94bba4-06d1-4d40-a16a-bfd50179d6ac}'
$vhd = Join-Path $WorkDir 'ezmv-test.vhd'
$statePath = Join-Path $WorkDir 'state\state.json'
$mounted = $false

if (Test-Path $WorkDir) { throw ($WorkDir + ' already exists. Remove it or choose another -WorkDir.') }
New-Item -ItemType Directory -Path $WorkDir | Out-Null

try {
    Write-Host 'Building the virtual disk' -ForegroundColor Cyan
    $dp = Join-Path $WorkDir 'create.txt'
    Set-Content -Path $dp -Encoding ASCII -Value ('create vdisk file="' + $vhd + '" maximum=8192 type=expandable')
    & diskpart.exe /s $dp | Out-Null
    if (-not (Test-Path $vhd)) { throw 'diskpart could not create the virtual disk.' }
    Mount-DiskImage -ImagePath $vhd -NoDriveLetter | Out-Null
    $mounted = $true
    $diskNo = [int](Get-DiskImage -ImagePath $vhd | Get-Disk).Number
    Initialize-Disk -Number $diskNo -PartitionStyle GPT

    $label = 'DATA_' + [char]0xC4
    $tL = Get-FreeLetter
    $tp = New-Partition -DiskNumber $diskNo -Size 2GB -DriveLetter $tL
    Format-Volume -Partition $tp -FileSystem NTFS -NewFileSystemLabel 'EZMV_TARGET' -Confirm:$false | Out-Null
    $null = New-Partition -DiskNumber $diskNo -Size 200MB -GptType $recoveryType
    $dL = Get-FreeLetter
    $dpart = New-Partition -DiskNumber $diskNo -UseMaximumSize -DriveLetter $dL
    Format-Volume -Partition $dpart -FileSystem NTFS -NewFileSystemLabel $label -Confirm:$false | Out-Null
    Start-Sleep -Seconds 2
    [System.IO.File]::WriteAllBytes(($dL + ':\file.bin'), (New-Object byte[] (40MB)))
    New-Item -ItemType Directory -Path ($dL + ':\docs'), ($tL + ':\linktarget\inside') | Out-Null
    & cmd.exe /c mklink /J ($dL + ':\docs\link') ($tL + ':\linktarget') | Out-Null
    Write-VolumeCache -DriveLetter $dL
    $before = Get-DiskText $diskNo

    $snapshot = Join-Path $WorkDir 'snapshot.json'
    Compare-Plan 'Temporary drive' @('-Target', $tL, '-GiveGB', '1') @('--target', $tL, '--give-gb', '1', '--save-snapshot', $snapshot)
    $staging = Join-Path $WorkDir 'staging folder'
    Compare-Plan 'Staging folder' @('-Target', $tL, '-GiveGB', '2', '-StagingPath', $staging) @('--target', $tL, '--give-gb', '2', '--staging-path', $staging)

    # A stand-in for reagentc.exe that says Windows Recovery lives on the
    # virtual disk, so the plan has to include a new recovery partition.
    $rec = Get-Layout $diskNo | Where-Object { "$($_.GptType)" -eq $recoveryType }
    $fakeDir = Join-Path $WorkDir 'fake'
    New-Item -ItemType Directory -Path $fakeDir | Out-Null
    $location = 'harddisk' + $diskNo + '\partition' + $rec.PartitionNumber + '\Recovery'
    Add-Type -OutputType ConsoleApplication -OutputAssembly (Join-Path $fakeDir 'reagentc.exe') -TypeDefinition ('class P { static void Main() { System.Console.WriteLine(@"' + $location + '"); } }')
    $oldPath = $env:PATH
    $env:PATH = $fakeDir + ';' + $oldPath
    try {
        Compare-Plan 'New recovery partition' @('-Target', $tL, '-GiveGB', '1') @('--target', $tL, '--give-gb', '1')
        $text = (& $Planner --target $tL) -join "`n"
        Check 'the plan creates a recovery partition' ($text -like '*Create a hidden recovery partition*')
        $max = 0
        if ($text -match 'possible: 1 to (\d+) GB') { $max = [int]$Matches[1] }
        Compare-Plan ('The most that is possible (' + $max + ' GB)') @('-Target', $tL, '-GiveGB', "$max") @('--target', $tL, '--give-gb', "$max")
        $null = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ezmv -PlanOnly -Yes -StatePath $statePath -Target $tL -GiveGB ($max + 1)
        Check 'ezmv.ps1 refuses 1 GB more' ($LASTEXITCODE -eq 1)
        $null = & $Planner --target $tL --give-gb ($max + 1)
        Check 'the planner refuses 1 GB more' ($LASTEXITCODE -eq 1)
    } finally {
        $env:PATH = $oldPath
    }

    Write-Host ''
    Write-Host 'Details' -ForegroundColor Cyan
    $saved = [System.IO.File]::ReadAllText($snapshot) | ConvertFrom-Json
    Check 'label with a special letter is read correctly' ($saved.Details.DonorVolume.Label -ceq $label)
    Check 'junction is listed and not followed' (@($saved.Details.Links).Count -eq 1 -and $saved.Details.Links[0] -eq 'docs\link')
    Check 'every folder could be read' ($saved.Details.UnreadableFolders -eq 0)

    $null = & $Planner --target $tL --give-gb 100
    Check 'an impossible size exits with 1' ($LASTEXITCODE -eq 1)
    $null = & $Planner --target $tL --staging-path ($dL + ':\x')
    Check 'staging on the data drive exits with 1' ($LASTEXITCODE -eq 1)

    Check 'the disk was not changed' ((Get-DiskText $diskNo) -ceq $before)
    Check 'the staging folder was not created' (-not (Test-Path $staging))
}
catch {
    Write-Host ('TEST ERROR: ' + $_.Exception.Message) -ForegroundColor Red
    $script:Failed++
}
finally {
    if ($mounted) { try { Dismount-DiskImage -ImagePath $vhd | Out-Null } catch { } }
    Start-Sleep -Seconds 1
    try { Remove-Item $WorkDir -Recurse -Force } catch { Write-Host ('cleanup: ' + $_.Exception.Message) -ForegroundColor Yellow }
}

Write-Host ''
if ($script:Failed -eq 0) {
    Write-Host 'Planner test passed.' -ForegroundColor Green
    exit 0
}
Write-Host ($script:Failed.ToString() + ' check(s) failed.') -ForegroundColor Red
exit 1
