#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Presses the buttons of the ezmv window (planner\gui) for real, on a
    throw-away virtual disk (VHD file).

.DESCRIPTION
    Builds an 8 GB virtual disk with the layout  target | recovery | data, then

      1. moves 1 GB with "Start"
      2. stops a second move at the worst moment (files only on the temporary
         drive) and finishes it with "Continue"

    and checks sizes and the SHA-256 of every file after each. The window is
    pointed at the virtual disk; your real disks are never selected. Refuses
    to run when an unfinished ezmv run exists on this computer.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\tests\Test-Window.ps1
#>
param([string]$WorkDir = (Join-Path $env:TEMP 'ezmv-window-test'))
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$ezmv = Join-Path $repo 'ezmv.ps1'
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

# Runs the window with a robot that presses its buttons.
function Invoke-Window([string]$Letter, [switch]$Continue) {
    $env:EZMV_TEST_TARGET = $Letter
    $env:EZMV_TEST_CONTINUE = $null
    if ($Continue) { $env:EZMV_TEST_CONTINUE = '1' }
    # cargo reports on its error output, which must not stop this script
    $ErrorActionPreference = 'Continue'
    & cargo.exe test --locked --release --manifest-path (Join-Path $repo 'planner\Cargo.toml') -p ezmv-ui --test window -- --ignored --exact real_run 2>&1 | ForEach-Object { Write-Host "    | $_" }
    return ($LASTEXITCODE -eq 0)
}

function Test-Result([string]$Name, [int64]$TargetSize) {
    Update-HostStorageCache
    Check ($Name + ': the target has the right size') ([math]::Abs([int64](Get-Partition -DriveLetter $tL).Size - $TargetSize) -le 1MB)
    Check ($Name + ': the resume file is gone') (-not (Test-Path $statePath))
    $bad = 0
    foreach ($rel in $manifest.Keys) {
        if ((Get-Sha256 ('\\?\' + $dL + ':\' + $rel)) -ne $manifest[$rel]) { $bad++ }
    }
    Check ($Name + ': all ' + $manifest.Count + ' files have identical content') ($manifest.Count -gt 0 -and $bad -eq 0)
    Check ($Name + ': no other files appeared') ((Get-Tree ($dL + ':\')).Files.Count -eq $manifest.Count)
    Check ($Name + ': no unallocated space is left') ([int64](Get-Disk -Number $diskNo).LargestFreeExtent -le 16MB)
}

$recoveryType = '{de94bba4-06d1-4d40-a16a-bfd50179d6ac}'
$vhd = Join-Path $WorkDir 'ezmv-test.vhd'
$statePath = Join-Path $env:ProgramData 'ezmv\state.json'
$mounted = $false

if (Test-Path $statePath) { throw ('An ezmv run is not finished on this computer (' + $statePath + '). Finish it first.') }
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
    $tL = Get-FreeLetter
    $tp = New-Partition -DiskNumber $diskNo -Size 2GB -DriveLetter $tL
    Format-Volume -Partition $tp -FileSystem NTFS -NewFileSystemLabel 'EZMV_TARGET' -Confirm:$false | Out-Null
    $null = New-Partition -DiskNumber $diskNo -Size 200MB -GptType $recoveryType
    $dL = Get-FreeLetter
    $dpart = New-Partition -DiskNumber $diskNo -UseMaximumSize -DriveLetter $dL
    Format-Volume -Partition $dpart -FileSystem NTFS -NewFileSystemLabel 'EZMV_DATA' -Confirm:$false | Out-Null
    Start-Sleep -Seconds 2

    $rng = New-Object System.Random 5
    New-Item -ItemType Directory -Path ($dL + ':\docs\deep') | Out-Null
    foreach ($i in 1..8) {
        $b = New-Object byte[] (3MB); $rng.NextBytes($b)
        [System.IO.File]::WriteAllBytes(($dL + ':\docs\deep\file' + $i + '.bin'), $b)
    }
    $manifest = @{}
    $tree = Get-Tree ($dL + ':\')
    foreach ($rel in $tree.Files) { $manifest[$rel] = Get-Sha256 ($tree.Base + '\' + $rel) }
    $size = [int64](Get-Partition -DriveLetter $tL).Size

    Write-Host ''
    Write-Host '1. Start' -ForegroundColor Cyan
    Check 'Start: the window says Done' (Invoke-Window $tL)
    Test-Result 'Start' ($size + 1GB)

    Write-Host ''
    Write-Host '2. Continue' -ForegroundColor Cyan
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ezmv -Target $tL -GiveGB 1 -Yes -StopAfterPhase 5 | Out-Null
    $mid = Read-State $statePath
    Update-HostStorageCache
    Check 'Continue: the move was stopped after step 5, the data drive is gone' ($mid -and [int]$mid.Phase -eq 5 -and -not (Get-Partition -DriveLetter $dL -ErrorAction SilentlyContinue))
    Check 'Continue: the window says Done' (Invoke-Window $tL -Continue)
    Test-Result 'Continue' ($size + 2GB)
}
catch {
    Write-Host ('TEST ERROR: ' + $_.Exception.Message) -ForegroundColor Red
    $script:Failed++
}
finally {
    # a resume file for the virtual disk is of no use without it
    $left = Read-State $statePath
    if ($left -and $mounted -and [int]$left.DiskNumber -eq $diskNo) { Remove-Item $statePath -Force }
    if ($mounted) { try { Dismount-DiskImage -ImagePath $vhd | Out-Null } catch { } }
    Start-Sleep -Seconds 1
    try { Remove-Item $WorkDir -Recurse -Force } catch { Write-Host ('cleanup: ' + $_.Exception.Message) -ForegroundColor Yellow }
}

Write-Host ''
if ($script:Failed -eq 0) {
    Write-Host 'Window test passed.' -ForegroundColor Green
    exit 0
}
Write-Host ($script:Failed.ToString() + ' check(s) failed.') -ForegroundColor Red
exit 1
