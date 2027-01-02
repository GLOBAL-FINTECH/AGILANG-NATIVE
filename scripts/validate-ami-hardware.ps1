param(
    [Parameter(Mandatory)]
    [switch]$ConfirmDevices
)
$ErrorActionPreference = 'Stop'
if (-not $ConfirmDevices) {
    throw 'Pass -ConfirmDevices only when you authorize microphone access and speaker playback.'
}
$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
$OldLib = $env:AGILANG_RUNTIME_LIB
$OldVulkan = $env:AGILANG_TEST_VULKAN
$TranscriptStarted = $false
try {
    $LogDir = Join-Path $Root ('build/ami-hardware-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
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
    $Target = Join-Path $Root 'target-ami-hardware'
    Run-Checked cargo @('build','--locked','--release','-p','agilang-native-cli','-p','agilang-runtime-abi','--features','agilang-runtime-abi/vulkan','--target-dir',$Target)
    $Tool = Join-Path $Target 'release/agilang.exe'
    $env:AGILANG_RUNTIME_LIB = Join-Path $Target 'release/agilang_runtime_abi.lib'
    if (!(Test-Path $env:AGILANG_RUNTIME_LIB)) { throw 'Isolated runtime library missing' }
    foreach ($Probe in @('runtime_followup','runtime_lifetime','sleep_probe','text_owned','cpu_matmul_probe','audio_device_probe','audio_capture_rate','audio_capture_stress','gpu_matmul','vulkan_cache_probe','gpu_tensor_probe','gpu_adamw_probe','gpu_kernel_probe')) {
        Write-Host "Running $Probe"
        Run-Checked $Tool @('run',"examples/native/$Probe.agi")
        Write-Host "PASS $Probe"
    }
    $Exe = Join-Path $LogDir 'audio-handles.exe'
    $Obj = Join-Path $LogDir 'audio-handles.obj'
    Run-Checked cl.exe @('/nologo','/std:c11','/O2',"/Fe:$Exe","/Fo:$Obj",'crates/agilang-codegen-c/tests/c_runtime/windows_audio_handles.c')
    Run-Checked $Exe @()
    $env:AGILANG_TEST_VULKAN = '1'
    Run-Checked cargo @('test','--locked','-p','agilang-runtime-accelerator','--features','vulkan','--target-dir',$Target,'hardware_gpu_matmul_opt_in')
    Write-Host 'PASS: physical microphone, speaker and strict Vulkan acceptance probes.'
    Write-Host 'Device unplug/recovery still requires a separate manual test. No global installation changed.'
}
finally {
    if ($TranscriptStarted) { Stop-Transcript }
    $env:AGILANG_RUNTIME_LIB = $OldLib
    $env:AGILANG_TEST_VULKAN = $OldVulkan
    Pop-Location
}
