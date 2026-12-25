; SPDX-License-Identifier: GPL-3.0-or-later
#define Version GetEnv("VERSION")
#define Package GetEnv("FLOWMUX_PACKAGE_OUT") + "\Flowmux-win32-x64"
[Setup]
AppId=com.flowmux.App
AppName=Flowmux
AppVersion={#Version}
AppPublisher=Flowmux
AppPublisherURL=https://flowmux.org
AppSupportURL=https://github.com/flowmux-ai/flowmux/issues
AppUpdatesURL=https://github.com/flowmux-ai/flowmux/releases
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\Flowmux
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
UninstallDisplayIcon={app}\Flowmux.exe
UninstallDisplayName=Flowmux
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
[Run]
; The in-app updater passes /UPDATE=1 and expects Flowmux back after a silent install.
Filename: "{app}\Flowmux.exe"; WorkingDir: "{userdocs}"; Flags: nowait; Check: IsUpdate
Filename: "{app}\Flowmux.exe"; WorkingDir: "{userdocs}"; Description: "Open Flowmux"; Flags: nowait postinstall skipifsilent; Check: not IsUpdate

[Code]
const
  RunningMessage = 'Flowmux is running from %1, possibly in the background after Keep running. ' +
    'Open Flowmux, quit it and choose Stop agents, then try again. Nothing was changed.';

// A hidden host keeps terminals alive after Keep running, so look for any process in
// the folder rather than a window. Setup never stops it: that would end user sessions.
function FlowmuxRunning(Dir: String): Boolean;
var
  Locator, Service, Items: Variant;
  Pattern: String;
begin
  Result := False;
  if not DirExists(Dir) then exit;
  Pattern := AddBackslash(Dir);
  StringChangeEx(Pattern, '[', '[[]', True);
  StringChangeEx(Pattern, '_', '[_]', True);
  StringChangeEx(Pattern, '%', '[%]', True);
  StringChangeEx(Pattern, '\', '\\', True);
  StringChangeEx(Pattern, '''', '\''', True);
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Service := Locator.ConnectServer('.', 'root\CIMV2');
    // The original unins000.exe stays in the folder while its temporary copy runs.
    Items := Service.ExecQuery('SELECT ProcessId FROM Win32_Process WHERE ExecutablePath LIKE ''' +
      Pattern + '%'' AND NOT Name LIKE ''unins%''');
    Result := Items.Count > 0;
  except
    Log('Could not check for a running Flowmux: ' + GetExceptionMessage);
  end;
end;

function IsUpdate(): Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

// Silent setup exits with code 7 when this returns a message. The in-app updater starts
// setup before Flowmux quits, so give the user time to answer the quit dialog.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Waited: Integer;
begin
  Result := '';
  Waited := 0;
  if IsUpdate() then
    while (Waited < 180000) and FlowmuxRunning(ExpandConstant('{app}')) do
    begin
      Sleep(500);
      Waited := Waited + 500;
    end;
  if FlowmuxRunning(ExpandConstant('{app}')) then
    Result := FmtMessage(RunningMessage, [ExpandConstant('{app}')]);
end;

function InitializeUninstall(): Boolean;
begin
  Result := not FlowmuxRunning(ExpandConstant('{app}'));
  if not Result then
    SuppressibleMsgBox(FmtMessage(RunningMessage, [ExpandConstant('{app}')]), mbError, MB_OK, IDOK);
end;
