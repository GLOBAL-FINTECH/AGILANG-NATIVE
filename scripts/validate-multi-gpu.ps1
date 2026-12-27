param(
    [switch]$NvidiaOnly
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
$OldLib = $env:AGILANG_RUNTIME_LIB
$OldTrace = $env:AGILANG_TRACE_MULTI_GPU
$OldNvidia = $env:AGILANG_TEST_NVIDIA_MULTI_GPU
$OldMulti = $env:AGILANG_TEST_MULTI_GPU
$TranscriptStarted = $false
try {
    $LogDir = Join-Path $Root ('build/multi-gpu-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
    New-Item -ItemType Directory -Path $LogDir -Force | Out-Null
    Start-Transcript -Path (Join-Path $LogDir 'validation.txt')
    $TranscriptStarted = $true
    function Run-Checked {
        param([string]$Program, [string[]]$Arguments)
        & $Program @Arguments
        if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
    }
    Run-Checked git @('rev-parse','HEAD')
    Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,PNPDeviceID
    $Target = Join-Path $Root 'target-multi-gpu'
    Run-Checked cargo @('build','--locked','--release','-p','agilang-native-cli','-p','agilang-runtime-abi','--features','agilang-runtime-abi/vulkan','--target-dir',$Target)
    $env:AGILANG_RUNTIME_LIB = Join-Path $Target 'release/agilang_runtime_abi.lib'
    $Tool = Join-Path $Target 'release/agilang.exe'
    if (!(Test-Path $env:AGILANG_RUNTIME_LIB)) { throw 'Isolated runtime library missing' }
    $env:AGILANG_TRACE_MULTI_GPU = '1'
    if ($NvidiaOnly) {
        $env:AGILANG_TEST_NVIDIA_MULTI_GPU = '1'
        $Test = 'hardware_nvidia_multi_gpu_opt_in'
        $Probe = 'nvidia_multi_gpu_probe'
    } else {
        $env:AGILANG_TEST_MULTI_GPU = '1'
        $Test = 'hardware_multi_gpu_opt_in'
        $Probe = 'multi_gpu_probe'
    }
    Run-Checked cargo @('test','--locked','-p','agilang-runtime-accelerator','--features','vulkan','--target-dir',$Target,$Test,'--','--nocapture')
    Run-Checked $Tool @('run',"examples/native/$Probe.agi")
    Write-Host 'PASS: strict multi-GPU hardware and AGILANG language probes. No global installation changed.'
}
finally {
    if ($TranscriptStarted) { Stop-Transcript }
    $env:AGILANG_RUNTIME_LIB = $OldLib
    $env:AGILANG_TRACE_MULTI_GPU = $OldTrace
    $env:AGILANG_TEST_NVIDIA_MULTI_GPU = $OldNvidia
    $env:AGILANG_TEST_MULTI_GPU = $OldMulti
    Pop-Location
}
