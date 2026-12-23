; The Windows installer, built with Inno Setup by scripts/package-windows.ps1:
;   ISCC /DVersion=X.Y.Z /DSource=<hideCore's folder, whole> /O<output> hidecore.iss
;
; It installs for the current user, in %LOCALAPPDATA%\Programs\hideCore, without asking
; for administrator rights. A newer installer upgrades an installed copy. Removing it
; keeps hideCore's data, which is in other folders (ADR 0033).

#ifndef Version
  #error Pass the version: /DVersion=X.Y.Z
#endif
#ifndef Source
  #error Pass the folder to install: /DSource=FOLDER
#endif

[Setup]
; Never change the AppId: it is how a new version finds the installed one.
AppId={{02660341-5EC1-4F91-83B3-7401DCF7F045}
AppName=hideCore
AppVersion={#Version}
AppVerName=hideCore {#Version}
AppPublisher=hideCore
AppPublisherURL=https://youhide.github.io/hideCore/
AppSupportURL=https://github.com/youhide/hideCore/issues
AppUpdatesURL=https://github.com/youhide/hideCore/releases
AppComments=Docker and Linux machines, native and fast
VersionInfoVersion={#Version}
DefaultDirName={autopf}\hideCore
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
; Not on Arm, which would run the programs, but not the engine: WSL's Linux there is
; for that processor.
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
; The oldest that has WSL 2.
MinVersion=10.0.19041
SetupIconFile=..\icons\hidecore.ico
UninstallDisplayIcon={app}\bin\hidecore-ui.exe
UninstallDisplayName=hideCore
WizardStyle=modern
ShowLanguageDialog=auto
; What `hidecore stop` below did not close, as a terminal with `docker` at work.
CloseApplications=yes
RestartApplications=no
Compression=lzma2/ultra64
SolidCompression=yes
OutputBaseFilename=hideCore-{#Version}-windows-x86_64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "dutch"; MessagesFile: "compiler:Languages\Dutch.isl"
Name: "polish"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "ukrainian"; MessagesFile: "compiler:Languages\Ukrainian.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "chinesetraditional"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"

[CustomMessages]
NeedsWsl=hideCore needs WSL 2, which this computer does not have yet. In a terminal with the rights of an administrator, run%n%nwsl --install --no-distribution%n%nand then restart the computer.
StillRuns=The hideCore that is installed did not stop. Quit it, and try again.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs
; An engine that was removed leaves this name in Docker's configuration, and without a program
; of that name `docker pull` fails, for public images too. It is the same store. Any other of
; the name comes first in the PATH.
Source: "{#Source}\docker\bin\docker-credential-wincred.exe"; DestDir: "{app}\docker\bin"; DestName: "docker-credential-desktop.exe"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\hideCore"; Filename: "{app}\bin\hidecore-ui.exe"
Name: "{autodesktop}\hideCore"; Filename: "{app}\bin\hidecore-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\bin\hidecore-ui.exe"; Description: "{cm:LaunchProgram,hideCore}"; Flags: nowait postinstall skipifsilent
; Nobody is there to ask: it runs again if it ran.
Filename: "{app}\bin\hidecore-ui.exe"; Flags: nowait skipifnotsilent; Check: ItRan

[UninstallRun]
; It stops, and takes back its entry at login, its folders in the PATH and what it told Docker.
Filename: "{app}\bin\hidecore.exe"; Parameters: "leave"; Flags: runhidden waituntilterminated; RunOnceId: "leave"

[Code]
var
  Ran, Stopped, Done: Boolean;

function ItRan: Boolean;
begin
  Result := Ran;
end;

{ The installed one stops as it should, containers and all, before Windows would close it. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Command: String;
  Code: Integer;
begin
  Command := ExpandConstant('{app}\bin\hidecore.exe');
  if not FileExists(Command) then
    Exit;
  if not Exec(Command, 'stop --for-update', '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := 1;
  { 3: neither the engine nor the app ran. }
  Ran := Code = 0;
  Stopped := Code <> 3;
  if (Code <> 0) and (Code <> 3) then
    Result := CustomMessage('StillRuns');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    Done := True;
end;

{ An update that nobody watches and that failed: the old app was closed for it, and comes back. }
procedure DeinitializeSetup;
var
  Code: Integer;
begin
  if WizardSilent and Stopped and not Done then
    Exec(ExpandConstant('{app}\bin\hidecore-ui.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

{ Windows has the command also without WSL, and it ends with 50 there. }
function HasWsl: Boolean;
var
  Code: Integer;
begin
  Result := Exec(ExpandConstant('{sys}\wsl.exe'), '--status', '', SW_HIDE, ewWaitUntilTerminated, Code)
    and (Code <> 50);
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and not HasWsl then
  begin
    WizardForm.FinishedLabel.Caption :=
      WizardForm.FinishedLabel.Caption + #13#10 + CustomMessage('NeedsWsl');
    { The page was laid out for less. }
    WizardForm.IncTopDecHeight(WizardForm.RunList,
      WizardForm.AdjustLabelHeight(WizardForm.FinishedLabel) + ScaleY(8));
  end;
end;
