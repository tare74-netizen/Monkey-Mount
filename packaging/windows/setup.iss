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
AppVersion=4.4-dev-rc49free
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
UninstallDisplayIcon={app}\MonkeyNetworkServer.exe
CloseApplications=yes
RestartApplications=no
LicenseFile={#Payload}\COPYING

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"
Name: "autostart"; Description: "Start the server at Windows sign-in"; Flags: unchecked
Name: "firewall"; Description: "Allow DATA and CONTROL on private local networks (requires administrator approval)"; Flags: unchecked

[Files]
Source: "{#Payload}\MonkeyNetworkServer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\launch.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\default-config.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\COPYING"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Payload}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Monkey Network Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Open"; WorkingDir: "{app}"; IconFilename: "{app}\MonkeyNetworkServer.exe"
Name: "{group}\Restart Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Restart"
Name: "{group}\Stop Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Stop"
Name: "{group}\Allow private LAN"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Firewall"
Name: "{group}\Remove private LAN rule"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action RemoveFirewall"
Name: "{userdesktop}\Monkey Network Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Open"; IconFilename: "{app}\MonkeyNetworkServer.exe"; Tasks: desktopicon
Name: "{userstartup}\Monkey Network Server"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Start"; Tasks: autostart

[InstallDelete]
Type: files; Name: "{userstartup}\Monkey Network Server.lnk"; Tasks: not autostart
Type: files; Name: "{userdesktop}\Monkey Network Server.lnk"; Tasks: not desktopicon

[Run]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Firewall"; Tasks: firewall; Flags: runhidden waituntilterminated
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Open"; Description: "Open Monkey Network Server"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\launch.ps1"" -Action Stop"; Flags: runhidden waituntilterminated; RunOnceId: StopOwnedServer
