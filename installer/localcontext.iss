; LocalContext - instalador de Inno Setup 6, solo para el usuario y x64.
; La versión se lee del propio .exe (VS_VERSIONINFO), nunca se duplica aquí.
#ifndef MyAppExe
  #define MyAppExe "..\target\paquete\release\localcontext.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\target\paquete\salida"
#endif
#define MyAppName "LocalContext"
#define MyAppPublisher "LocalContext contributors"
#define MyAppVersion GetVersionNumbersString(MyAppExe)
; AppId fijo: NO cambiar nunca. Identifica la instalación y las actualizaciones.
#define MyAppId "{{313FCDAA-D307-4767-A053-B5D528EE9E0B}}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\LocalContext
DefaultGroupName=LocalContext
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\localcontext.exe
UninstallDisplayName={#MyAppName} {#MyAppVersion}
OutputDir={#OutputDir}
OutputBaseFilename=LocalContext-Setup-{#MyAppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "galician"; MessagesFile: "Galician.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "{cm:StartWithWindows,{#MyAppName}}"; Flags: unchecked

[Files]
Source: "{#MyAppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\localcontext.exe"; IconFilename: "{app}\localcontext.exe"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\localcontext.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\localcontext.exe"; Description: "{cm:LaunchProgram,{#MyAppName}}"; Flags: postinstall nowait skipifsilent

[CustomMessages]
english.StartWithWindows=Start %1 with Windows
spanish.StartWithWindows=Iniciar %1 con Windows
galician.StartWithWindows=Iniciar %1 con Windows
english.CloseAppFailed=LocalContext is still running and could not be closed. Please close it manually and try again.
spanish.CloseAppFailed=LocalContext sigue en marcha y no se ha podido cerrar. Ciérrelo manualmente y vuelva a intentarlo.
galician.CloseAppFailed=LocalContext segue en marcha e non se puido pechar. Péchano manualmente e inténtao de novo.
english.DeleteUserData=Delete LocalContext user data?%n%nThis will delete the history and settings stored in the LocalContext data folder. Saved captures in Pictures\LocalContext will not be deleted.%n%nChoose No to keep the history and settings.
spanish.DeleteUserData=¿Borrar los datos de usuario de LocalContext?%n%nSe borrarían el historial y los ajustes guardados en la carpeta de datos de LocalContext. Las capturas guardadas en Imágenes\LocalContext no se borrarán.%n%nElija «No» para conservar el historial y los ajustes.
galician.DeleteUserData=Borrar os datos de usuario de LocalContext?%n%nBorraríanse o historial e os axustes gardados na carpeta de datos de LocalContext. As capturas gardadas en Imaxes\LocalContext non se borrarán.%n%nEscolla «Non» para conservar o historial e os axustes.

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  AppMutexName = 'LocalContext';
  AppWindowClass = 'LocalContextMain';
  WM_CLOSE = $0010;
  CloseTimeoutMs = 15000;
  ClosePollMs = 250;

var
  gIsUpgrade: Boolean;
  gDeleteUserData: Boolean;

{ Cierra la app en marcha sin forzarla: manda WM_CLOSE a la ventana principal
  (clase LocalContextMain) y espera con límite a que desaparezca el mutex
  LocalContext. Devuelve False si sigue en marcha al agotarse el plazo. }
function CloseLocalContext: Boolean;
var
  Hwnd: HWND;
  Elapsed: LongInt;
begin
  if not CheckForMutexes(AppMutexName) then begin
    Result := True;
    Exit;
  end;
  Hwnd := FindWindowByClassName(AppWindowClass);
  if Hwnd <> 0 then
    SendMessage(Hwnd, WM_CLOSE, 0, 0);
  Elapsed := 0;
  while CheckForMutexes(AppMutexName) and (Elapsed < CloseTimeoutMs) do begin
    Sleep(ClosePollMs);
    Elapsed := Elapsed + ClosePollMs;
  end;
  Result := not CheckForMutexes(AppMutexName);
end;

{ Una instalación previa en la carpeta de la app (exe o desinstalador)
  marca una actualización. }
function IsPreviousInstall: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\localcontext.exe')) or
    FileExists(ExpandConstant('{app}\unins000.exe'));
end;

function NormalizeSeparators(const S: String): String;
var
  T: String;
begin
  T := S;
  StringChange(T, '/', '\');
  Result := T;
end;

{ El valor Run apunta a esta instalación solo si, sin comillas, coincide con
  el exe de la carpeta de la app. Puede apuntar a otra copia: en ese caso
  no se toca. }
function RunValuePointsToApp: Boolean;
var
  Value: String;
begin
  Result := False;
  if not RegQueryStringValue(HKCU, RunKey, 'LocalContext', Value) then
    Exit;
  Result := SameText(NormalizeSeparators(RemoveQuotes(Trim(Value))),
    NormalizeSeparators(ExpandConstant('{app}\localcontext.exe')));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  NeedsRestart := False;
  gIsUpgrade := IsPreviousInstall;
  if not CloseLocalContext then
    Result := CustomMessage('CloseAppFailed')
  else
    Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    { Al actualizar no se toca el valor Run: manda lo que el usuario haya
      elegido después dentro de la app. En instalación nueva solo se escribe
      si se marcó la casilla, con el mismo formato que set_run_value. }
    if not gIsUpgrade and WizardIsTaskSelected('startup') then
      RegWriteStringValue(HKCU, RunKey, 'LocalContext',
        '"' + ExpandConstant('{app}\localcontext.exe') + '"');
  end;
end;

function InitializeUninstall: Boolean;
begin
  gDeleteUserData := False;
  if not UninstallSilent then
    gDeleteUserData := MsgBox(CustomMessage('DeleteUserData'),
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    if not CloseLocalContext then begin
      MsgBox(CustomMessage('CloseAppFailed'), mbError, MB_OK);
      Abort;
    end;
    if RunValuePointsToApp then
      RegDeleteValue(HKCU, RunKey, 'LocalContext');
    { Solo la carpeta de datos de usuario. Nunca Imágenes\LocalContext. }
    if gDeleteUserData then
      DelTree(ExpandConstant('{localappdata}\LocalContext'), True, True, True);
  end;
end;
