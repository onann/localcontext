# Prueba del instalador de LocalContext en Windows Sandbox.
# Comprueba que existe WindowsSandbox.exe y un único instalador en
# target\paquete\salida, crea target\paquete\prueba\resultados (nueva),
# genera el .wsb y lo abre. Espera con límite de 6 minutos a
# resultados\fin.txt, muestra el resumen y devuelve 0 solo si todo pasa.
# No cierra el Sandbox a la fuerza.
# Con -SoloGenerar genera el .wsb sin abrirlo (y sin exigir
# WindowsSandbox.exe): sirve para validar el archivo sin lanzar nada.
# Funciona en Windows PowerShell 5.1 y en PowerShell 7.
param(
    [switch]$SoloGenerar
)

$ErrorActionPreference = 'Stop'

function Stop-WithError {
    param([string]$Message)
    Write-Error $Message -ErrorAction Continue
    exit 1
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

# resultados nueva: solo se borra esta carpeta generada por la prueba.
if (Test-Path -LiteralPath $resultadosDir) {
    Remove-Item -LiteralPath $resultadosDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $resultadosDir | Out-Null

# Genera el .wsb: red y portapapeles desactivados; salida y carpeta del
# script en solo lectura; solo resultados con escritura. LogonCommand
# lanza el script interior con Windows PowerShell 5.1 del Sandbox.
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
    $writer.WriteElementString('LogonCommand', $logonCommand)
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

# Abre el Sandbox y espera a fin.txt con límite de 6 minutos.
Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\WindowsSandbox.exe') -ArgumentList ('"' + $wsbPath + '"') | Out-Null
$finPath = Join-Path $resultadosDir 'fin.txt'
$resumenPath = Join-Path $resultadosDir 'resumen.txt'
$deadline = (Get-Date).AddMinutes(6)
while (-not (Test-Path -LiteralPath $finPath) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 2
}

if (-not (Test-Path -LiteralPath $finPath)) {
    Write-Host 'No se recibió resultados\fin.txt en 6 minutos. El Sandbox no se cierra a la fuerza.'
    exit 1
}

if (Test-Path -LiteralPath $resumenPath) {
    Get-Content -LiteralPath $resumenPath -Encoding UTF8 | ForEach-Object { Write-Host $_ }
}

$fin = (Get-Content -LiteralPath $finPath -Encoding UTF8 -Raw).Trim()
if ($fin -eq 'OK') {
    exit 0
}
Write-Host "La prueba no pasó (fin.txt: $fin)."
exit 1
