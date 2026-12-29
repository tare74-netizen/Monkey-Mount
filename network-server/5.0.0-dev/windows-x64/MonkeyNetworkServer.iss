; SPDX-License-Identifier: GPL-3.0-or-later
; Native desktop + Rust server, one runtime executable. No WebView dependency.
#ifndef PayloadDir
  #define PayloadDir "payload"
#endif
#ifndef SetupOutput
  #define SetupOutput "dist"
#endif
[Setup]
AppId=MonkeyNetworkServerNative5
AppName=Monkey Network Server
AppVersion=5.0.0-dev
AppPublisher=Monkey Incorporate
DefaultDirName={code:ChooseDefaultDir}
DefaultGroupName=Monkey Network Server
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
AppMutex=MonkeyNetworkServerNative
CloseApplications=no
RestartApplications=no
UninstallDisplayIcon={app}\MonkeyNetworkServer.exe
OutputDir={#SetupOutput}
OutputBaseFilename=MonkeyNetworkServer-5-Native-Setup-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupLogging=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "autostart"; Description: "Start at Windows sign-in (current user)"; Flags: unchecked; Check: NoOldTask

[Files]
Source: "{#PayloadDir}\MonkeyNetworkServer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\README-NATIVE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Monkey Network Server"; Filename: "{app}\MonkeyNetworkServer.exe"; Parameters: "--config ""{app}\monkey-server.json"""; WorkingDir: "{app}"
Name: "{group}\Uninstall Monkey Network Server"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Monkey Network Server"; Filename: "{app}\MonkeyNetworkServer.exe"; Parameters: "--config ""{app}\monkey-server.json"""; WorkingDir: "{app}"; Tasks: desktopicon
Name: "{userstartup}\Monkey Network Server"; Filename: "{app}\MonkeyNetworkServer.exe"; Parameters: "--config ""{app}\monkey-server.json"""; WorkingDir: "{app}"; Tasks: autostart; Check: NoOldTask

[Run]
Filename: "{app}\MonkeyNetworkServer.exe"; Parameters: "--config ""{app}\monkey-server.json"""; WorkingDir: "{app}"; Description: "Start Monkey Network Server"; Flags: postinstall nowait skipifsilent unchecked; Check: NoOldTask

[Code]
var
  ExistingTask: Boolean;

function NoOldTask: Boolean;
begin
  Result := not ExistingTask;
end;

function InitializeSetup: Boolean;
var
  Code: Integer;
begin
  ExistingTask := False;
  if Exec(ExpandConstant('{sys}\schtasks.exe'),
    '/Query /TN "Monkey Network Server 5"', '', SW_HIDE, ewWaitUntilTerminated, Code) then
    ExistingTask := (Code = 0);
  Result := True;
end;

function ChooseDefaultDir(Param: String): String;
begin
  if FileExists('E:\MonkeyNetworkServer5\MonkeyNetworkServer.exe') then
    Result := 'E:\MonkeyNetworkServer5'
  else
    Result := ExpandConstant('{localappdata}\Programs\Monkey Network Server');
end;

procedure InitializeWizard;
begin
  if ExistingTask then
    MsgBox('The existing Monkey Network Server 5 scheduled task was detected. Stop the old server before installing. Its task and settings will be preserved. Install into its existing folder to retain its configuration; the installer will not add another startup shortcut or start a second server.', mbInformation, MB_OK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  OldExe, BackupDir, BackupExe: String;
begin
  Result := '';
  OldExe := ExpandConstant('{app}\MonkeyNetworkServer.exe');
  if FileExists(OldExe) then
  begin
    BackupDir := ExpandConstant('{app}\native-install-backups\') +
      GetDateTimeString('yyyymmdd-hhnnss', '-', ':');
    BackupExe := BackupDir + '\MonkeyNetworkServer.exe';
    if not ForceDirectories(BackupDir) then
      Result := 'Cannot create existing executable backup; installation stopped.'
    else if FileExists(BackupExe) then
      Result := 'Backup already exists; installation stopped.'
    else if not FileCopy(OldExe, BackupExe, True) then
      Result := 'Could not back up the previous executable. Stop the old server and retry.';
  end;
end;

function InitializeUninstall: Boolean;
begin
  Result := True;
  { Uninstall only setup-owned files and shortcuts. No recursive deletion of
    app data, title policies, learning history, game roots or backup files. }
  if not UninstallSilent then
    MsgBox('The server must be stopped before uninstalling. Configuration, learning data, and existing backups are retained. Any pre-existing scheduled task is not removed by this installer.', mbInformation, MB_OK);
end;
