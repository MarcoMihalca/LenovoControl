#ifndef MyAppVersion
  #define MyAppVersion "0.1.13"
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
const
  LC_INVALID_FILE_ATTRIBUTES = $FFFFFFFF;
  LC_FILE_ATTRIBUTE_DIRECTORY = $00000010;
  LC_FILE_ATTRIBUTE_REPARSE_POINT = $00000400;

function GetFileAttributesW(lpFileName: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';

function IsReparsePointOrInvalid(Path: String): Boolean;
var
  Attrs: Cardinal;
begin
  Attrs := GetFileAttributesW(Path);
  Result := (Attrs = LC_INVALID_FILE_ATTRIBUTES) or ((Attrs and LC_FILE_ATTRIBUTE_REPARSE_POINT) <> 0);
end;

function IsRealDirectory(Path: String): Boolean;
var
  Attrs: Cardinal;
begin
  Attrs := GetFileAttributesW(Path);
  Result := (Attrs <> LC_INVALID_FILE_ATTRIBUTES) and
            ((Attrs and LC_FILE_ATTRIBUTE_DIRECTORY) <> 0) and
            ((Attrs and LC_FILE_ATTRIBUTE_REPARSE_POINT) = 0);
end;

{ Recursively deletes DirPath without following NTFS junctions, symlinks, or any reparse point.
  Returns False if any entry (or DirPath itself) was skipped or could not be removed. }
function SafeDeleteDirTree(DirPath: String): Boolean;
var
  FindRec: TFindRec;
  ChildPath: String;
  ChildAttrs: Cardinal;
  AllClean: Boolean;
begin
  if IsReparsePointOrInvalid(DirPath) then
  begin
    Result := False;
    Exit;
  end;

  AllClean := True;
  if FindFirst(AddBackslash(DirPath) + '*', FindRec) then
  begin
    try
      repeat
        if (FindRec.Name <> '.') and (FindRec.Name <> '..') then
        begin
          ChildPath := AddBackslash(DirPath) + FindRec.Name;
          ChildAttrs := GetFileAttributesW(ChildPath);
          if (ChildAttrs = LC_INVALID_FILE_ATTRIBUTES) or
             ((FindRec.Attributes and LC_FILE_ATTRIBUTE_REPARSE_POINT) <> 0) or
             ((ChildAttrs and LC_FILE_ATTRIBUTE_REPARSE_POINT) <> 0) then
          begin
            AllClean := False;
          end
          else if ((FindRec.Attributes and LC_FILE_ATTRIBUTE_DIRECTORY) <> 0) or
                  ((ChildAttrs and LC_FILE_ATTRIBUTE_DIRECTORY) <> 0) then
          begin
            if not SafeDeleteDirTree(ChildPath) then
              AllClean := False;
          end
          else
          begin
            if not DeleteFile(ChildPath) then
              AllClean := False;
          end;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;

  if AllClean then
    Result := RemoveDir(DirPath)
  else
    Result := False;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  NewDataDir: String;
  LegacyDataDir: String;
  HasNew: Boolean;
  HasLegacy: Boolean;
  Skipped: Boolean;
  PromptMsg: String;
begin
  { Over-the-shoulder UAC caveat: because this uninstaller runs elevated (PrivilegesRequired=admin),
    if a standard user approves UAC with a different administrator account's credentials,
    (userappdata) resolves to that administrator's %APPDATA% profile rather than the original
    user's profile. Show the target path explicitly so the user can confirm before deletion. }
  if CurUninstallStep = usUninstall then
  begin
    RegDeleteValue(HKCU, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Run', 'LenovoControl');
    RegDeleteValue(HKCU, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Run', 'LOQControl');
    RegDeleteValue(HKCU, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'LenovoControl');
    RegDeleteValue(HKCU, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'LOQControl');
  end;
  if (CurUninstallStep = usPostUninstall) and (not UninstallSilent) then
  begin
    NewDataDir := ExpandConstant('{userappdata}\lenovocontrol');
    LegacyDataDir := ExpandConstant('{userappdata}\loqcontrol');
    HasNew := DirExists(NewDataDir);
    HasLegacy := DirExists(LegacyDataDir);
    if HasNew or HasLegacy then
    begin
      PromptMsg := 'Do you also want to delete saved LenovoControl settings, custom profiles, and logs from:' + #13#10 +
                   NewDataDir;
      if HasLegacy then
        PromptMsg := PromptMsg + #13#10 + LegacyDataDir;
      PromptMsg := PromptMsg + #13#10 + #13#10 +
                   '(Note: if elevated as a different administrator account, this targets that account''s %APPDATA%.)';
      if MsgBox(PromptMsg, mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      begin
        Skipped := False;
        if HasNew then
        begin
          if (not IsRealDirectory(NewDataDir)) or (not SafeDeleteDirTree(NewDataDir)) then
            Skipped := True;
        end;
        if HasLegacy then
        begin
          if (not IsRealDirectory(LegacyDataDir)) or (not SafeDeleteDirTree(LegacyDataDir)) then
            Skipped := True;
        end;
        if Skipped then
          MsgBox('One or more folders or entries were skipped for safety (for example, symbolic links, junctions, or locked files). Please review and remove them manually if desired.', mbInformation, MB_OK);
      end;
    end;
  end;
end;
