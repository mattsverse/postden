; The Windows installer, compiled with Inno Setup 6 by scripts/installer-windows.sh, which defines:
;   Version        the release's version, such as 0.12.0 or 0.12.1-nightly.202612130300
;   NumericVersion its major.minor.patch, for the setup's file version
;   Arch           x64 or arm64
;   Source         the postden.exe to install
;   OutputDir, OutputBaseFilename where the setup goes
;
; It installs for the current user only, under %LOCALAPPDATA%\Programs\Postden, so it never asks
; for administrator rights and Postden can update itself in place. crates/update finds an
; installed copy by Postden-installer.txt next to postden.exe, and updates it by running the next
; release's setup with /VERYSILENT /update=1.
;
; The folder may hold the user's own files, so every file the installer adds has a name only
; Postden uses: installing never overwrites theirs, and uninstalling never deletes it.

#ifndef Version
  #error Define Version, NumericVersion, Arch, Source, OutputDir and OutputBaseFilename
#endif

; The bundle identifier, which Postden also uses as its AppUserModelID (apps/desktop/src/main.rs).
#define AppId "com.matteogassend.postden"

[Setup]
; Never change: Windows tells installs apart by it, and upgrades find the previous one with it.
; Both architectures share it, so installing one replaces the other.
AppId={{D1615F60-BA48-407E-B136-0A9FF5C54645}
AppName=Postden
AppVersion={#Version}
AppVerName=Postden {#Version}
AppPublisher=Matteo Gassend
AppPublisherURL=https://github.com/mattsverse/postden
AppSupportURL=https://github.com/mattsverse/postden/issues
AppUpdatesURL=https://github.com/mattsverse/postden/releases
AppCopyright=Copyright (c) 2026 Matteo Gassend
VersionInfoVersion={#NumericVersion}
; Per user: {autopf} is %LOCALAPPDATA%\Programs and the uninstall entry lives in HKCU.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Postden
DisableProgramGroupPage=yes
UninstallDisplayName=Postden
UninstallDisplayIcon={app}\postden.ico
SetupIconFile=postden.ico
LicenseFile=..\..\LICENSE
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
ArchitecturesAllowed={#Arch}
ArchitecturesInstallIn64BitMode={#Arch}
MinVersion=10.0
; postden.exe is replaced in place: close a running Postden (an update quits it first anyway).
CloseApplications=force
RestartApplications=no
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Source}"; DestDir: "{app}"; DestName: "postden.exe"; Flags: ignoreversion
Source: "postden.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "Postden-LICENSE.txt"; Flags: ignoreversion
; Marks the copy as installed, so Postden updates it with the next release's setup.
Source: "Postden-installer.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The AppUserModelID matches the one Postden takes, so the taskbar groups its window and
; notifications under this shortcut.
Name: "{autoprograms}\Postden"; Filename: "{app}\postden.exe"; IconFilename: "{app}\postden.ico"; AppUserModelID: "{#AppId}"
Name: "{autodesktop}\Postden"; Filename: "{app}\postden.exe"; IconFilename: "{app}\postden.ico"; AppUserModelID: "{#AppId}"; Tasks: desktopicon

[Run]
Filename: "{app}\postden.exe"; Description: "{cm:LaunchProgram,Postden}"; Flags: nowait postinstall skipifsilent
; An update Postden started: it quit for the setup, so start it again.
Filename: "{app}\postden.exe"; Flags: nowait; Check: IsUpdate

[UninstallRun]
; A running Postden (perhaps only in the tray) would keep postden.exe from being removed. Only
; this copy is stopped: a portable one running from elsewhere is left alone.
; It runs in {app}, so the path, which may hold quotes, never goes through the command line.
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -Command ""$exe = Join-Path $PWD.ProviderPath 'postden.exe'; Get-Process postden -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -eq $exe } | Stop-Process -Force"""; WorkingDir: "{app}"; Flags: runhidden; RunOnceId: "StopPostden"

[Registry]
; Postden registers its notifications' name and icon here when it starts; remove them with it.
; Mail, accounts and settings stay, so a reinstall picks up where this one left off.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppId}"; Flags: uninsdeletekey dontcreatekey

[Code]
var
  Installed: Boolean;

function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:update|0}') = '1';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    Installed := True;
end;

// Postden quit for this update. If it failed or was cancelled, start whichever postden.exe is
// there, old or new, so the user isn't left without it.
procedure DeinitializeSetup;
var
  Exe: String;
  Code: Integer;
begin
  if IsUpdate and not Installed then
  try
    Exe := ExpandConstant('{app}\postden.exe');
    if FileExists(Exe) then
      Exec(Exe, '', '', SW_SHOWNORMAL, ewNoWait, Code);
  except
    // Setup stopped before it knew where Postden is: nothing to start.
  end;
end;
