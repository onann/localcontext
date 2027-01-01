# Empaqueta LocalContext: compila en release (solo con --target-dir
# target\paquete), genera el instalador de Inno Setup, el ZIP portable y
# SHA256SUMS.txt en target\paquete\salida. No ejecuta el instalador.
# Funciona en Windows PowerShell 5.1 y en PowerShell 7.
$ErrorActionPreference = 'Stop'

function Stop-WithError {
    param([string]$Message)
    Write-Error $Message -ErrorAction Continue
    exit 1
}

function Test-PathExists {
    param([string]$Path)
    return Test-Path -LiteralPath $Path
}

$scriptDir = $PSScriptRoot
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $scriptDir '..'))
$targetDir = Join-Path $repoRoot 'target\paquete'
$exePath = Join-Path $targetDir 'release\localcontext.exe'
$salidaDir = Join-Path $targetDir 'salida'
$issPath = Join-Path $repoRoot 'installer\localcontext.iss'
$licensePath = Join-Path $repoRoot 'LICENSE'
$noticesPath = Join-Path $repoRoot 'THIRD-PARTY-NOTICES.txt'

if (-not (Test-PathExists $issPath)) {
    Stop-WithError "No se encontró el script de Inno Setup: $issPath"
}
if (-not (Test-PathExists $licensePath)) {
    Stop-WithError "No se encontró LICENSE: $licensePath"
}
if (-not (Test-PathExists $noticesPath)) {
    Stop-WithError "No se encontró THIRD-PARTY-NOTICES.txt: $noticesPath"
}

# Localiza cargo.
$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
if ($null -eq $cargoCmd -or [string]::IsNullOrEmpty($cargoCmd.Source)) {
    Stop-WithError 'No se encontró cargo en el PATH. Instala rustup con el target x86_64-pc-windows-gnu.'
}
$cargoPath = $cargoCmd.Source

# Rutas de Cargo, rustup y del repositorio, calculadas al ejecutar.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
# Cada elemento entre paréntesis: sin ellos, PowerShell une la expresión
# con + y la siguiente con un espacio y $remaps queda como una sola cadena.
$remaps = @(
    ('--remap-path-prefix=' + $cargoHome + '=cargo'),
    ('--remap-path-prefix=' + $rustupHome + '=rustup'),
    ('--remap-path-prefix=' + $repoRoot + '=localcontext')
)
$encodedRustflags = $remaps -join [char]31

$hadEncodedRustflags = Test-Path -LiteralPath 'Env:CARGO_ENCODED_RUSTFLAGS'
$oldEncodedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
$buildExitCode = 0
$env:CARGO_ENCODED_RUSTFLAGS = $encodedRustflags
try {
    & $cargoPath build --release --locked --target-dir $targetDir
    $buildExitCode = $LASTEXITCODE
} finally {
    if ($hadEncodedRustflags) {
        $env:CARGO_ENCODED_RUSTFLAGS = $oldEncodedRustflags
    } else {
        Remove-Item -LiteralPath 'Env:CARGO_ENCODED_RUSTFLAGS' -ErrorAction SilentlyContinue
    }
}
if ($buildExitCode -ne 0) {
    Stop-WithError "cargo build falló con el código $buildExitCode."
}
if (-not (Test-PathExists $exePath)) {
    Stop-WithError "No se generó el ejecutable: $exePath"
}

# Versión leída del propio .exe, con tres partes visibles (0.1.0): el
# .exe guarda cuatro (0.1.0.0) y aquí se descartan el cuarto componente
# y los ceros de relleno, igual que en el instalador.
$versionInfo = (Get-Item -LiteralPath $exePath).VersionInfo
$version = $versionInfo.ProductVersion
if ([string]::IsNullOrEmpty($version) -or $version -notmatch '^\d+(\.\d+)*$') {
    Stop-WithError "Versión no válida en el .exe: '$version'."
}
$versionParts = $version.Split('.')
while ($versionParts.Count -lt 3) {
    $versionParts += '0'
}
$version = $versionParts[0..2] -join '.'

# La ruta del perfil del usuario no debe aparecer en el .exe, ni en ASCII
# ni en UTF-16, ni con barras invertidas ni con barras.
if ([string]::IsNullOrEmpty($env:USERPROFILE)) {
    Stop-WithError 'La variable USERPROFILE está vacía; no se puede comprobar el .exe.'
}
$exeBytes = [System.IO.File]::ReadAllBytes($exePath)
$profileVariants = @($env:USERPROFILE, ($env:USERPROFILE.Replace('\', '/')))
$foundProfile = $false
foreach ($variant in $profileVariants) {
    $asciiText = [System.Text.Encoding]::ASCII.GetString($exeBytes)
    if ($asciiText.IndexOf($variant, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
        $foundProfile = $true
    }
    $unicodeText = [System.Text.Encoding]::Unicode.GetString($exeBytes)
    if ($unicodeText.IndexOf($variant, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
        $foundProfile = $true
    }
}
if ($foundProfile) {
    Stop-WithError "El .exe contiene la ruta del perfil del usuario ($env:USERPROFILE). No se genera el paquete."
}

# Localiza ISCC.exe.
$isccPath = $null
$isccCmd = Get-Command ISCC -ErrorAction SilentlyContinue
if ($null -ne $isccCmd -and -not [string]::IsNullOrEmpty($isccCmd.Source)) {
    $isccPath = $isccCmd.Source
} else {
    $candidates = @()
    if ($env:LOCALAPPDATA) {
        $candidates += Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
    }
    if ($env:ProgramFiles) {
        $candidates += Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'
    }
    foreach ($candidate in $candidates) {
        if (Test-PathExists $candidate) {
            $isccPath = $candidate
            break
        }
    }
}
if ([string]::IsNullOrEmpty($isccPath)) {
    Stop-WithError 'No se encontró ISCC.exe (Inno Setup 6). Instálalo con: winget install -e --id JRSoftware.InnoSetup'
}

New-Item -ItemType Directory -Force -Path $salidaDir | Out-Null

# Antes de generar, borra solo los artefactos anteriores de este script en
# salida: al subir la versión, el instalador anterior quedaría y el script
# fallaría al esperar un único instalador. Nada más de la carpeta.
foreach ($stale in @(Get-ChildItem -LiteralPath $salidaDir -Filter 'LocalContext-Setup-*.exe' -File)) {
    Remove-Item -LiteralPath $stale.FullName -Force
}
foreach ($stale in @(Get-ChildItem -LiteralPath $salidaDir -Filter 'LocalContext-*-portable.zip' -File)) {
    Remove-Item -LiteralPath $stale.FullName -Force
}
$staleHashes = Join-Path $salidaDir 'SHA256SUMS.txt'
if (Test-PathExists $staleHashes) {
    Remove-Item -LiteralPath $staleHashes -Force
}

# ISCC lee la versión del .exe indicado en MyAppExe. Sin comillas en los
# valores: el preprocesador de Inno Setup las interpretaría como parte del
# nombre de archivo (fallo verificado con una ruta con comillas).
& $isccPath "/DMyAppExe=$exePath" "/DOutputDir=$salidaDir" $issPath
if ($LASTEXITCODE -ne 0) {
    Stop-WithError "ISCC falló con el código $LASTEXITCODE."
}
$setupFiles = @(Get-ChildItem -LiteralPath $salidaDir -Filter 'LocalContext-Setup-*.exe' -File)
if ($setupFiles.Count -ne 1) {
    Stop-WithError "Se esperaba un único instalador en $salidaDir y se encontraron $($setupFiles.Count)."
}
$setupPath = $setupFiles[0].FullName

# ZIP portable: solo el .exe, LICENSE y THIRD-PARTY-NOTICES.txt, en la raíz del ZIP.
$zipPath = Join-Path $salidaDir ('LocalContext-' + $version + '-portable.zip')
$stagingDir = Join-Path $targetDir 'portable-tmp'
if (Test-PathExists $stagingDir) {
    Remove-Item -LiteralPath $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $stagingDir | Out-Null
try {
    Copy-Item -LiteralPath $exePath -Destination $stagingDir -Force
    Copy-Item -LiteralPath $licensePath -Destination $stagingDir -Force
    Copy-Item -LiteralPath $noticesPath -Destination $stagingDir -Force
    Compress-Archive -Path (Join-Path $stagingDir '*') -DestinationPath $zipPath -Force
    if (-not $?) {
        Stop-WithError "Compress-Archive falló al crear $zipPath."
    }
} finally {
    if (Test-PathExists $stagingDir) {
        Remove-Item -LiteralPath $stagingDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
if (-not (Test-PathExists $zipPath)) {
    Stop-WithError "No se generó el ZIP portable: $zipPath"
}

# SHA256SUMS.txt con el formato "<hash>  <nombre de archivo>".
$hashLines = @()
foreach ($file in @($setupPath, $zipPath)) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $hashLines += $hash + '  ' + [System.IO.Path]::GetFileName($file)
}
$hashesPath = Join-Path $salidaDir 'SHA256SUMS.txt'
[System.IO.File]::WriteAllText($hashesPath, ($hashLines -join "`n") + "`n", [System.Text.Encoding]::ASCII)

Write-Host "Versión: $version"
Write-Host "Instalador: $setupPath ($((Get-Item -LiteralPath $setupPath).Length) bytes)"
Write-Host "Portable: $zipPath ($((Get-Item -LiteralPath $zipPath).Length) bytes)"
Write-Host "Hashes: $hashesPath"
