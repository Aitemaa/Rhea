; Rhea Reel Windows Installer (Inno Setup 6)
; Build from repo root:
;   ISCC.exe /DAppVersion=0.2.0 /DSourceDir=<abs>\target\release /DOutputDir=<abs>\target\release packaging\windows\rhea.iss
;
; Installs per user by default (no admin prompt) into %LOCALAPPDATA%\Programs\Rhea Reel.
; User config in %APPDATA%\rhea and saved clips in %USERPROFILE%\Videos\Rhea are never touched.

#ifndef AppVersion
  #define AppVersion "0.2.0"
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
AppName=Rhea Reel
AppVersion={#AppVersion}
AppVerName=Rhea Reel {#AppVersion}
AppPublisher=Ignatius Karel
AppPublisherURL=https://github.com/Aitemaa/Karec
AppSupportURL=https://github.com/Aitemaa/Karec/issues
AppCopyright=Copyright (c) Ignatius Karel
VersionInfoVersion={#AppVersion}
VersionInfoDescription=Rhea Reel Setup
DefaultDirName={autopf}\Rhea Reel
DefaultGroupName=Rhea Reel
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\rhea.exe
UninstallDisplayName=Rhea Reel
WizardStyle=modern
Compression=lzma2/ultra
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=rhea-{#AppVersion}-windows-x64-setup
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked
Name: "startup"; Description: "Start Rhea armed in background when I sign in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\rhea.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rhea Reel"; Filename: "{app}\rhea.exe"; Comment: "Instant native replay & game clip recorder"
Name: "{autodesktop}\Rhea Reel"; Filename: "{app}\rhea.exe"; Comment: "Instant native replay & game clip recorder"; Tasks: desktopicon
Name: "{autostartup}\Rhea Reel"; Filename: "{app}\rhea.exe"; Parameters: "--minimized"; Comment: "Start Rhea replay buffer on sign-in"; Tasks: startup

[Registry]
; Enable "rhea" in Win+R Run dialog.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\rhea.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\rhea.exe"; Flags: uninsdeletekey

[Run]
Filename: "{app}\rhea.exe"; Description: "Launch Rhea Reel"; Flags: nowait postinstall skipifsilent

[Code]
procedure QuitRunningRhea(ExePath: string);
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
  QuitRunningRhea(ExpandConstant('{app}\rhea.exe'));
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    QuitRunningRhea(ExpandConstant('{app}\rhea.exe'));
  end;
end;
