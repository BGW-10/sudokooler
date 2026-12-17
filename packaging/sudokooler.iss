#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef StageDir
  #define StageDir "..\dist\sudokooler-windows-x86_64"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{7D5D8A7B-6F41-4A1E-B78E-1E3A64F2C901}}
AppName=sudokooler
AppVersion={#AppVersion}
AppPublisher=BGW-10
AppPublisherURL=https://github.com/BGW-10/sudokooler
AppSupportURL=https://github.com/BGW-10/sudokooler/issues
DefaultDirName={autopf}\sudokooler
DefaultGroupName=sudokooler
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
LicenseFile=..\LICENSE
SetupIconFile=..\assets\sudokooler.ico
UninstallDisplayIcon={app}\sudokooler.ico
UninstallDisplayName=sudokooler
OutputDir={#OutputDir}
OutputBaseFilename=sudokooler-setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "pawnio"; Description: "Install PawnIO kernel driver (recommended for CPU temperature & wattage)"; Check: NeedsPawnIoInstall
Name: "startup"; Description: "Start sudokooler automatically at Windows sign-in"

[Files]
Source: "{#StageDir}\sudokooler-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\sudokooler.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\sudokooler.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\pawnio\AMDFamily17.bin"; DestDir: "{app}\pawnio"; Flags: ignoreversion
Source: "{#StageDir}\pawnio\IntelMSR.bin"; DestDir: "{app}\pawnio"; Flags: ignoreversion
Source: "{#StageDir}\installer\PawnIO_setup.exe"; DestDir: "{app}\installer"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY_LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\sudokooler"; Filename: "{app}\sudokooler-tray.exe"; IconFilename: "{app}\sudokooler.ico"
Name: "{autoprograms}\Uninstall sudokooler"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\installer\PawnIO_setup.exe"; StatusMsg: "Installing PawnIO kernel driver..."; Tasks: pawnio; Flags: waituntilterminated
Filename: "{app}\sudokooler-tray.exe"; Parameters: "--replace"; Description: "Launch sudokooler in the system tray"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsPawnIoInstall(): Boolean;
begin
  Result := not (
    RegKeyExists(HKLM64, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO') or
    RegKeyExists(HKLM32, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO') or
    DirExists(ExpandConstant('{commonpf64}\PawnIO'))
  );
end;

procedure RunHidden(const Exe, Params: String);
var
  ResultCode: Integer;
begin
  Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure StopExistingSudokooler();
begin
  RunHidden('schtasks.exe', '/End /TN sudokooler');
  RunHidden('taskkill.exe', '/F /IM sudokooler-tray.exe');
  RunHidden('taskkill.exe', '/F /IM sudokooler.exe');
  Sleep(300);
end;

procedure DeleteStartupTask();
var
  TrayExe: String;
begin
  TrayExe := ExpandConstant('{app}\sudokooler-tray.exe');
  if FileExists(TrayExe) then
    RunHidden(TrayExe, '--uninstall-startup');
  RunHidden('schtasks.exe', '/Delete /TN sudokooler /F');
end;

procedure RegisterStartupTask();
begin
  RunHidden(ExpandConstant('{app}\sudokooler-tray.exe'), '--install-startup');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopExistingSudokooler();
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    DeleteStartupTask();
    if WizardIsTaskSelected('startup') then
      RegisterStartupTask();
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    StopExistingSudokooler();
    DeleteStartupTask();
  end;
end;
