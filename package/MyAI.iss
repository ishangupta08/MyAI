; The installer. package\build.ps1 gathers the files and runs this with Inno Setup.
; It installs for the current user only, so Windows does not ask for an administrator.

#ifndef Version
  #define Version "0.1.0"
#endif

[Setup]
AppId={{6E0B7C1E-3C52-4C0E-9B1D-7A4F5D1C8A26}
AppName=MyAI
AppVersion={#Version}
AppVerName=MyAI {#Version}
UninstallDisplayIcon={app}\MyAI.exe
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\MyAI
DisableProgramGroupPage=yes
DisableDirPage=yes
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
OutputBaseFilename=MyAI-Setup

[Tasks]
Name: "desktopicon"; Description: "Put MyAI on the desktop as well"

[Files]
Source: "files\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\MyAI"; Filename: "{app}\MyAI.exe"
Name: "{autodesktop}\MyAI"; Filename: "{app}\MyAI.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\MyAI.exe"; Description: "Start MyAI"; Flags: nowait postinstall skipifsilent
; After an update that MyAI started itself.
Filename: "{app}\MyAI.exe"; Flags: nowait; Check: Updating

[Code]
{ MyAI starts Setup with /UPDATE and then closes (src/update.rs). }
function Updating: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/UPDATE') = 0 then
      Result := True;
end;

{ MyAI.exe holds this name while it runs. Its files cannot be replaced until it has closed. }
function Closed(Asking: Boolean): Boolean;
var
  I: Integer;
begin
  if Asking then
    while CheckForMutexes('MyAI-is-running') do
      if SuppressibleMsgBox('MyAI is open. Close it, then choose OK.', mbInformation, MB_OKCANCEL, IDCANCEL) = IDCANCEL then
        Break;
  if not Asking then
    for I := 1 to 60 do
      if CheckForMutexes('MyAI-is-running') then
        Sleep(500);
  Result := not CheckForMutexes('MyAI-is-running');
end;

function InitializeSetup: Boolean;
begin
  Result := Closed(not Updating);
end;

function InitializeUninstall: Boolean;
begin
  Result := Closed(True);
end;

{ Chats and downloaded models are the user's, so they stay unless the user says otherwise. }
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Data: String;
begin
  Data := ExpandConstant('{localappdata}\MyAI');
  if (Step = usPostUninstall) and DirExists(Data) then
    if SuppressibleMsgBox('MyAI is removed. Also delete its chats, settings, skills and the models in this folder?' + #13#10#13#10 +
      Data + #13#10#13#10 + 'This cannot be undone. Models and chats you keep in other folders stay in any case.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
      DelTree(Data, True, True, True);
end;
