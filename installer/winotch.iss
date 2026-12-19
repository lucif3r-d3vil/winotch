; Winotch installer (Inno Setup 6). Built by CI:  iscc /DAppVersion=0.2.0 installer\winotch.iss
; Installs per user (no admin) into %LOCALAPPDATA%\Programs\Winotch.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define Repo "https://github.com/lucif3r-d3vil/winotch"

[Setup]
AppId={{8F3C2A51-7D4E-4B9A-9C61-2E5D7A1B4F09}
AppName=Winotch
AppVersion={#AppVersion}
AppVerName=Winotch {#AppVersion}
AppPublisher=lucif3r-d3vil
AppPublisherURL={#Repo}
AppSupportURL={#Repo}/issues
AppUpdatesURL={#Repo}/releases
DefaultDirName={autopf}\Winotch
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
OutputDir=..\target\installer
OutputBaseFilename=Winotch-Setup-{#AppVersion}
SetupIconFile=..\assets\winotch.ico
UninstallDisplayIcon={app}\winotch.exe
UninstallDisplayName=Winotch
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Winotch
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Winotch is closed by [Code] below, so no "close applications" page
CloseApplications=no
RestartApplications=no

[Tasks]
Name: "startup"; Description: "Start Winotch when I sign in"
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\target\release\winotch.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Winotch"; Filename: "{app}\winotch.exe"
Name: "{autoprograms}\Winotch Settings"; Filename: "{app}\winotch.exe"; Parameters: "settings"
Name: "{autodesktop}\Winotch"; Filename: "{app}\winotch.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Winotch"; ValueData: """{app}\winotch.exe"""; Tasks: startup; Flags: uninsdeletevalue

[Run]
; point Claude Code hooks (if connected) and the startup entry at the installed exe
Filename: "{app}\winotch.exe"; Parameters: "post-install"; Flags: runhidden waituntilterminated
Filename: "{app}\winotch.exe"; Description: "Open Winotch"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; remove Claude Code hooks, the startup entry and phone-link firewall rules
Filename: "{app}\winotch.exe"; Parameters: "cleanup"; Flags: runhidden waituntilterminated; RunOnceId: "WinotchCleanup"

[Code]
var
  WasRunning: Boolean;
  RemoveData: Boolean;

function IsRunning(): Boolean;
begin
  Result := FindWindowByClassName('WinotchNotch') <> 0;
end;

procedure StopWinotch();
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM winotch.exe /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(400);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  WasRunning := IsRunning();
  if WasRunning then StopWinotch();
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  // a silent upgrade (winget) puts Winotch back if it was running
  if (CurStep = ssPostInstall) and WasRunning and WizardSilent() then
    Exec(ExpandConstant('{app}\winotch.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

function InitializeUninstall(): Boolean;
begin
  if IsRunning() then StopWinotch();
  RemoveData := False;
  if not UninstallSilent() then
    RemoveData := MsgBox('Also delete Winotch''s settings, paired phones and shelf list?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and RemoveData then
  begin
    DelTree(ExpandConstant('{localappdata}\Winotch'), True, True, True);
    DelTree(ExpandConstant('{%USERPROFILE}\.claude\winotch'), True, True, True);
  end;
end;
