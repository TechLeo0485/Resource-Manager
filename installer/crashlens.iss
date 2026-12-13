; CrashLens installer (Inno Setup 6). Built by CI (.github/workflows/ci.yml,
; job "package"); see installer/README.md.
;
; Compile:  iscc /DAppVersion=0.1.0 /DSourceDir=<staging> installer\crashlens.iss
; <staging> holds crashlens.exe, crashlens-service.exe and the dashboard
; folder produced by windeployqt (crashlens-ui.exe plus Qt runtime).
;
; What it changes on the machine (nothing else):
;   - Program files in {autopf}\CrashLens.
;   - %ProgramData%\CrashLens: SYSTEM and Administrators full control,
;     interactive users read (the dashboard opens the database read-only).
;   - Only if the "service" task is selected: the "CrashLens" Windows
;     service (LocalSystem, automatic start, restart on failure).
;   - Start menu shortcuts (desktop shortcut optional).
; Uninstalling removes the service and the program files and keeps the
; collected data in %ProgramData%\CrashLens.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist\package"
#endif

#define ServiceName "CrashLens"

[Setup]
AppId={{6C1E5B0A-4F3D-4B8E-9A61-2E7D0C9F4A10}
AppName=CrashLens
AppVersion={#AppVersion}
AppPublisher=CrashLens
AppComments=Local Windows stability monitor. No network access.
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\CrashLens
DefaultGroupName=CrashLens
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\dist
OutputBaseFilename=CrashLens-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\crashlens-ui.exe
CloseApplications=yes

[Tasks]
Name: "service"; Description: "Run the CrashLens monitor in the background (Windows service, starts with Windows). Without it nothing is recorded."; GroupDescription: "Monitoring:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\CrashLens"; Filename: "{app}\crashlens-ui.exe"
Name: "{group}\Uninstall CrashLens"; Filename: "{uninstallexe}"
Name: "{autodesktop}\CrashLens"; Filename: "{app}\crashlens-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\crashlens-ui.exe"; Description: "Open the CrashLens dashboard"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\net.exe"; Parameters: "stop {#ServiceName}"; Flags: runhidden; RunOnceId: "StopService"
Filename: "{sys}\sc.exe"; Parameters: "delete {#ServiceName}"; Flags: runhidden; RunOnceId: "DeleteService"

[Code]
function DataDir(): String;
begin
  Result := ExpandConstant('{commonappdata}\CrashLens');
end;

function RunHidden(const FileName, Params: String): Integer;
var
  Code: Integer;
begin
  if not Exec(FileName, Params, '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := -1;
  Result := Code;
end;

function ServiceExists(): Boolean;
begin
  Result := RunHidden(ExpandConstant('{sys}\sc.exe'), 'query {#ServiceName}') = 0;
end;

{ An upgrade replaces crashlens-service.exe, so a running service is
  stopped first (net stop waits until it has stopped). }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if ServiceExists() then
    RunHidden(ExpandConstant('{sys}\net.exe'), 'stop {#ServiceName}');
end;

procedure SetupDataDir();
begin
  ForceDirectories(DataDir());
  { (OI)(CI) = files and subfolders; inheritance from ProgramData removed.
    S-1-5-18 SYSTEM, S-1-5-32-544 Administrators, S-1-5-4 interactive users. }
  if RunHidden(ExpandConstant('{sys}\icacls.exe'),
      '"' + DataDir() + '" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F *S-1-5-4:(OI)(CI)RX') <> 0 then
    MsgBox('Could not set permissions on ' + DataDir() + '.', mbError, MB_OK);
end;

procedure SetupService();
var
  Sc, Exe: String;
begin
  Sc := ExpandConstant('{sys}\sc.exe');
  Exe := ExpandConstant('{app}\crashlens-service.exe');
  { The same self-check as scripts\install-service.ps1: no service is
    registered if the binary cannot open its data directory. }
  if RunHidden(Exe, '--check --data-dir "' + DataDir() + '"') <> 0 then
  begin
    MsgBox('crashlens-service --check failed, so the background service was not set up.'
      + #13#10 + 'The dashboard is installed but will show no data.', mbError, MB_OK);
    exit;
  end;
  if not ServiceExists() then
  begin
    if RunHidden(Sc, 'create {#ServiceName} binPath= "\"' + Exe + '\" --service" start= auto DisplayName= "CrashLens stability monitor"') <> 0 then
    begin
      MsgBox('Could not register the CrashLens service.', mbError, MB_OK);
      exit;
    end;
    RunHidden(Sc, 'description {#ServiceName} "Records system health and Windows events locally to explain crashes and freezes. No network access."');
    { Restart after 60 s on the first two failures; reset the count daily. }
    RunHidden(Sc, 'failure {#ServiceName} reset= 86400 actions= restart/60000/restart/60000//');
  end;
  if RunHidden(ExpandConstant('{sys}\net.exe'), 'start {#ServiceName}') <> 0 then
    MsgBox('The CrashLens service is registered but did not start. Run "crashlens-service --console" from ' + ExpandConstant('{app}') + ' in an administrator prompt to see why.', mbError, MB_OK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    SetupDataDir();
    if WizardIsTaskSelected('service') then
      SetupService()
    else if ServiceExists() then
      { Upgrade without the task: the existing service was stopped for the
        file copy, so start it again. }
      RunHidden(ExpandConstant('{sys}\net.exe'), 'start {#ServiceName}');
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent() then
    MsgBox('CrashLens was removed. Collected data is kept in ' + DataDir()
      + '. Delete that folder yourself if you no longer need it.', mbInformation, MB_OK);
end;
