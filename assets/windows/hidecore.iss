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
AppPublisherURL=https://hidecore.app/
AppSupportURL=https://github.com/youhide/hideCore/issues
AppUpdatesURL=https://github.com/youhide/hideCore/releases
AppComments=Docker and Linux machines, native and fast
VersionInfoVersion={#Version}
DefaultDirName={autopf}\hideCore
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
; Not on Arm, which would run the programs, but not the engine: WSL's Linux there is
; for that processor.
ArchitecturesAllowed=x64os
; Its own programs too: one of 32 bits does not find Windows' wsl.exe.
SetupArchitecture=x64
; The app it opens would inherit it, and could follow no junction that the user has made.
; It is for installers with more rights than their user.
RedirectionGuard=no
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

[Messages]
; For all languages, as below. Afterwards it would be too late to say it.
ConfirmUninstall=Remove %1? What runs in it stops.%n%nYour containers, images, volumes and machines stay on this computer, and a hideCore that you install later finds them again. If you do not want them any more, choose No, and first run this in a terminal:%n%nhidecore delete

[CustomMessages]
NeedsWsl=hideCore needs WSL 2, which this computer does not have yet. In a terminal with the rights of an administrator, run%n%nwsl --install --no-distribution%n%nand then restart the computer.
IsNewer=hideCore %1 is installed, and %2 takes its place.
IsOlder=hideCore %1 is installed, and %2, which is older, takes its place. If the newer one has changed your data, the older one does not open it. Nothing of it is lost: update again to use it.
StopsMeanwhile=hideCore and what runs in it stop meanwhile. Docker then starts the containers that have a restart policy. Images, volumes, machines and settings stay as they are.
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
Filename: "{app}\bin\hidecore-ui.exe"; Flags: nowait skipifnotsilent; Check: ItRan; BeforeInstall: ForgetUnfinished

[Registry]
; The app's name and icon for its notifications, which it writes itself.
Root: HKA; Subkey: "Software\Classes\AppUserModelId\io.github.youhide.hidecore"; Flags: dontcreatekey uninsdeletekey

[UninstallDelete]
; A newer version that the app has downloaded, and that never took its place (hidecore-update).
Type: files; Name: "{app}\..\hideCore-update.exe"
; What Kubernetes' switch has fetched for who had none, and what is left of one that ran.
Type: files; Name: "{app}\bin\kubectl.exe"
Type: files; Name: "{app}\bin\kubectl.new"
Type: files; Name: "{app}\bin\kubectl.old"

[UninstallRun]
; It stops, and takes back its entry at login, its folders in the PATH and what it told Docker.
Filename: "{app}\bin\hidecore.exe"; Parameters: "leave"; Flags: runhidden waituntilterminated; RunOnceId: "leave"

[Code]
var
  { The engine ran, or the app, or perhaps: it did not say. }
  Stopped: Boolean;
  Ran, Done: Boolean;
  { Its files are being put in place. }
  Began: Boolean;

function ItRan: Boolean;
begin
  Result := Ran;
end;

function IsInstalled: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\bin\hidecore.exe'));
end;

procedure InitializeWizard;
begin
  WizardForm.ReadyMemo.WordWrap := True;
  WizardForm.ReadyMemo.ScrollBars := ssVertical;
end;

{ The last page before it begins says what an update stops. The first time there is nothing
  to say. }
function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = wpReady) and not IsInstalled;
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo,
  MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
var
  Old, New: Int64;
  Major, Minor, Patch, Rest: Word;
  Message, Installed: String;
begin
  Result := CustomMessage('StopsMeanwhile');
  if not GetPackedVersion(ExpandConstant('{app}\bin\hidecore-ui.exe'), Old)
    or not StrToVersion('{#Version}', New) then
    Exit;
  Message := 'IsNewer';
  if ComparePackedVersion(New, Old) < 0 then
    Message := 'IsOlder';
  UnpackVersionComponents(Old, Major, Minor, Patch, Rest);
  Installed := Format('%d.%d.%d', [Major, Minor, Patch]);
  Message := FmtMessage(CustomMessage(Message), [Installed, '{#Version}']);
  Result := Message + NewLine + NewLine + Result;
end;

{ What the app wrote down before it started this one for an update, and reads when it opens
  again (hidecore-update, unfinished.rs). }
function UnfinishedUpdate: String;
begin
  Result := ExpandConstant('{%USERPROFILE}\.hidecore\unfinished-update');
end;

{ Also of an update that failed before, and that this one puts right. }
procedure ForgetUnfinished;
begin
  DeleteFile(UnfinishedUpdate);
end;

{ Why the update failed, for the app to say. It is in English, as the app. What somebody opened
  by hand has said so on its own pages, and nothing here is about it. }
procedure Tell(Reason: String);
var
  Lines: TArrayOfString;
begin
  if (ExpandConstant('{param:FromApp|}') = '') or not FileExists(UnfinishedUpdate) then
    Exit;
  SetArrayLength(Lines, 1);
  Lines[0] := Reason;
  SaveStringsToUTF8FileWithoutBOM(UnfinishedUpdate, Lines, True);
end;

{ The last thing that a program said, without its name. }
function LastSaid(Lines: TArrayOfString): String;
var
  I: Integer;
begin
  for I := GetArrayLength(Lines) - 1 downto 0 do
  begin
    Result := Trim(Lines[I]);
    if Result <> '' then
      Break;
  end;
  if Pos('hidecore: ', Result) = 1 then
    Delete(Result, 1, Length('hidecore: '));
end;

{ The installed one stops as it should, containers and all, before Windows would close it. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Command, Said: String;
  Output: TExecOutput;
  Code: Integer;
begin
  if not IsInstalled then
    Exit;
  Command := ExpandConstant('{app}\bin\hidecore.exe');
  if not ExecAndCaptureOutput(Command, 'stop --for-update', '', SW_HIDE, ewWaitUntilTerminated,
    Code, Output) then
    Code := 1;
  { 3: neither the engine nor the app ran. }
  Ran := Code = 0;
  { Or it ran before somebody went back and tried again. }
  Stopped := Stopped or (Code <> 3);
  if (Code <> 0) and (Code <> 3) then
  begin
    Result := CustomMessage('StillRuns');
    Said := LastSaid(Output.StdErr);
    if Said <> '' then
      Said := ': ' + Said;
    Tell('the one that is installed did not stop' + Said);
  end;
end;

{ Whether Setup calls a file so while it writes it: `is-`, ten letters or digits, `.tmp`. }
function IsHalfWritten(Name: String): Boolean;
var
  I: Integer;
begin
  Result := (Length(Name) = 17) and (Copy(Name, 1, 3) = 'is-') and (Copy(Name, 14, 4) = '.tmp');
  for I := 4 to 13 do
    Result := Result and (((Name[I] >= 'A') and (Name[I] <= 'Z'))
      or ((Name[I] >= '0') and (Name[I] <= '9')));
end;

{ Takes away what an installer that was ended by force had half written. Its next one takes
  other names. Not through a link, which leads out of hideCore's folder. }
procedure RemoveHalfWritten(Folder: String);
var
  Found: TFindRec;
begin
  if not FindFirst(Folder + '\*', Found) then
    Exit;
  try
    repeat
      if Found.Attributes and FILE_ATTRIBUTE_REPARSE_POINT <> 0 then
        Continue;
      if Found.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0 then
      begin
        if IsHalfWritten(Found.Name) then
          DeleteFile(Folder + '\' + Found.Name);
      end
      else if (Found.Name <> '.') and (Found.Name <> '..') then
        RemoveHalfWritten(Folder + '\' + Found.Name);
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then
  begin
    Began := True;
    RemoveHalfWritten(ExpandConstant('{app}'));
  end;
  if CurStep = ssPostInstall then
  begin
    Done := True;
    { Too late for the app that a silent one has opened by now: it does so itself before. }
    ForgetUnfinished;
  end;
end;

{ An update that failed, or that somebody gave up: the old app was closed for it, and comes back. }
procedure DeinitializeSetup;
var
  Code: Integer;
begin
  if Began and not Done then
    Tell('the installer could not put its files in place');
  if Stopped and not Done then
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
  { No page comes after this one, which Setup does not know. }
  if (CurPageID = wpSelectTasks) and not IsInstalled then
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
  if (CurPageID = wpFinished) and not HasWsl then
  begin
    WizardForm.FinishedLabel.Caption :=
      WizardForm.FinishedLabel.Caption + #13#10 + CustomMessage('NeedsWsl');
    { The page was laid out for less. }
    WizardForm.IncTopDecHeight(WizardForm.RunList,
      WizardForm.AdjustLabelHeight(WizardForm.FinishedLabel) + ScaleY(8));
  end;
end;
