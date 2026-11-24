; Karec Windows Installer (Inno Setup 6)
; Build from repo root:
;   ISCC.exe /DAppVersion=0.1.0 /DSourceDir=<abs>\target\release /DOutputDir=<abs>\target\release packaging\windows\karec.iss
;
; Installs per user by default (no admin prompt) into %LOCALAPPDATA%\Programs\Karec.
; User config in %APPDATA%\karec and saved clips in %USERPROFILE%\Videos\Karec are never touched.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\target\release"
#endif

[Setup]
; Never change AppId after first release.
AppId={{65369891-4E26-447C-833A-1ECAA3F067A8}
AppName=Karec
AppVersion={#AppVersion}
AppVerName=Karec {#AppVersion}
AppPublisher=Ignatius Karel
AppPublisherURL=https://github.com/Aitemaa/Karec
AppSupportURL=https://github.com/Aitemaa/Karec/issues
AppCopyright=Copyright (c) Ignatius Karel
VersionInfoVersion={#AppVersion}
VersionInfoDescription=Karec Setup
DefaultDirName={autopf}\Karec
DefaultGroupName=Karec
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\karec.exe
UninstallDisplayName=Karec
WizardStyle=modern
Compression=lzma2/ultra
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=karec-{#AppVersion}-windows-x64-setup
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked
Name: "startup"; Description: "Start Karec armed in background when I sign in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\karec.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Karec"; Filename: "{app}\karec.exe"; Comment: "Instant native replay & game clip recorder"
Name: "{autodesktop}\Karec"; Filename: "{app}\karec.exe"; Comment: "Instant native replay & game clip recorder"; Tasks: desktopicon
Name: "{autostartup}\Karec"; Filename: "{app}\karec.exe"; Parameters: "--minimized"; Comment: "Start Karec replay buffer on sign-in"; Tasks: startup

[Registry]
; Enable "karec" in Win+R Run dialog.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\karec.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\karec.exe"; Flags: uninsdeletekey

[Run]
Filename: "{app}\karec.exe"; Description: "Launch Karec"; Flags: nowait postinstall skipifsilent

[Code]
procedure QuitRunningKarec(ExePath: string);
var
  ResultCode: Integer;
begin
  if FileExists(ExePath) then
  begin
    Exec(ExePath, 'quit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(700);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  QuitRunningKarec(ExpandConstant('{app}\karec.exe'));
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    QuitRunningKarec(ExpandConstant('{app}\karec.exe'));
  end;
end;
