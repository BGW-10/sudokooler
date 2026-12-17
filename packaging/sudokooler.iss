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
begin
  RunHidden('schtasks.exe', '/Delete /TN sudokooler /F');
end;

function EscapeXml(const Value: String): String;
begin
  Result := Value;
  StringChangeEx(Result, '&', '&amp;', True);
  StringChangeEx(Result, '<', '&lt;', True);
  StringChangeEx(Result, '>', '&gt;', True);
  StringChangeEx(Result, '"', '&quot;', True);
  StringChangeEx(Result, '''', '&apos;', True);
end;

procedure RegisterStartupTask(const ExePath, WorkDir: String);
var
  XmlPath: String;
  Xml: String;
begin
  Xml :=
    '<?xml version="1.0" encoding="UTF-8"?>' + #13#10 +
    '<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">' + #13#10 +
    '  <Triggers>' + #13#10 +
    '    <LogonTrigger><Enabled>true</Enabled></LogonTrigger>' + #13#10 +
    '  </Triggers>' + #13#10 +
    '  <Principals>' + #13#10 +
    '    <Principal id="Author">' + #13#10 +
    '      <LogonType>InteractiveToken</LogonType>' + #13#10 +
    '      <RunLevel>HighestAvailable</RunLevel>' + #13#10 +
    '    </Principal>' + #13#10 +
    '  </Principals>' + #13#10 +
    '  <Settings>' + #13#10 +
    '    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>' + #13#10 +
    '    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>' + #13#10 +
    '    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>' + #13#10 +
    '    <AllowHardTerminate>true</AllowHardTerminate>' + #13#10 +
    '    <StartWhenAvailable>true</StartWhenAvailable>' + #13#10 +
    '    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>' + #13#10 +
    '    <AllowStartOnDemand>true</AllowStartOnDemand>' + #13#10 +
    '    <Enabled>true</Enabled>' + #13#10 +
    '    <Hidden>false</Hidden>' + #13#10 +
    '    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>' + #13#10 +
    '    <Priority>7</Priority>' + #13#10 +
    '  </Settings>' + #13#10 +
    '  <Actions Context="Author">' + #13#10 +
    '    <Exec>' + #13#10 +
    '      <Command>' + EscapeXml(ExePath) + '</Command>' + #13#10 +
    '      <WorkingDirectory>' + EscapeXml(WorkDir) + '</WorkingDirectory>' + #13#10 +
    '    </Exec>' + #13#10 +
    '  </Actions>' + #13#10 +
    '</Task>' + #13#10;

  XmlPath := ExpandConstant('{tmp}\sudokooler-task.xml');
  if SaveStringToFile(XmlPath, Xml, False) then
  begin
    RunHidden('schtasks.exe', '/Create /TN sudokooler /XML "' + XmlPath + '" /F');
    DeleteFile(XmlPath);
  end;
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
      RegisterStartupTask(ExpandConstant('{app}\sudokooler-tray.exe'), ExpandConstant('{app}'));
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
