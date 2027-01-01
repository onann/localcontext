# Prueba del instalador de LocalContext DENTRO de Windows Sandbox.
# Solo debe ejecutarse en el Sandbox: la primera instrucción comprueba el
# usuario WDAGUtilityAccount y sale con error sin hacer nada en otro equipo.
# Windows PowerShell 5.1. Cada comprobación escribe PASA/FALLA con el
# valor observado en resultados\resumen.txt y un fallo no detiene el
# resto. fin.txt se escribe siempre, también si hay una excepción.
param(
    [string]$Resultados = 'C:\resultados',
    [string]$Salida = 'C:\salida'
)

if ($env:USERNAME -ne 'WDAGUtilityAccount') {
    Write-Error 'Este script solo debe ejecutarse dentro de Windows Sandbox (WDAGUtilityAccount); en este PC no se ejecuta.'
    exit 1
}

$ErrorActionPreference = 'Stop'

$script:Fallos = 0
$script:Lineas = @()
$script:Win32Ok = $false
$script:ExcepcionGeneral = $false
$script:CasosEjecutados = 0

function Registrar {
    param(
        [string]$Nombre,
        [bool]$Pasa,
        [string]$Observado = ''
    )
    if (-not $Pasa) {
        $script:Fallos++
    }
    $linea = $(if ($Pasa) { '[PASA] ' } else { '[FALLA] ' }) + $Nombre
    if (-not [string]::IsNullOrEmpty($Observado)) {
        $linea += ' (observado: ' + $Observado + ')'
    }
    Add-Content -LiteralPath $script:ResumenPath -Value $linea -Encoding UTF8
}

function Wait-Until {
    param(
        [scriptblock]$Condicion,
        [int]$TimeoutSec = 30,
        [int]$IntervalMs = 250
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if (& $Condicion) {
            return $true
        }
        Start-Sleep -Milliseconds $IntervalMs
    }
    return (& $Condicion)
}

function Test-ProcesoVivo {
    param([int]$IdProceso)
    return ($null -ne (Get-Process -Id $IdProceso -ErrorAction SilentlyContinue))
}

function Invoke-Instalador {
    param(
        [string]$Argumentos,
        [int]$TimeoutSec = 120
    )
    $inicio = Get-Date
    $proceso = Start-Process -FilePath $script:SetupPath -ArgumentList $Argumentos -PassThru
    if ($null -eq $proceso) {
        return [pscustomobject]@{ ExitCode = -1; ElapsedSec = 0; TimedOut = $true; ProcessId = 0; Process = $null }
    }
    # Leer Handle justo tras arrancar: en PowerShell 5.1, WaitForExit(ms)
    # puede dejar ExitCode vacío si no se ha inicializado el handle.
    try { $null = $proceso.Handle } catch { }
    $salio = $proceso.WaitForExit($TimeoutSec * 1000)
    $codigo = -1
    if ($salio) {
        try {
            $codigo = $proceso.ExitCode
            if ($null -eq $codigo) { $codigo = -1 }
        } catch { $codigo = -1 }
    }
    return [pscustomobject]@{
        ExitCode   = $codigo
        ElapsedSec = [int]((Get-Date) - $inicio).TotalSeconds
        TimedOut   = (-not $salio)
        ProcessId  = $proceso.Id
        Process    = $proceso
    }
}

function Get-RutaDesinstalador {
    # La ruta se obtiene de UninstallString (HKCU), no se supone fija.
    $unidad = Get-UnidadDesinstalacion
    if ($null -eq $unidad -or [string]::IsNullOrWhiteSpace($unidad.UninstallString)) {
        return $null
    }
    $cadena = $unidad.UninstallString.Trim()
    if ($cadena.StartsWith('"')) {
        $fin = $cadena.IndexOf('"', 1)
        if ($fin -gt 1) {
            return $cadena.Substring(1, $fin - 1)
        }
    }
    return ($cadena -split '\s+')[0]
}

function Get-UninsFiles {
    if (-not (Test-Path -LiteralPath $script:AppDir)) {
        return @()
    }
    return @(Get-ChildItem -LiteralPath $script:AppDir -Filter 'unins*.exe' -File -ErrorAction SilentlyContinue)
}

function Test-ProcesoDesinstaladorVivo {
    param([int]$IdProceso = 0)
    if ($IdProceso -ne 0 -and (Test-ProcesoVivo $IdProceso)) {
        return $true
    }
    try {
        $procesos = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'unins*' })
        if ($procesos.Count -gt 0) {
            return $true
        }
    } catch {
    }
    return $false
}

function Wait-DesinstalacionCompleta {
    param(
        [int]$TimeoutSec = 60,
        [int]$IdProceso = 0
    )
    # El desinstalador se copia a sí mismo y unins000.exe se borra un poco
    # después de terminar: reinstalar antes contaría como actualización.
    # Se espera hasta 60 s a que no quede ningún unins*.exe ni la carpeta
    # Programs\LocalContext y a que no siga vivo ningún proceso unins*.
    return (Wait-Until {
            (-not (Test-Path -LiteralPath $script:AppDir)) -and
            ((Get-UninsFiles).Count -eq 0) -and
            (-not (Test-ProcesoDesinstaladorVivo -IdProceso $IdProceso))
        } -TimeoutSec $TimeoutSec)
}

function Invoke-DesinstaladorSilencioso {
    param(
        [string]$RutaDesinstalador,
        [string]$Argumentos,
        [int]$TimeoutSec = 60
    )
    $inicio = Get-Date
    $proceso = Start-Process -FilePath $RutaDesinstalador -ArgumentList $Argumentos -PassThru
    if ($null -eq $proceso) {
        return [pscustomobject]@{ ExitCode = -1; ElapsedSec = 0; TimedOut = $true; ProcessId = 0; Process = $null; DesinstalacionCompleta = $false }
    }
    # Leer Handle justo tras arrancar: en PowerShell 5.1, WaitForExit(ms)
    # puede dejar ExitCode vacío si no se ha inicializado el handle.
    try { $null = $proceso.Handle } catch { }
    $salio = $proceso.WaitForExit($TimeoutSec * 1000)
    $codigo = -1
    if ($salio) {
        try {
            $codigo = $proceso.ExitCode
            if ($null -eq $codigo) { $codigo = -1 }
        } catch { $codigo = -1 }
    }
    $desinstalacionCompleta = $false
    if ($salio -and ($codigo -eq 0)) {
        $desinstalacionCompleta = Wait-DesinstalacionCompleta -TimeoutSec 60 -IdProceso $proceso.Id
    }
    return [pscustomobject]@{
        ExitCode  = $codigo
        ElapsedSec = [int]((Get-Date) - $inicio).TotalSeconds
        TimedOut  = (-not $salio)
        ProcessId = $proceso.Id
        Process   = $proceso
        DesinstalacionCompleta = $desinstalacionCompleta
    }
}

function Copiar-Registro {
    param([string]$Origen, [string]$Destino)
    # Los /LOG ya apuntan a resultados: si origen y destino coinciden,
    # el registro ya está copiado.
    if ([System.IO.Path]::GetFullPath($Origen) -ieq [System.IO.Path]::GetFullPath($Destino)) {
        return
    }
    if (Test-Path -LiteralPath $Origen) {
        Copy-Item -LiteralPath $Origen -Destination $Destino -Force -ErrorAction SilentlyContinue
    }
}

function Get-ValorRun {
    try {
        $propiedades = Get-ItemProperty -LiteralPath $script:RunKey -ErrorAction Stop
        if ($propiedades.PSObject.Properties.Name -contains 'LocalContext') {
            return $propiedades.LocalContext
        }
    } catch {
    }
    return $null
}

function Set-ValorRun {
    param([string]$Valor)
    New-ItemProperty -LiteralPath $script:RunKey -Name 'LocalContext' -Value $Valor -PropertyType String -Force | Out-Null
}

function Borrar-ValorRun {
    Remove-ItemProperty -LiteralPath $script:RunKey -Name 'LocalContext' -ErrorAction SilentlyContinue
}

function Get-UnidadDesinstalacion {
    $base = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
    $claves = @(Get-ChildItem -LiteralPath $base -ErrorAction SilentlyContinue)
    foreach ($clave in $claves) {
        try {
            $propiedades = Get-ItemProperty -LiteralPath $clave.PSPath -ErrorAction Stop
        } catch {
            continue
        }
        if ($propiedades.DisplayName -like 'LocalContext*') {
            return [pscustomobject]@{
                Key            = $clave.PSChildName
                DisplayName    = $propiedades.DisplayName
                DisplayVersion = $propiedades.DisplayVersion
                UninstallString = $propiedades.UninstallString
            }
        }
    }
    return $null
}

function Get-AccesosInicio {
    $programsDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    if (-not (Test-Path -LiteralPath $programsDir)) {
        return @()
    }
    return @(Get-ChildItem -LiteralPath $programsDir -Filter 'LocalContext*.lnk' -Recurse -File -ErrorAction SilentlyContinue)
}

function Get-PortableExeHash {
    param([string]$ZipPath)
    $extraccion = Join-Path $env:TEMP ('LocalContext-portable-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $extraccion | Out-Null
    try {
        Expand-Archive -LiteralPath $ZipPath -DestinationPath $extraccion -Force
        $exe = @(Get-ChildItem -LiteralPath $extraccion -Filter 'localcontext.exe' -File -Recurse -ErrorAction SilentlyContinue)[0]
        if ($null -eq $exe) {
            return $null
        }
        return (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash
    } finally {
        Remove-Item -LiteralPath $extraccion -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function New-Centinela {
    param([string]$Ruta, [string]$Contenido)
    $carpeta = Split-Path -Parent $Ruta
    if (-not [string]::IsNullOrEmpty($carpeta)) {
        New-Item -ItemType Directory -Force -Path $carpeta | Out-Null
    }
    Set-Content -LiteralPath $Ruta -Value $Contenido -Encoding UTF8 -NoNewline
}

function Test-Centinela {
    param([string]$Ruta, [string]$ContenidoEsperado)
    if (-not (Test-Path -LiteralPath $Ruta)) {
        return $false
    }
    return ((Get-Content -LiteralPath $Ruta -Raw -Encoding UTF8) -eq $ContenidoEsperado)
}

function Find-AppWindow {
    return [Win32Prueba]::FindWindowW('LocalContextMain', 'LocalContext')
}

function Wait-AppWindow {
    param([int]$TimeoutSec = 15)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        $hwnd = Find-AppWindow
        if ($hwnd -ne [IntPtr]::Zero) {
            return $hwnd
        }
        Start-Sleep -Milliseconds 250
    }
    return Find-AppWindow
}

function Start-AppAndWaitWindow {
    param([int]$TimeoutSec = 15)
    $proceso = Start-Process -FilePath $script:AppExe -PassThru
    # Leer Handle justo tras arrancar (ver Invoke-Instalador).
    try { $null = $proceso.Handle } catch { }
    $hwnd = Wait-AppWindow -TimeoutSec $TimeoutSec
    return [pscustomobject]@{ Process = $proceso; Hwnd = $hwnd }
}

function Suspend-Process {
    param([int]$IdProceso)
    # PROCESS_SUSPEND_RESUME (0x0800): hace falta para suspender/reanudar.
    $handle = [Win32Prueba]::OpenProcess(0x0800, $false, $IdProceso)
    if ($handle -eq [IntPtr]::Zero) {
        return $false
    }
    try {
        return ([Win32Prueba]::NtSuspendProcess($handle) -eq 0)
    } finally {
        [Win32Prueba]::CloseHandle($handle) | Out-Null
    }
}

function Resume-Process {
    param([int]$IdProceso)
    # PROCESS_SUSPEND_RESUME (0x0800): hace falta para suspender/reanudar.
    $handle = [Win32Prueba]::OpenProcess(0x0800, $false, $IdProceso)
    if ($handle -eq [IntPtr]::Zero) {
        return $false
    }
    try {
        return ([Win32Prueba]::NtResumeProcess($handle) -eq 0)
    } finally {
        [Win32Prueba]::CloseHandle($handle) | Out-Null
    }
}

function Get-TextoDialogo {
    param([IntPtr]$Hwnd)
    $lineas = @()
    try {
        $ventana = [Win32Prueba]::GetWindowInfo($Hwnd)
        if ($null -ne $ventana) {
            $lineas += 'Ventana: ' + $ventana.Title + ' (clase ' + $ventana.ClassName + ', HWND ' + $Hwnd.ToInt64() + ')'
        }
    } catch {
    }
    # Texto por UIAutomation; si no está disponible, solo se usan los
    # controles Win32 de más abajo.
    try {
        $raiz = [System.Windows.Automation.AutomationElement]::FromHandle($Hwnd)
        $condicion = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button)
        $todos = $raiz.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condicion)
        foreach ($elemento in $todos) {
            if (-not [string]::IsNullOrEmpty($elemento.Current.Name)) {
                $lineas += 'Boton UIA: ' + $elemento.Current.Name
            }
        }
        $condicionTexto = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Text)
        $textos = $raiz.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condicionTexto)
        foreach ($elemento in $textos) {
            if (-not [string]::IsNullOrEmpty($elemento.Current.Name)) {
                $lineas += 'Texto UIA: ' + $elemento.Current.Name
            }
        }
    } catch {
    }
    try {
        foreach ($hijo in @([Win32Prueba]::GetChildWindows($Hwnd))) {
            if (-not [string]::IsNullOrEmpty($hijo.Text)) {
                $lineas += 'Control Win32 (' + $hijo.ClassName + '): ' + $hijo.Text
            }
        }
    } catch {
    }
    return $lineas
}

function Guardar-Dialogo {
    param([IntPtr]$Hwnd, [int]$Numero)
    $ruta = Join-Path $script:ResultadosDir ('dialogo-7-' + $Numero + '.txt')
    $lineas = @(Get-TextoDialogo -Hwnd $Hwnd)
    if ($lineas.Count -eq 0) {
        $lineas = @('Sin texto extraido para la ventana HWND ' + $Hwnd.ToInt64())
    }
    Set-Content -LiteralPath $ruta -Value $lineas -Encoding UTF8 -Force
    return $ruta
}

function Test-BotonCoincide {
    param([string[]]$Patrones, [string]$Texto)
    # Los botones Win32 llevan el acelerador '&' («&Yes», «&Sí»): se quita
    # antes de comparar, también en el patrón por si lo llevara.
    $textoLimpio = ($Texto -replace '&', '')
    foreach ($patron in $Patrones) {
        if ($textoLimpio -ieq ($patron -replace '&', '')) {
            return $true
        }
    }
    return $false
}

function Click-BotonDialogo {
    param([IntPtr]$Hwnd, [string[]]$Patrones)
    # Primero UIAutomation (InvokePattern); si no, BM_CLICK por Win32.
    try {
        $raiz = [System.Windows.Automation.AutomationElement]::FromHandle($Hwnd)
        $condicion = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button)
        $botones = $raiz.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condicion)
        foreach ($patron in $Patrones) {
            foreach ($boton in $botones) {
                # Quitar el acelerador '&' antes de comparar.
                if (($boton.Current.Name -replace '&', '') -ieq ($patron -replace '&', '')) {
                    $invocar = $boton.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
                    $invocar.Invoke()
                    return $true
                }
            }
        }
    } catch {
    }
    try {
        foreach ($patron in $Patrones) {
            foreach ($hijo in @([Win32Prueba]::GetChildWindows($Hwnd))) {
                # Quitar el acelerador '&' antes de comparar.
                if ($hijo.ClassName -eq 'Button' -and (($hijo.Text -replace '&', '') -ieq ($patron -replace '&', ''))) {
                    [Win32Prueba]::PostMessageW($hijo.Handle, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
                    return $true
                }
            }
        }
    } catch {
    }
    return $false
}

function Get-PidsProcesoYDescendientes {
    param([int]$IdProceso)
    $pids = @($IdProceso)
    $todos = @()
    try {
        $todos = @(Get-CimInstance -ClassName Win32_Process -Property ProcessId, ParentProcessId -ErrorAction Stop)
    } catch {
        try {
            $todos = @(Get-WmiObject -Class Win32_Process -Property ProcessId, ParentProcessId -ErrorAction Stop)
        } catch {
        }
    }
    $cambiado = $true
    while ($cambiado) {
        $cambiado = $false
        foreach ($proc in $todos) {
            if ($pids -contains $proc.ParentProcessId -and $proc.ProcessId -notin $pids) {
                $pids += $proc.ProcessId
                $cambiado = $true
            }
        }
    }
    return $pids
}

function Wait-ForDialogo {
    param(
        [int]$IdProceso,
        [int]$TimeoutSec = 20,
        [string[]]$Patrones,
        [IntPtr[]]$ExcluirHwnds = @(),
        [switch]$RequiereTextoDatos
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        # unins000.exe se copia a una carpeta temporal y los diálogos los
        # muestra un proceso HIJO: buscar en el PID original y en todos sus
        # descendientes, recalculados en cada vuelta.
        $pids = @(Get-PidsProcesoYDescendientes -IdProceso $IdProceso)
        foreach ($pidActual in $pids) {
            foreach ($ventana in @([Win32Prueba]::GetWindowsForProcess($pidActual))) {
                if ($ExcluirHwnds -contains $ventana.Handle) {
                    continue
                }
                $hijos = @([Win32Prueba]::GetChildWindows($ventana.Handle))
                $hayBoton = $false
                foreach ($hijo in $hijos) {
                    if ($hijo.ClassName -eq 'Button' -and (Test-BotonCoincide -Patrones $Patrones -Texto $hijo.Text)) {
                        $hayBoton = $true
                        break
                    }
                }
                if (-not $hayBoton) {
                    continue
                }
                if ($RequiereTextoDatos) {
                    $texto = (@(Get-TextoDialogo -Hwnd $ventana.Handle) -join "`n")
                    if ($texto -notmatch '(?i)Borrar|Delete|historial|history|datos de usuario|user data|ajustes|settings') {
                        continue
                    }
                }
                return $ventana.Handle
            }
        }
        Start-Sleep -Milliseconds 250
    }
    return [IntPtr]::Zero
}

try {
    $script:ResultadosDir = $Resultados
    $script:SalidaDir = $Salida
    $script:ResumenPath = Join-Path $script:ResultadosDir 'resumen.txt'
    New-Item -ItemType Directory -Force -Path $script:ResultadosDir | Out-Null
    if (Test-Path -LiteralPath $script:ResumenPath) {
        Remove-Item -LiteralPath $script:ResumenPath -Force
    }
    if (Test-Path -LiteralPath (Join-Path $script:ResultadosDir 'fin.txt')) {
        Remove-Item -LiteralPath (Join-Path $script:ResultadosDir 'fin.txt') -Force
    }
    Set-Content -LiteralPath $script:ResumenPath -Value '# LocalContext - resultados de la prueba del instalador' -Encoding UTF8

    $script:AppDir = Join-Path $env:LOCALAPPDATA 'Programs\LocalContext'
    $script:AppExe = Join-Path $script:AppDir 'localcontext.exe'
    $script:LicenseApp = Join-Path $script:AppDir 'LICENSE'
    $script:NoticesApp = Join-Path $script:AppDir 'THIRD-PARTY-NOTICES.txt'
    $script:DataDir = Join-Path $env:LOCALAPPDATA 'LocalContext'
    $script:RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $script:GuidApp = '313FCDAA-D307-4767-A053-B5D528EE9E0B'
    $script:ClaveDesinstalarEsperada = '{' + $script:GuidApp + '}_is1'

    $setupFiles = @(Get-ChildItem -LiteralPath $script:SalidaDir -Filter 'LocalContext-Setup-*.exe' -File -ErrorAction SilentlyContinue)
    if ($setupFiles.Count -ne 1) {
        Registrar '0. Un único instalador en salida' $false "encontrados $($setupFiles.Count) en $script:SalidaDir"
        return
    }
    $script:SetupPath = $setupFiles[0].FullName
    $zipFiles = @(Get-ChildItem -LiteralPath $script:SalidaDir -Filter 'LocalContext-*-portable.zip' -File -ErrorAction SilentlyContinue)
    $versionEsperada = '0.1.0'
    if ($script:SetupPath -match 'LocalContext-Setup-(\d+(?:\.\d+)*)\.exe') {
        $versionEsperada = $matches[1]
    }
    Registrar '0. Un único instalador en salida' $true $script:SetupPath

    # Win32: FindWindowW, PostMessageW, enumeración y NtSuspend/NtResume.
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public class WindowInfo
{
    public IntPtr Handle;
    public int Pid;
    public string Title;
    public string ClassName;
    public string Text;
}

public static class Win32Prueba
{
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool GetWindowThreadProcessId(IntPtr hWnd, out int lpdwProcessId);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern int GetWindowTextW(IntPtr hWnd, System.Text.StringBuilder lpString, int nMaxCount);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern int GetClassNameW(IntPtr hWnd, System.Text.StringBuilder lpClassName, int nMaxCount);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr OpenProcess(int dwDesiredAccess, bool bInheritHandle, int dwProcessId);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool CloseHandle(IntPtr hObject);

    [DllImport("ntdll.dll", SetLastError = true)]
    public static extern int NtSuspendProcess(IntPtr processHandle);

    [DllImport("ntdll.dll", SetLastError = true)]
    public static extern int NtResumeProcess(IntPtr processHandle);

    private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool EnumChildWindows(IntPtr hWndParent, EnumWindowsProc lpfn, IntPtr lParam);

    private static string ReadText(IntPtr hWnd)
    {
        var sb = new System.Text.StringBuilder(512);
        GetWindowTextW(hWnd, sb, sb.Capacity);
        return sb.ToString();
    }

    private static string ReadClass(IntPtr hWnd)
    {
        var sb = new System.Text.StringBuilder(256);
        GetClassNameW(hWnd, sb, sb.Capacity);
        return sb.ToString();
    }

    public static WindowInfo GetWindowInfo(IntPtr hWnd)
    {
        int pid;
        GetWindowThreadProcessId(hWnd, out pid);
        return new WindowInfo { Handle = hWnd, Pid = pid, Title = ReadText(hWnd), ClassName = ReadClass(hWnd), Text = ReadText(hWnd) };
    }

    public static WindowInfo[] GetWindowsForProcess(int pid)
    {
        var lista = new List<WindowInfo>();
        EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
        {
            int p;
            GetWindowThreadProcessId(hWnd, out p);
            if (p == pid)
            {
                lista.Add(GetWindowInfo(hWnd));
            }
            return true;
        }, IntPtr.Zero);
        return lista.ToArray();
    }

    public static WindowInfo[] GetChildWindows(IntPtr hWndParent)
    {
        var lista = new List<WindowInfo>();
        EnumChildWindows(hWndParent, delegate(IntPtr hWnd, IntPtr lParam)
        {
            lista.Add(GetWindowInfo(hWnd));
            return true;
        }, IntPtr.Zero);
        return lista.ToArray();
    }
}
'@ -ErrorAction Stop
    $script:Win32Ok = $true
    try {
        Add-Type -AssemblyName UiautomationClient -ErrorAction SilentlyContinue | Out-Null
        Add-Type -AssemblyName UiautomationTypes -ErrorAction SilentlyContinue | Out-Null
        Add-Type -AssemblyName UiautomationProvider -ErrorAction SilentlyContinue | Out-Null
    } catch {
    }

    # 1. Instalación nueva.
    try {
        $script:CasosEjecutados++
        $log1 = Join-Path $script:ResultadosDir 'log-1-nueva.txt'
        $resultado1 = Invoke-Instalador -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /TASKS="startup" /LOG="' + $log1 + '"') -TimeoutSec 120
        Copiar-Registro -Origen $log1 -Destino $log1
        Registrar '1. Instalación nueva: código 0' ($resultado1.ExitCode -eq 0) "código $($resultado1.ExitCode) en $($resultado1.ElapsedSec) s (registro: $log1)"
        Registrar '1. Instalación nueva: exe en Programs\LocalContext' (Test-Path -LiteralPath $script:AppExe) $script:AppExe
        Registrar '1. Instalación nueva: LICENSE y THIRD-PARTY-NOTICES.txt en Programs\LocalContext' ((Test-Path -LiteralPath $script:LicenseApp) -and (Test-Path -LiteralPath $script:NoticesApp)) "$script:LicenseApp; $script:NoticesApp"
        $hashInstalado = $null
        $hashPortable = $null
        if (Test-Path -LiteralPath $script:AppExe) {
            $hashInstalado = (Get-FileHash -LiteralPath $script:AppExe -Algorithm SHA256).Hash
        }
        if ($zipFiles.Count -eq 1) {
            $hashPortable = Get-PortableExeHash -ZipPath $zipFiles[0].FullName
        }
        Registrar '1. Instalación nueva: hash idéntico al exe del ZIP portable' ($null -ne $hashInstalado -and $hashInstalado -eq $hashPortable) "instalado $hashInstalado; portable $hashPortable"
        $accesos = Get-AccesosInicio
        Registrar '1. Instalación nueva: un único acceso en el menú Inicio' ($accesos.Count -eq 1 -and $accesos[0].Name -eq 'LocalContext.lnk') "encontrados $($accesos.Count): $($accesos.Name -join ', ')"
        $unidad = Get-UnidadDesinstalacion
        $claveOk = $false
        $nombreOk = $false
        $versionOk = $false
        if ($null -ne $unidad) {
            $claveOk = ($unidad.Key -ieq $script:ClaveDesinstalarEsperada) -and ($unidad.Key -notmatch '^\{\{|\}\}$')
            $nombreOk = ($unidad.DisplayName -eq ('LocalContext ' + $versionEsperada))
            $versionOk = ($unidad.DisplayVersion -eq $versionEsperada)
        }
        Registrar '1. Instalación nueva: entrada de desinstalación en HKCU' ($claveOk -and $nombreOk -and $versionOk) "clave=$($unidad.Key); DisplayName=$($unidad.DisplayName); DisplayVersion=$($unidad.DisplayVersion) (esperada: $script:ClaveDesinstalarEsperada; $versionEsperada)"
        $run1 = Get-ValorRun
        $runEsperado1 = '"' + $script:AppExe + '"'
        Registrar '1. Instalación nueva: valor Run correcto y entre comillas' ($run1 -eq $runEsperado1) "Run=$run1 (esperado: $runEsperado1)"
    } catch {
        Registrar '1. Instalación nueva' $false $_.Exception.Message
    }

    # 2. La app arranca.
    try {
        $script:CasosEjecutados++
        $inicio2 = Get-Date
        $proceso2 = Start-Process -FilePath $script:AppExe -PassThru
        # Leer Handle justo tras arrancar (ver Invoke-Instalador).
        try { $null = $proceso2.Handle } catch { }
        $vivo5s = $false
        while (((Get-Date) - $inicio2).TotalSeconds -lt 5) {
            if (-not (Test-ProcesoVivo $proceso2.Id)) {
                break
            }
            Start-Sleep -Milliseconds 250
        }
        $vivo5s = Test-ProcesoVivo $proceso2.Id
        Registrar '2. La app arranca: proceso vivo a los 5 s' $vivo5s "PID $($proceso2.Id)"
        $hwnd2 = Wait-AppWindow -TimeoutSec 15
        Registrar '2. La app arranca: ventana LocalContextMain/LocalContext' ($hwnd2 -ne [IntPtr]::Zero) "HWND $hwnd2"
        $script:PidApp2 = $proceso2.Id
    } catch {
        Registrar '2. La app arranca' $false $_.Exception.Message
        $script:PidApp2 = $null
    }

    # 3. Actualización con la app abierta (Run borrado antes).
    try {
        $script:CasosEjecutados++
        $pidAnterior = $script:PidApp2
        Borrar-ValorRun
        $centinela3 = Join-Path $script:DataDir 'centinela-caso-3.txt'
        New-Centinela -Ruta $centinela3 -Contenido 'centinela-3'
        $log3 = Join-Path $script:ResultadosDir 'log-3-actualizar.txt'
        $resultado3 = Invoke-Instalador -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /TASKS="startup" /LOG="' + $log3 + '"') -TimeoutSec 120
        Copiar-Registro -Origen $log3 -Destino $log3
        $anteriorCerrado = $true
        if ($null -ne $pidAnterior) {
            $anteriorCerrado = Wait-Until { -not (Test-ProcesoVivo $pidAnterior) } -TimeoutSec 15
        }
        Registrar '3. Actualización con la app abierta: proceso anterior cerrado' $anteriorCerrado "PID anterior $pidAnterior"
        Registrar '3. Actualización con la app abierta: código 0' ($resultado3.ExitCode -eq 0) "código $($resultado3.ExitCode) en $($resultado3.ElapsedSec) s (registro: $log3)"
        $run3 = Get-ValorRun
        Registrar '3. Actualización con la app abierta: Run sigue ausente' ($null -eq $run3) "Run=$run3"
        Registrar '3. Actualización con la app abierta: centinela intacto' (Test-Centinela -Ruta $centinela3 -ContenidoEsperado 'centinela-3') $centinela3
    } catch {
        Registrar '3. Actualización con la app abierta' $false $_.Exception.Message
    }

    # 4. App que no responde: suspender y reinstalar.
    try {
        $script:CasosEjecutados++
        $arranque4 = Start-AppAndWaitWindow -TimeoutSec 15
        $pid4 = $arranque4.Process.Id
        Registrar '4. App que no responde: ventana encontrada antes de suspender' ($arranque4.Hwnd -ne [IntPtr]::Zero) "PID $pid4; HWND $($arranque4.Hwnd)"
        $suspendido = Suspend-Process -IdProceso $pid4
        Registrar '4. App que no responde: proceso suspendido (NtSuspendProcess)' $suspendido "PID $pid4"
        $log4 = Join-Path $script:ResultadosDir 'log-4-no-responde.txt'
        $resultado4 = Invoke-Instalador -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG="' + $log4 + '"') -TimeoutSec 40
        Copiar-Registro -Origen $log4 -Destino $log4
        $duracionOk = (-not $resultado4.TimedOut) -and ($resultado4.ElapsedSec -lt 40)
        Registrar '4. App que no responde: cancelación en menos de 40 s' $duracionOk "duración $($resultado4.ElapsedSec) s; TimedOut=$($resultado4.TimedOut) (registro: $log4)"
        Registrar '4. App que no responde: código distinto de 0' ($resultado4.ExitCode -ne 0) "código $($resultado4.ExitCode)"
        Registrar '4. App que no responde: proceso no matado' (Test-ProcesoVivo $pid4) "PID $pid4"
        $reanudado = Resume-Process -IdProceso $pid4
        Registrar '4. App que no responde: proceso reanudado (NtResumeProcess)' $reanudado "PID $pid4"
        # El instalador ya dejó un WM_CLOSE en la cola: al reanudarse, la app
        # debe cerrarse sola. La comprobación es que tras reanudar el proceso
        # termina en 15 s; solo si no lo hace y la ventana sigue ahí se manda
        # otro WM_CLOSE (0x10), como limpieza separada.
        $cerrado4 = Wait-Until { -not (Test-ProcesoVivo $pid4) } -TimeoutSec 15
        Registrar '4. App que no responde: tras reanudar, el proceso termina en 15 s' $cerrado4 "PID $pid4"
        if (-not $cerrado4) {
            $hwnd4 = Find-AppWindow
            if ($hwnd4 -ne [IntPtr]::Zero) {
                [Win32Prueba]::PostMessageW($hwnd4, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
                $cerradoLimpieza4 = Wait-Until { -not (Test-ProcesoVivo $pid4) } -TimeoutSec 15
                Registrar '4. App que no responde: cierre de limpieza con WM_CLOSE tras reanudar' $cerradoLimpieza4 "PID $pid4; HWND $hwnd4"
            } else {
                Registrar '4. App que no responde: cierre de limpieza con WM_CLOSE tras reanudar' $false "PID $pid4; ventana no encontrada"
            }
        }
    } catch {
        Registrar '4. App que no responde' $false $_.Exception.Message
    }

    # 5. Desinstalación silenciosa con la app abierta y Run a otra ruta.
    try {
        $script:CasosEjecutados++
        $arranque5 = Start-AppAndWaitWindow -TimeoutSec 15
        $pid5 = $arranque5.Process.Id
        Registrar '5. Desinstalación silenciosa: app abierta' ($arranque5.Hwnd -ne [IntPtr]::Zero) "PID $pid5; HWND $($arranque5.Hwnd)"
        $runOtra = '"C:\OtraRuta\localcontext.exe"'
        Set-ValorRun -Valor $runOtra
        $centinela5 = Join-Path $script:DataDir 'centinela-caso-5.txt'
        New-Centinela -Ruta $centinela5 -Contenido 'centinela-5'
        $log5 = Join-Path $script:ResultadosDir 'log-5-desinstalar.txt'
        $rutaDesinstalar5 = Get-RutaDesinstalador
        if ([string]::IsNullOrWhiteSpace($rutaDesinstalar5) -or (-not (Test-Path -LiteralPath $rutaDesinstalar5))) {
            Registrar '5. Desinstalación silenciosa: ruta del desinstalador desde UninstallString' $false "UninstallString=$($rutaDesinstalar5)"
            $desinstalar5 = [pscustomobject]@{ ExitCode = -1; ElapsedSec = 0; TimedOut = $true; ProcessId = 0; Process = $null; DesinstalacionCompleta = $false }
        } else {
            $desinstalar5 = Invoke-DesinstaladorSilencioso -RutaDesinstalador $rutaDesinstalar5 -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG="' + $log5 + '"') -TimeoutSec 60
        }
        Copiar-Registro -Origen $log5 -Destino $log5
        $completa5 = Wait-DesinstalacionCompleta -TimeoutSec 60 -IdProceso $desinstalar5.ProcessId
        Registrar '5. Desinstalación silenciosa: carpeta Programs\LocalContext desaparece' ($completa5 -and (-not (Test-Path -LiteralPath $script:AppDir))) "$script:AppDir (DesinstalacionCompleta=$($desinstalar5.DesinstalacionCompleta))"
        $efecto5 = Wait-Until { (-not (Test-Path -LiteralPath $script:AppExe)) -and (-not (Test-Path -LiteralPath $script:LicenseApp)) -and (-not (Test-Path -LiteralPath $script:NoticesApp)) -and ($null -eq (Get-UnidadDesinstalacion)) } -TimeoutSec 60
        Registrar '5. Desinstalación silenciosa: programa, LICENSE y avisos desaparecen' $efecto5 "código $($desinstalar5.ExitCode) en $($desinstalar5.ElapsedSec) s; exe existe: $(Test-Path -LiteralPath $script:AppExe); LICENSE existe: $(Test-Path -LiteralPath $script:LicenseApp); avisos existen: $(Test-Path -LiteralPath $script:NoticesApp); entrada: $(if ($null -eq (Get-UnidadDesinstalacion)) { 'ausente' } else { 'presente' }) (registro: $log5)"
        $accesos5 = Get-AccesosInicio
        Registrar '5. Desinstalación silenciosa: acceso del menú Inicio desaparece' ($accesos5.Count -eq 0) "encontrados $($accesos5.Count)"
        $run5 = Get-ValorRun
        Registrar '5. Desinstalación silenciosa: Run a otra ruta intacto' ($run5 -eq $runOtra) "Run=$run5"
        Registrar '5. Desinstalación silenciosa: centinela de datos intacto' (Test-Centinela -Ruta $centinela5 -ContenidoEsperado 'centinela-5') $centinela5
    } catch {
        Registrar '5. Desinstalación silenciosa' $false $_.Exception.Message
    }

    # 6. Reinstala y desinstala en silencio con Run apuntando a la app.
    try {
        $script:CasosEjecutados++
        # Borrar Run antes de reinstalar: así la comprobación de abajo solo
        # pasa si el valor lo escribe el instalador.
        Borrar-ValorRun
        $log6a = Join-Path $script:ResultadosDir 'log-6-reinstalar.txt'
        $resultado6 = Invoke-Instalador -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /TASKS="startup" /LOG="' + $log6a + '"') -TimeoutSec 120
        Copiar-Registro -Origen $log6a -Destino $log6a
        Registrar '6. Reinstala con Run apuntando a la app: código 0' ($resultado6.ExitCode -eq 0) "código $($resultado6.ExitCode) en $($resultado6.ElapsedSec) s (registro: $log6a)"
        $run6 = Get-ValorRun
        Registrar '6. Reinstala con Run apuntando a la app: Run presente' ($run6 -eq ('"' + $script:AppExe + '"')) "Run=$run6"
        $log6b = Join-Path $script:ResultadosDir 'log-6-desinstalar.txt'
        $rutaDesinstalar6 = Get-RutaDesinstalador
        if ([string]::IsNullOrWhiteSpace($rutaDesinstalar6) -or (-not (Test-Path -LiteralPath $rutaDesinstalar6))) {
            Registrar '6. Desinstala en silencio: ruta del desinstalador desde UninstallString' $false "UninstallString=$($rutaDesinstalar6)"
            $desinstalar6 = [pscustomobject]@{ ExitCode = -1; ElapsedSec = 0; TimedOut = $true; ProcessId = 0; Process = $null; DesinstalacionCompleta = $false }
        } else {
            $desinstalar6 = Invoke-DesinstaladorSilencioso -RutaDesinstalador $rutaDesinstalar6 -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG="' + $log6b + '"') -TimeoutSec 60
        }
        Copiar-Registro -Origen $log6b -Destino $log6b
        $completa6 = Wait-DesinstalacionCompleta -TimeoutSec 60 -IdProceso $desinstalar6.ProcessId
        Registrar '6. Desinstala en silencio: carpeta Programs\LocalContext desaparece' ($completa6 -and (-not (Test-Path -LiteralPath $script:AppDir))) "$script:AppDir (DesinstalacionCompleta=$($desinstalar6.DesinstalacionCompleta))"
        $efecto6 = Wait-Until { (-not (Test-Path -LiteralPath $script:AppExe)) -and (-not (Test-Path -LiteralPath $script:LicenseApp)) -and (-not (Test-Path -LiteralPath $script:NoticesApp)) } -TimeoutSec 60
        Registrar '6. Desinstala en silencio: programa, LICENSE y avisos desaparecen' $efecto6 "código $($desinstalar6.ExitCode) en $($desinstalar6.ElapsedSec) s; LICENSE existe: $(Test-Path -LiteralPath $script:LicenseApp); avisos existen: $(Test-Path -LiteralPath $script:NoticesApp) (registro: $log6b)"
        $run6b = Get-ValorRun
        Registrar '6. Desinstala en silencio: el valor Run se borra' ($null -eq $run6b) "Run=$run6b"
    } catch {
        Registrar '6. Reinstala y desinstala en silencio' $false $_.Exception.Message
    }

    # 7. Reinstala y desinstala de forma interactiva pulsando botones.
    try {
        $script:CasosEjecutados++
        $log7a = Join-Path $script:ResultadosDir 'log-7-reinstalar.txt'
        $resultado7 = Invoke-Instalador -Argumentos ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG="' + $log7a + '"') -TimeoutSec 120
        Copiar-Registro -Origen $log7a -Destino $log7a
        Registrar '7. Reinstala antes de la desinstalación interactiva: código 0' ($resultado7.ExitCode -eq 0) "código $($resultado7.ExitCode) en $($resultado7.ElapsedSec) s (registro: $log7a)"
        $centinela7 = Join-Path $script:DataDir 'centinela-caso-7.txt'
        New-Centinela -Ruta $centinela7 -Contenido 'centinela-7'
        $pictures = [System.Environment]::GetFolderPath('MyPictures')
        $centinelaImagenes = Join-Path $pictures 'LocalContext\centinela-imagenes.txt'
        New-Centinela -Ruta $centinelaImagenes -Contenido 'centinela-imagenes'
        $log7b = Join-Path $script:ResultadosDir 'log-7-desinstalar.txt'
        $rutaDesinstalar7 = Get-RutaDesinstalador
        if ([string]::IsNullOrWhiteSpace($rutaDesinstalar7) -or (-not (Test-Path -LiteralPath $rutaDesinstalar7))) {
            Registrar '7. Desinstalación interactiva: ruta del desinstalador desde UninstallString' $false "UninstallString=$($rutaDesinstalar7)"
        } else {
        $proceso7 = Start-Process -FilePath $rutaDesinstalar7 -ArgumentList ('/NORESTART /LOG="' + $log7b + '"') -PassThru
        # Leer Handle justo tras arrancar (ver Invoke-Instalador).
        try { $null = $proceso7.Handle } catch { }
        if ($null -eq $proceso7) {
            Registrar '7. Desinstalación interactiva: arranque del desinstalador' $false 'Start-Process devolvió $null'
        } else {
            $hwndPrimero = [IntPtr]::Zero
            $hwndSegundo = [IntPtr]::Zero
            $hwndPrimero = Wait-ForDialogo -IdProceso $proceso7.Id -TimeoutSec 20 -Patrones @('Uninstall', 'Desinstalar', 'Yes', 'Sí', 'Si', 'OK', 'Aceptar', 'Confirmar', 'Confirm')
            Registrar '7. Desinstalación interactiva: primer diálogo en 20 s' ($hwndPrimero -ne [IntPtr]::Zero) "HWND $hwndPrimero"
            if ($hwndPrimero -ne [IntPtr]::Zero) {
                $rutaDialogo1 = Guardar-Dialogo -Hwnd $hwndPrimero -Numero 1
                $clic1 = Click-BotonDialogo -Hwnd $hwndPrimero -Patrones @('Uninstall', 'Desinstalar', 'Yes', 'Sí', 'Si', 'OK', 'Aceptar', 'Confirmar', 'Confirm')
                Registrar '7. Desinstalación interactiva: botón de confirmación pulsado' $clic1 $rutaDialogo1
                $hwndSegundo = Wait-ForDialogo -IdProceso $proceso7.Id -TimeoutSec 20 -Patrones @('Yes', 'Sí', 'Si') -ExcluirHwnds @($hwndPrimero) -RequiereTextoDatos
                Registrar '7. Desinstalación interactiva: pregunta de datos en 20 s' ($hwndSegundo -ne [IntPtr]::Zero) "HWND $hwndSegundo"
                if ($hwndSegundo -ne [IntPtr]::Zero) {
                    $rutaDialogo2 = Guardar-Dialogo -Hwnd $hwndSegundo -Numero 2
                    $clic2 = Click-BotonDialogo -Hwnd $hwndSegundo -Patrones @('Yes', 'Sí', 'Si')
                    Registrar '7. Desinstalación interactiva: «Sí» en la pregunta de datos' $clic2 $rutaDialogo2
                }
            }
            # Aviso final de Inno («OK»/«Aceptar»), excluyendo los diálogos
            # anteriores: se espera 20 s, se guarda su texto y se pulsa.
            $excluirFinal = @()
            if ($hwndPrimero -ne [IntPtr]::Zero) { $excluirFinal += $hwndPrimero }
            if ($hwndSegundo -ne [IntPtr]::Zero) { $excluirFinal += $hwndSegundo }
            $hwndTercero = Wait-ForDialogo -IdProceso $proceso7.Id -TimeoutSec 20 -Patrones @('OK', 'Aceptar') -ExcluirHwnds $excluirFinal
            Registrar '7. Desinstalación interactiva: aviso final (OK/Aceptar) en 20 s' ($hwndTercero -ne [IntPtr]::Zero) "HWND $hwndTercero"
            if ($hwndTercero -ne [IntPtr]::Zero) {
                $rutaDialogo3 = Guardar-Dialogo -Hwnd $hwndTercero -Numero 3
                $clic3 = Click-BotonDialogo -Hwnd $hwndTercero -Patrones @('OK', 'Aceptar')
                Registrar '7. Desinstalación interactiva: botón OK/Aceptar del aviso final pulsado' $clic3 $rutaDialogo3
            }
            $salio7 = $proceso7.WaitForExit(60000)
            $exitCode7 = $null
            if ($salio7) {
                try { $exitCode7 = $proceso7.ExitCode } catch { $exitCode7 = $null }
            }
            $terminaOk = $salio7 -and ($null -ne $exitCode7) -and (-not (Test-ProcesoVivo $proceso7.Id))
            Registrar '7. Desinstalación interactiva: el desinstalador termina' $terminaOk "salió: $salio7; código $(if ($null -eq $exitCode7) { 'vacío' } else { $exitCode7 })"
            $completa7 = Wait-DesinstalacionCompleta -TimeoutSec 60 -IdProceso $proceso7.Id
            Registrar '7. Desinstalación interactiva: carpeta Programs\LocalContext desaparece' ($completa7 -and (-not (Test-Path -LiteralPath $script:AppDir))) "$script:AppDir"
            $efecto7 = Wait-Until { (-not (Test-Path -LiteralPath $script:AppExe)) -and (-not (Test-Path -LiteralPath $script:LicenseApp)) -and (-not (Test-Path -LiteralPath $script:NoticesApp)) -and (-not (Test-Path -LiteralPath $script:DataDir)) } -TimeoutSec 60
            Registrar '7. Desinstalación interactiva: programa, LICENSE y avisos desaparecen' $efecto7 "salió el desinstalador: $salio7; exe existe: $(Test-Path -LiteralPath $script:AppExe); LICENSE existe: $(Test-Path -LiteralPath $script:LicenseApp); avisos existen: $(Test-Path -LiteralPath $script:NoticesApp) (registro: $log7b)"
            Registrar '7. Desinstalación interactiva: carpeta de datos desaparece' (-not (Test-Path -LiteralPath $script:DataDir)) $script:DataDir
            Registrar '7. Desinstalación interactiva: centinela en Imágenes\LocalContext intacto' (Test-Centinela -Ruta $centinelaImagenes -ContenidoEsperado 'centinela-imagenes') $centinelaImagenes
        }
        }
    } catch {
        Registrar '7. Desinstalación interactiva' $false $_.Exception.Message
    }
} catch {
    $script:ExcepcionGeneral = $true
    try {
        if ($null -ne $script:ResumenPath -and (Test-Path -LiteralPath $script:ResumenPath)) {
            Registrar 'Excepción general' $false $_.Exception.Message
        }
    } catch {
    }
} finally {
    try {
        if ($null -ne $script:ResultadosDir -and (Test-Path -LiteralPath $script:ResultadosDir)) {
            # fin.txt solo dice OK si no hubo excepción general, existe
            # resumen.txt y se ejecutaron los 7 casos sin fallos.
            $resumenOk = ($null -ne $script:ResumenPath) -and (Test-Path -LiteralPath $script:ResumenPath)
            $fin = $(if (($script:Fallos -eq 0) -and (-not $script:ExcepcionGeneral) -and $resumenOk -and ($script:CasosEjecutados -ge 7)) { 'OK' } else { 'FALLO' })
            Set-Content -LiteralPath (Join-Path $script:ResultadosDir 'fin.txt') -Value $fin -Encoding UTF8 -Force
        }
    } catch {
    }
}
