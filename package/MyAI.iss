; The installer. package\build.ps1 gathers the files and runs this with Inno Setup.
; It installs for the current user only, so Windows does not ask for an administrator.

#ifndef Version
  #define Version "0.1.0"
#endif
; A test copy gets another name and number, so that it never touches the real one.
#ifndef Name
  #define Name "MyAI"
  #define Id "6E0B7C1E-3C52-4C0E-9B1D-7A4F5D1C8A26"
  #define Running "MyAI-is-running"
#endif

[Setup]
AppId={{{#Id}}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
UninstallDisplayIcon={app}\MyAI.exe
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\{#Name}
DisableProgramGroupPage=yes
; Always ask, so running the installer again can move MyAI.
DisableDirPage=no
DirExistsWarning=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
CloseApplications=no
SetupIconFile=icon.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\dist
OutputBaseFilename={#Name}-Setup

[Tasks]
Name: "desktopicon"; Description: "Put MyAI on the desktop as well"

[Files]
Source: "files\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\{#Name}"; Filename: "{app}\MyAI.exe"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\MyAI.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\MyAI.exe"; Description: "Start MyAI"; Flags: nowait postinstall skipifsilent
; Open MyAI again after an update.
Filename: "{app}\MyAI.exe"; Flags: nowait; Check: Updating

; Says where the data is (src/home.rs). The uninstaller reads it first.
[UninstallDelete]
Type: files; Name: "{app}\data-folder.txt"

[Code]
var
  DataPage: TInputDirWizardPage;
  OldApp, OldData: String;

{ The data folder of the program in this folder. }
function DataOf(App: String): String;
var
  Lines: TArrayOfString;
begin
  Result := ExpandConstant('{localappdata}\{#Name}');
  if (App <> '') and LoadStringsFromFile(AddBackslash(App) + 'data-folder.txt', Lines) then
    if GetArrayLength(Lines) > 0 then
      if Trim(Lines[0]) <> '' then
        Result := Trim(Lines[0]);
end;

{ Nothing in this folder? }
function IsEmpty(Dir: String): Boolean;
var
  Found: TFindRec;
begin
  Result := True;
  if FindFirst(AddBackslash(Dir) + '*', Found) then
  try
    repeat
      if (Found.Name <> '.') and (Found.Name <> '..') then
        Result := False;
    until not Result or not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

{ Is this a data folder of MyAI? }
function IsData(Dir: String): Boolean;
begin
  Result := FileExists(AddBackslash(Dir) + 'settings.json') and DirExists(AddBackslash(Dir) + 'chats');
end;

{ Can we write here? Setup has no administrator rights, so Program Files is closed to it. }
function CanWrite(Dir: String): Boolean;
var
  Fresh: Boolean;
  Test: String;
begin
  Fresh := not DirExists(Dir);
  Test := AddBackslash(Dir) + 'myai-test.tmp';
  Result := ForceDirectories(Dir) and SaveStringToFile(Test, 'x', False);
  DeleteFile(Test);
  if Fresh then
    RemoveDir(Dir);
  if not Result then
    SuppressibleMsgBox('MyAI may not write to this folder:' + #13#10#13#10 + Dir + #13#10#13#10 + 'Choose another one.', mbError, MB_OK, IDOK);
end;

{ Adds the page that asks for the data folder. }
procedure InitializeWizard;
begin
  if not RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{' + '{#Id}' + '}_is1', 'Inno Setup: App Path', OldApp) then
    OldApp := '';
  OldData := DataOf(OldApp);
  DataPage := CreateInputDirPage(wpSelectDir, 'Where should MyAI keep its data?',
    'Chats, settings, skills, the program that runs the models, and the models you download.',
    'This can take many GB, so a drive with free space is best. If MyAI has data already, it is moved to the folder you choose. ' +
    'To continue, choose Next. For another folder, choose Browse.', False, 'MyAI-data');
  DataPage.Add('');
  DataPage.Values[0] := ExpandConstant('{param:data|' + OldData + '}');
end;

{ Checks the chosen folders. }
function NextButtonClick(Page: Integer): Boolean;
var
  Dir: String;
begin
  Result := True;
  if Page = wpSelectDir then
    Result := CanWrite(WizardDirValue);
  if Page = DataPage.ID then begin
    Dir := RemoveBackslashUnlessRoot(Trim(DataPage.Values[0]));
    { Use a folder of its own, as uninstalling may delete it. }
    if (CompareText(Dir, OldData) <> 0) and ((CompareText(Dir, RemoveBackslashUnlessRoot(WizardDirValue)) = 0) or (not IsEmpty(Dir) and not IsData(Dir))) then
      Dir := AddBackslash(Dir) + 'MyAI-data';
    DataPage.Values[0] := Dir;
    if (CompareText(Dir, OldData) <> 0) and not IsEmpty(Dir) and not IsEmpty(OldData) then begin
      SuppressibleMsgBox('There are files in this folder already:' + #13#10#13#10 + Dir + #13#10#13#10 + 'Choose an empty one.', mbError, MB_OK, IDOK);
      Result := False;
    end else
      Result := CanWrite(Dir);
  end;
end;

{ The summary before installing. }
function UpdateReadyMemo(Space, NewLine, UserInfo, DirInfo, TypeInfo, ComponentsInfo, GroupInfo, TasksInfo: String): String;
begin
  Result := DirInfo + NewLine + NewLine + 'Data folder:' + NewLine + Space + DataPage.Values[0];
  if (CompareText(DataPage.Values[0], OldData) <> 0) and not IsEmpty(OldData) then
    Result := Result + NewLine + Space + '(moved from ' + OldData + ')';
  if TasksInfo <> '' then
    Result := Result + NewLine + NewLine + TasksInfo;
end;

{ The program moved: delete the old one. Only files from Setup go. }
procedure RemoveOldProgram;
var
  Names: TArrayOfString;
  I: Integer;
  Dir: String;
begin
  Dir := AddBackslash(OldApp);
  Names := ['MyAI.exe', 'myai-terminal.exe', 'catalogue.json', 'LICENSE', 'NOTICE.md', 'runtime\msvcp140.dll', 'runtime\vcruntime140.dll',
    'runtime\vcruntime140_1.dll', 'data-folder.txt', 'unins000.exe', 'unins000.dat'];
  for I := 0 to GetArrayLength(Names) - 1 do
    DeleteFile(Dir + Names[I]);
  RemoveDir(Dir + 'runtime');
  RemoveDir(OldApp);
end;

{ After installing: moves the data, then removes the old program. }
procedure CurStepChanged(Step: TSetupStep);
var
  Code: Integer;
  Say, Why: String;
  Lines: TArrayOfString;
begin
  if Step <> ssPostInstall then
    Exit;
  Say := ExpandConstant('{tmp}\say.txt');
  if CompareText(DataPage.Values[0], OldData) <> 0 then
    WizardForm.StatusLabel.Caption := 'Moving the data of MyAI. With large models this takes a few minutes...';
  if not Exec(ExpandConstant('{app}\myai-terminal.exe'), 'data-folder --from "' + OldData + '" --to "' + DataPage.Values[0] + '" --say "' + Say + '"', '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := 1;
  if Code <> 0 then begin
    Why := '';
    if LoadStringsFromFile(Say, Lines) then
      if GetArrayLength(Lines) > 0 then
        Why := Lines[0];
    Log('Data folder: ' + Why);
    { The old folder is still whole, so keep using it. }
    if not FileExists(ExpandConstant('{app}\data-folder.txt')) then
      Exec(ExpandConstant('{app}\myai-terminal.exe'), 'data-folder --from "' + OldData + '" --to "' + OldData + '" --say "' + Say + '"', '', SW_HIDE, ewWaitUntilTerminated, Code);
    SuppressibleMsgBox('The data of MyAI could not be moved completely.' + #13#10#13#10 + Why + #13#10#13#10 + 'MyAI now uses: ' + DataOf(ExpandConstant('{app}')), mbError, MB_OK, IDOK);
  end;
  if (OldApp <> '') and (CompareText(RemoveBackslashUnlessRoot(OldApp), RemoveBackslashUnlessRoot(ExpandConstant('{app}'))) <> 0) then
    RemoveOldProgram;
end;

{ Did MyAI start this as an update (src/update.rs)? }
function Updating: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/UPDATE') = 0 then
      Result := True;
end;

{ Waits until MyAI has closed. It holds this name while it runs. }
function Closed(Asking: Boolean): Boolean;
var
  I: Integer;
begin
  if Asking then
    while CheckForMutexes('{#Running}') do
      if SuppressibleMsgBox('MyAI is open. Close it, then choose OK.', mbInformation, MB_OKCANCEL, IDCANCEL) = IDCANCEL then
        Break;
  if not Asking then
    for I := 1 to 60 do
      if CheckForMutexes('{#Running}') then
        Sleep(500);
  Result := not CheckForMutexes('{#Running}');
end;

{ Starts only once MyAI has closed. }
function InitializeSetup: Boolean;
begin
  Result := Closed(not Updating);
end;

{ The data folder, read before the program is gone. }
var
  Data: String;

{ The same for the uninstaller. }
function InitializeUninstall: Boolean;
begin
  Data := DataOf(ExpandConstant('{app}'));
  Result := Closed(True);
end;

{ Keeps the data unless the user says otherwise. Deletes only what MyAI made, as other files may be there. }
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Names: TArrayOfString;
  I: Integer;
begin
  if (Step = usPostUninstall) and DirExists(Data) then
    if SuppressibleMsgBox('MyAI is removed. Also delete its chats, settings, skills and the models in this folder?' + #13#10#13#10 +
      Data + #13#10#13#10 + 'This cannot be undone. Models and chats you keep in other folders stay in any case.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then begin
      Names := ['chats', 'engine', 'models', 'skills', 'window', 'update'];
      for I := 0 to GetArrayLength(Names) - 1 do
        DelTree(AddBackslash(Data) + Names[I], True, True, True);
      Names := ['settings.json', 'settings.tmp', 'memory.json', 'speeds.json', 'computer.json', '*.log'];
      for I := 0 to GetArrayLength(Names) - 1 do
        DelTree(AddBackslash(Data) + Names[I], False, True, False);
      RemoveDir(Data);
    end;
end;
