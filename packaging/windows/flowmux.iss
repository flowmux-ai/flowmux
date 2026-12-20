; SPDX-License-Identifier: GPL-3.0-or-later
#define Version GetEnv("VERSION")
#define Package GetEnv("FLOWMUX_PACKAGE_OUT") + "\Flowmux-win32-x64"
[Setup]
AppId=com.flowmux.App
AppName=Flowmux
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Flowmux
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
UninstallDisplayIcon={app}\Flowmux.exe
OutputBaseFilename=flowmux-desktop_{#Version}_amd64
OutputDir=..\..\dist
SetupIconFile=..\..\apps\desktop\dist\flowmux.ico
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
CloseApplications=no
RestartApplications=no
; Preserve the user's profile and running terminal processes.
[Files]
Source: "{#Package}\*"; DestDir: "{app}"; Flags: recursesubdirs createallsubdirs ignoreversion
[Icons]
Name: "{autoprograms}\Flowmux"; Filename: "{app}\Flowmux.exe"; AppUserModelID: "com.flowmux.App"; WorkingDir: "{userdocs}"
