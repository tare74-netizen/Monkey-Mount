; SPDX-License-Identifier: GPL-3.0-or-later
#ifndef Payload
  #error Payload must point to the staged Windows files
#endif
#ifndef Output
  #error Output must point to the output directory
#endif
[Setup]
AppId=MonkeyNetworkServer-Rust
AppName=Monkey Network Server
AppVersion=6.0 (05C13)
VersionInfoVersion=6.0.0.13
AppPublisher=Monkey Incorporate
DefaultDirName={localappdata}\Programs\Monkey Network Server
DefaultGroupName=Monkey Network Server
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#Output}
OutputBaseFilename=MonkeyNetworkServer-Windows-x64-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile={#Payload}\monkey-network-server.ico
UninstallDisplayIcon={app}\monkey-network-server.ico
CloseApplications=yes
RestartApplications=no
LicenseFile={#Payload}\COPYING

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"
Name: "autostart"; Description: "Start the server and tray icon at Windows sign-in"
Name: "firewall"; Description: "Allow DATA and CONTROL on private local networks (requires administrator approval)"; Flags: unchecked

[Files]
Source: "{#Payload}\MonkeyNetworkServer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\launch.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\tray.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\migrate-legacy.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\monkey-network-server.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\default-config.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\COPYING"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Monkey Network Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\tray.ps1"" -Open"; WorkingDir: "{app}"; IconFilename: "{app}\monkey-network-server.ico"
Name: "{group}\Restart Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Restart"
Name: "{group}\Stop Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Stop"
Name: "{group}\Allow private LAN"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Firewall"
Name: "{group}\Remove private LAN rule"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action RemoveFirewall"
Name: "{userdesktop}\Monkey Network Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\tray.ps1"" -Open"; IconFilename: "{app}\monkey-network-server.ico"; Tasks: desktopicon
Name: "{userstartup}\Monkey Network Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\tray.ps1"""; Tasks: autostart

[InstallDelete]
Type: files; Name: "{userstartup}\Monkey Network Server.lnk"; Tasks: not autostart
Type: files; Name: "{userdesktop}\Monkey Network Server.lnk"; Tasks: not desktopicon

[Run]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\migrate-legacy.ps1"""; Description: "Detect, back up and migrate a previous native server"; Flags: runhidden waituntilterminated skipifsilent
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Firewall"; Tasks: firewall; Flags: runhidden waituntilterminated
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\tray.ps1"" -Open"; Description: "Open Monkey Network Server"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\tray.ps1"" -Shutdown"; Flags: runhidden waituntilterminated; RunOnceId: StopTray
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Stop"; Flags: runhidden waituntilterminated; RunOnceId: StopOwnedServer

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  PowerShell: String;
  TrayScript: String;
  LaunchScript: String;
begin
  Result := '';
  PowerShell := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
  TrayScript := ExpandConstant('{app}\tray.ps1');
  LaunchScript := ExpandConstant('{app}\launch.ps1');
  if FileExists(TrayScript) then
  begin
    if not Exec(PowerShell, '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + TrayScript + '" -Shutdown', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    begin
      Result := 'Close the previous Monkey Network Server tray before updating.';
      exit;
    end;
  end;
  if FileExists(LaunchScript) then
  begin
    if not Exec(PowerShell, '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + LaunchScript + '" -Action Stop', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
      Result := 'Stop the previous Monkey Network Server before updating.';
  end;
end;
