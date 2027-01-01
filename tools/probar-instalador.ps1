# Prueba del instalador de LocalContext en Windows Sandbox.
# Comprueba que existe WindowsSandbox.exe y un único instalador en
# target\paquete\salida, crea target\paquete\prueba\resultados (nueva),
# genera el .wsb y lo abre. Espera con límite de 10 minutos a
# resultados\fin.txt, muestra el resumen y devuelve 0 solo si todo pasa.
# Con -SoloGenerar genera el .wsb sin abrirlo (y sin exigir
# WindowsSandbox.exe): sirve para validar el archivo sin lanzar nada.
# Con wsb.exe se lanza la prueba desde fuera con
# `wsb exec --id <id> -r ExistingLogin -c "<orden>"` (sin LogonCommand),
# reintentando hasta 90 s solo mientras no exista resultados\resumen.txt,
# y al terminar se cierra con `wsb stop --id` solo el Sandbox abierto por
# este script, salvo con -MantenerAbierto. Si ya hay un Sandbox abierto
# al empezar, se detiene sin tocarlo: no es nuestro. Sin wsb.exe se usa
# LogonCommand como antes y no se cierra el Sandbox a la fuerza.
# Funciona en Windows PowerShell 5.1 y en PowerShell 7.
param(
    [switch]$SoloGenerar,
    [switch]$MantenerAbierto
)

$ErrorActionPreference = 'Stop'

function Stop-WithError {
    param([string]$Message)
    Write-Error $Message -ErrorAction Continue
    exit 1
}

function Get-WsbExe {
    $cmd = Get-Command 'wsb.exe' -ErrorAction SilentlyContinue
    if ($null -ne $cmd -and -not [string]::IsNullOrWhiteSpace($cmd.Source)) {
        return $cmd.Source
    }
    foreach ($ruta in @(
            (Join-Path $env:SystemRoot 'System32\wsb.exe'),
            (Join-Path $env:SystemRoot 'SysWOW64\wsb.exe')
        )) {
        if (Test-Path -LiteralPath $ruta) {
            return $ruta
        }
    }
    return $null
}

function Get-SandboxIds {
    param([string]$WsbExe)
    try {
        $salida = & $WsbExe list --raw 2>$null
        if (-not $salida) {
            return @()
        }
        $json = (($salida -join "`n") | ConvertFrom-Json -ErrorAction Stop)
        if ($null -eq $json.WindowsSandboxEnvironments) {
            return @()
        }
        return @($json.WindowsSandboxEnvironments | ForEach-Object { $_.Id } | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    } catch {
        return @()
    }
}

function Stop-Sandbox {
    param(
        [string]$WsbExe,
        [string]$Id,
        [switch]$MantenerAbierto
    )
    if ([string]::IsNullOrWhiteSpace($WsbExe) -or [string]::IsNullOrWhiteSpace($Id)) {
        return
    }
    if ($MantenerAbierto) {
        Write-Host "Sandbox $Id mantenido abierto (-MantenerAbierto)."
        return
    }
    try {
        & $WsbExe stop --id $Id | Out-Null
        Write-Host "Sandbox cerrado: $Id"
    } catch {
        Write-Host "No se pudo cerrar el Sandbox ${Id}: $($_.Exception.Message)"
    }
}

$scriptDir = $PSScriptRoot
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $scriptDir '..'))
$salidaDir = Join-Path $repoRoot 'target\paquete\salida'
$pruebaDir = Join-Path $repoRoot 'target\paquete\prueba'
$resultadosDir = Join-Path $pruebaDir 'resultados'
$wsbPath = Join-Path $pruebaDir 'LocalContext-prueba.wsb'
$innerScript = Join-Path $scriptDir 'probar-instalador-dentro.ps1'

# Un único instalador en salida.
$setupFiles = @()
if (Test-Path -LiteralPath $salidaDir) {
    $setupFiles = @(Get-ChildItem -LiteralPath $salidaDir -Filter 'LocalContext-Setup-*.exe' -File -ErrorAction SilentlyContinue)
}
if ($setupFiles.Count -ne 1) {
    Stop-WithError "Se esperaba un único LocalContext-Setup-*.exe en $salidaDir y se encontraron $($setupFiles.Count)."
}
$setupPath = $setupFiles[0].FullName

if (-not (Test-Path -LiteralPath $innerScript)) {
    Stop-WithError "No se encontró el script interior: $innerScript"
}

# Solo al abrir de verdad: el .wsb se puede generar sin el Sandbox.
if (-not $SoloGenerar) {
    $sandboxExe = Join-Path $env:SystemRoot 'System32\WindowsSandbox.exe'
    if (-not (Test-Path -LiteralPath $sandboxExe)) {
        Stop-WithError "No se encontró WindowsSandbox.exe en $sandboxExe. Activa la función Windows Sandbox y reinicia el equipo antes de lanzar la prueba."
    }
}

$wsbExe = Get-WsbExe
$usarWsb = ($null -ne $wsbExe)

# Si ya hay un Sandbox abierto al empezar, detente: no es nuestro.
# Solo se comprueba al abrir de verdad y solo con wsb.exe.
if (-not $SoloGenerar -and $usarWsb) {
    $existentes = @(Get-SandboxIds -WsbExe $wsbExe)
    if ($existentes.Count -gt 0) {
        Stop-WithError "Ya hay un Sandbox abierto (id: $($existentes -join ', ')). No es el Sandbox de esta prueba: ciérralo manualmente y vuelve a lanzar. No se ha abierto ningún Sandbox nuevo ni se han borrado los resultados."
    }
}

# resultados nueva: solo se borra esta carpeta generada por la prueba.
if (Test-Path -LiteralPath $resultadosDir) {
    Remove-Item -LiteralPath $resultadosDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $resultadosDir | Out-Null

# Genera el .wsb: red y portapapeles desactivados; salida y carpeta del
# script en solo lectura; solo resultados con escritura. Con wsb.exe no
# se pone LogonCommand: la prueba se lanza desde fuera con wsb exec.
# Sin wsb.exe, LogonCommand lanza el script interior con Windows
# PowerShell 5.1 del Sandbox.
$logonCommand = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "C:\herramientas\probar-instalador-dentro.ps1" -Resultados "C:\resultados" -Salida "C:\salida"'
$xmlSettings = New-Object System.Xml.XmlWriterSettings
$xmlSettings.Encoding = New-Object System.Text.UTF8Encoding($true)
$xmlSettings.Indent = $true
$xmlSettings.IndentChars = '  '
$writer = [System.Xml.XmlWriter]::Create($wsbPath, $xmlSettings)
try {
    $writer.WriteStartDocument()
    $writer.WriteStartElement('Configuration')
    $writer.WriteStartElement('MappedFolders')
    foreach ($folder in @(
            @{ Host = $salidaDir; Mapped = 'C:\salida'; ReadOnly = $true },
            @{ Host = $scriptDir; Mapped = 'C:\herramientas'; ReadOnly = $true },
            @{ Host = $resultadosDir; Mapped = 'C:\resultados'; ReadOnly = $false }
        )) {
        $writer.WriteStartElement('MappedFolder')
        $writer.WriteElementString('HostFolder', $folder.Host)
        $writer.WriteElementString('ReadOnly', $folder.ReadOnly.ToString().ToLowerInvariant())
        $writer.WriteElementString('SandboxFolder', $folder.Mapped)
        $writer.WriteEndElement()
    }
    $writer.WriteEndElement()
    $writer.WriteElementString('Networking', 'Disabled')
    $writer.WriteElementString('Clipboard', 'Disabled')
    if (-not $usarWsb) {
        $writer.WriteElementString('LogonCommand', $logonCommand)
    }
    $writer.WriteEndElement()
    $writer.WriteEndDocument()
} finally {
    $writer.Close()
}
Write-Host "Generado: $wsbPath"
Write-Host "Instalador: $setupPath"
Write-Host "Resultados: $resultadosDir"

if ($SoloGenerar) {
    exit 0
}

# Abre el Sandbox. Con wsb.exe, lanza el script interior desde fuera
# con wsb exec y espera a que acabe la orden; sin wsb.exe, LogonCommand
# lo lanza al iniciar sesión.
$sandboxId = $null
$sandboxExe = Join-Path $env:SystemRoot 'System32\WindowsSandbox.exe'
Start-Process -FilePath $sandboxExe -ArgumentList ('"' + $wsbPath + '"') | Out-Null
$finPath = Join-Path $resultadosDir 'fin.txt'
$resumenPath = Join-Path $resultadosDir 'resumen.txt'

if ($usarWsb) {
    $orden = 'cmd /c (powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\herramientas\probar-instalador-dentro.ps1 -Resultados "C:\resultados" -Salida "C:\salida") > C:\resultados\consola.txt 2>&1'
    $deadlineLanzar = (Get-Date).AddSeconds(90)
    $lanzado = $false
    while ((Get-Date) -lt $deadlineLanzar -and (-not (Test-Path -LiteralPath $resumenPath))) {
        $ids = @(Get-SandboxIds -WsbExe $wsbExe)
        if ($ids.Count -eq 0) {
            Start-Sleep -Seconds 2
            continue
        }
        if ($null -eq $sandboxId) {
            $sandboxId = $ids[0]
        }
        # Solo mientras no exista resumen.txt: no lanzarla dos veces.
        if (Test-Path -LiteralPath $resumenPath) {
            break
        }
        & $wsbExe exec --id $sandboxId -r ExistingLogin -c $orden
        if (Test-Path -LiteralPath $resumenPath) {
            $lanzado = $true
            break
        }
        if ($LASTEXITCODE -eq 0) {
            $lanzado = $true
            break
        }
        Start-Sleep -Seconds 2
    }
    if (-not $lanzado -and (-not (Test-Path -LiteralPath $resumenPath))) {
        Write-Host 'No se pudo lanzar la prueba dentro del Sandbox en 90 s (sin sesión iniciada o sin id).'
        Stop-Sandbox -WsbExe $wsbExe -Id $sandboxId -MantenerAbierto:$MantenerAbierto
        exit 1
    }
}

# Espera a fin.txt con límite de 10 minutos. Con wsb exec, que espera a
# que acabe la orden, fin.txt ya debería existir; esta espera cubre
# también el modo LogonCommand.
$deadline = (Get-Date).AddMinutes(10)
while (-not (Test-Path -LiteralPath $finPath) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 2
}

if (-not (Test-Path -LiteralPath $finPath)) {
    Write-Host 'No se recibió resultados\fin.txt en 10 minutos.'
    Stop-Sandbox -WsbExe $wsbExe -Id $sandboxId -MantenerAbierto:$MantenerAbierto
    exit 1
}

if (Test-Path -LiteralPath $resumenPath) {
    Get-Content -LiteralPath $resumenPath -Encoding UTF8 | ForEach-Object { Write-Host $_ }
}

$fin = (Get-Content -LiteralPath $finPath -Encoding UTF8 -Raw).Trim()
Stop-Sandbox -WsbExe $wsbExe -Id $sandboxId -MantenerAbierto:$MantenerAbierto
if ($fin -eq 'OK') {
    exit 0
}
Write-Host "La prueba no pasó (fin.txt: $fin)."
exit 1
