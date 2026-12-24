#ifndef MyAppVersion
  #define MyAppVersion "0.1.11"
#endif
#ifndef MyAppExe
  #define MyAppExe "..\target\release\lenovo-control.exe"
#endif

[Setup]
; Double opening brace escapes a literal '{' in Inno Setup so the registry key is
; {B8E4C1A2-7D3F-4E9B-A5C6-2F18D4E79A31}_is1 (matching INNO_APP_ID in src/updater.rs).
AppId={{B8E4C1A2-7D3F-4E9B-A5C6-2F18D4E79A31}
AppName=LenovoControl
AppVersion={#MyAppVersion}
AppVerName=LenovoControl {#MyAppVersion}
AppPublisher=MarcoMihalca
AppPublisherURL=https://github.com/MarcoMihalca/LenovoControl
AppSupportURL=https://github.com/MarcoMihalca/LenovoControl
AppUpdatesURL=https://github.com/MarcoMihalca/LenovoControl
DefaultDirName={autopf}\LenovoControl
DefaultGroupName=LenovoControl
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName=LenovoControl
UninstallDisplayIcon={app}\lenovo-control.exe
AppMutex=Global\LenovoControl_SingleInstance_Mutex,Global\LOQControl_SingleInstance_Mutex
CloseApplications=yes
RestartApplications=no
OutputBaseFilename=LenovoControl-Setup-v{#MyAppVersion}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
WelcomeLabel2=This will install [name/ver] on your computer.%n%nIndependent open-source project, not affiliated with Lenovo.%n%nIt is recommended that you close all other applications before continuing.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#MyAppExe}"; DestDir: "{app}"; DestName: "lenovo-control.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\LenovoControl\LenovoControl"; Filename: "{app}\lenovo-control.exe"
Name: "{autoprograms}\LenovoControl\Uninstall LenovoControl"; Filename: "{uninstallexe}"
Name: "{autodesktop}\LenovoControl"; Filename: "{app}\lenovo-control.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\lenovo-control.exe"; Description: "{cm:LaunchProgram,LenovoControl}"; Flags: nowait postinstall skipifsilent unchecked

[UninstallRun]
Filename: "{sys}\schtasks.exe"; Parameters: "/Delete /TN ""\LenovoControl_AutoStart"" /F"; Flags: runhidden; RunOnceId: "DeleteLenovoControlAutoStart"
Filename: "{sys}\schtasks.exe"; Parameters: "/Delete /TN ""\LOQControl_AutoStart"" /F"; Flags: runhidden; RunOnceId: "DeleteLegacyLOQControlAutoStart"

[UninstallDelete]
Type: files; Name: "{app}\lenovo-control.exe.old"
Type: files; Name: "{app}\lenovo-control.update.exe"
Type: files; Name: "{app}\lenovo-control.update.tmp"
Type: files; Name: "{app}\lenovo-control.apply.tmp"
Type: files; Name: "{app}\loq-control.exe.old"
Type: dirifempty; Name: "{commonappdata}\LenovoControl"
Type: dirifempty; Name: "{commonappdata}\LOQControl"
Type: dirifempty; Name: "{app}"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  NewDataDir: String;
  LegacyDataDir: String;
  HasData: Boolean;
begin
  if (CurUninstallStep = usPostUninstall) and (not UninstallSilent) then
  begin
    NewDataDir := ExpandConstant('{userappdata}\lenovocontrol');
    LegacyDataDir := ExpandConstant('{userappdata}\loqcontrol');
    HasData := DirExists(NewDataDir) or DirExists(LegacyDataDir);
    if HasData then
    begin
      if MsgBox('Do you also want to delete all saved LenovoControl settings, custom profiles, and logs?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      begin
        if DirExists(NewDataDir) then
          DelTree(NewDataDir, True, True, True);
        if DirExists(LegacyDataDir) then
          DelTree(LegacyDataDir, True, True, True);
      end;
    end;
  end;
end;
