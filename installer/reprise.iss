; Reprise for Windows: per-user installer (no admin prompt).
; Build: ISCC.exe /DAppVersion=1.0.1 installer\reprise.iss   (after cargo build --release)

#ifndef AppVersion
  #define AppVersion "1.0.1"
#endif

[Setup]
AppId={{6E0B5C0E-6B1F-4E55-9C0F-52E9A1D5B7C3}
AppName=Reprise
AppVersion={#AppVersion}
AppPublisher=Contenu
DefaultDirName={localappdata}\Programs\Reprise
DefaultGroupName=Reprise
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
OutputDir=..\target\installer
OutputBaseFilename=Reprise-Setup-{#AppVersion}
SetupIconFile=reprise.ico
UninstallDisplayIcon={app}\reprise.ico
UninstallDisplayName=Reprise
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "desktopicon"; Description: "Put an icon on the desktop"
Name: "autostart"; Description: "Start Reprise when I sign in to Windows (in the tray)"

[Files]
Source: "..\target\release\reprise-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\reprise.exe"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "reprise.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\crates\reprise-app\ui\fonts\*.txt"; DestDir: "{app}\licences"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Reprise"; Filename: "{app}\reprise-app.exe"; IconFilename: "{app}\reprise.ico"
Name: "{autodesktop}\Reprise"; Filename: "{app}\reprise-app.exe"; IconFilename: "{app}\reprise.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Reprise"; ValueData: """{app}\reprise-app.exe"" --hidden"; Tasks: autostart; Flags: uninsdeletevalue
; The reprise: link, so the window can start Reprise when it is not running.
Root: HKCU; Subkey: "Software\Classes\reprise"; ValueType: string; ValueData: "URL:Reprise"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\reprise"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\reprise\shell\open\command"; ValueType: string; ValueData: """{app}\reprise-app.exe"" ""%1"""

[Run]
Filename: "{app}\reprise-app.exe"; Description: "Open Reprise"; Flags: nowait postinstall skipifsilent

[Code]
procedure StopReprise;
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM reprise-app.exe /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(400);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopReprise;
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  { Unticking "start when I sign in" on a later run takes the entry away. }
  if (CurStep = ssPostInstall) and not WizardIsTaskSelected('autostart') then
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Reprise');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopReprise;
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Reprise');
    if not UninstallSilent then
      if MsgBox('Also remove your Reprise profiles and settings?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(ExpandConstant('{userappdata}\Reprise'), True, True, True);
  end;
end;
