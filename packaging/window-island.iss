#ifndef AppVersion
  #error AppVersion must be passed by build-installer.ps1
#endif

[Setup]
AppId=WindowIsland.Desktop.Install
AppName=Window Island
AppVersion={#AppVersion}
AppPublisher=Mintflavored
AppPublisherURL=https://github.com/Mintflavored/window-island
AppSupportURL=https://github.com/Mintflavored/window-island/issues
AppUpdatesURL=https://github.com/Mintflavored/window-island/releases/latest
DefaultDirName={localappdata}\WindowIsland
DefaultGroupName=Window Island
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
UninstallDisplayIcon={app}\window-island.exe
OutputBaseFilename=WindowIsland-Setup-{#AppVersion}-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=window-island.exe,uxplay.exe
RestartApplications=no
VersionInfoCompany=Mintflavored
VersionInfoDescription=Window Island Setup
VersionInfoProductName=Window Island
VersionInfoVersion={#AppVersion}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "fpsservice"; Description: "{cm:FpsService}"; GroupDescription: "{cm:AdditionalIcons}"; Check: OfferFpsService

[CustomMessages]
english.FpsService=Set up the Window Island FPS service
russian.FpsService=Установить службу FPS для Window Island
english.FpsServiceFailed=FPS service setup did not finish. You can retry from the Performance panel.
russian.FpsServiceFailed=Установка службы FPS не завершилась. Её можно повторить через панель «Нагрузка».

[Files]
Source: "{#AppExecutable}"; DestDir: "{app}"; DestName: "window-island.exe"; Flags: ignoreversion
Source: "{#Notices}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RuntimeDir}\msvcp140.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RuntimeDir}\vcruntime140.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RuntimeDir}\vcruntime140_1.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PresentMonExecutable}"; DestDir: "{app}\tools"; Flags: ignoreversion
Source: "{#FpsInstaller}"; DestDir: "{app}\tools"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AirPlayPayload}\*"; DestDir: "{app}\AirPlay"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\setup-airplay.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\setup-discord.ps1"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Window Island"; Filename: "{app}\window-island.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Window Island"; Filename: "{app}\window-island.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\window-island.exe"; Description: "{cm:LaunchProgram,Window Island}"; WorkingDir: "{app}"; Flags: postinstall nowait skipifsilent

[Code]
function OfferFpsService(): Boolean;
var
  Version: String;
begin
  Result := not WizardSilent and
    (not RegKeyExists(HKLM64, 'SYSTEM\CurrentControlSet\Services\WindowIslandFps') or
     not RegQueryStringValue(HKLM64, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\WindowIsland.FpsCollector_is1', 'DisplayVersion', Version) or
     (Version <> '1.1.0'));
end;

procedure ConfigureFpsService();
var
  ExitCode: Integer;
begin
  if not Exec(ExpandConstant('{app}\window-island.exe'), '--setup-fps-service',
    ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ExitCode) or (ExitCode <> 0) then
    MsgBox(CustomMessage('FpsServiceFailed'), mbInformation, MB_OK);
end;

function ConfigureAirPlayFirewall(const Operation: String): Boolean;
var
  Directory, Parameters: String;
  ExitCode: Integer;
begin
  Directory := ExpandConstant('{app}');
  StringChangeEx(Directory, '''', '''''', True);
  { Keep the elevated code in the installer rather than executing an installed script. }
  Parameters := '-NoLogo -NoProfile -NonInteractive -Command "' +
    '& ([ScriptBlock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String(' +
    '''{#AirPlayFirewallScript}'')))) ''' + Directory + ''' ''' + Operation + '''"';

  Result := False;
  if not ShellExec('runas', ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    Parameters, ExpandConstant('{sys}'), SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    Log('AirPlay firewall permission unavailable: ' + SysErrorMessage(ExitCode))
  else if ExitCode <> 0 then
    Log('AirPlay firewall configuration failed: ' + IntToStr(ExitCode))
  else
    Result := True;
end;

function AirPlayFirewallConfigured(): Boolean;
var
  Directory: String;
begin
  Result := RegQueryStringValue(HKCU, 'Software\WindowIsland\Installer', 'AirPlayFirewall', Directory) and
    (CompareText(Directory, ExpandConstant('{app}')) = 0);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and OfferFpsService() and WizardIsTaskSelected('fpsservice') then
    ConfigureFpsService();
  if (CurStep = ssPostInstall) and not WizardSilent and not AirPlayFirewallConfigured() then
    if ConfigureAirPlayFirewall('Add') then
      RegWriteStringValue(HKCU, 'Software\WindowIsland\Installer', 'AirPlayFirewall', ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Startup: String;
begin
  if (Step = usUninstall) and not UninstallSilent and AirPlayFirewallConfigured() then
    if ConfigureAirPlayFirewall('Remove') then
      RegDeleteValue(HKCU, 'Software\WindowIsland\Installer', 'AirPlayFirewall');
  if (Step = usPostUninstall) and
     RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Window Island', Startup) and
     (CompareText(Startup, '"' + ExpandConstant('{app}\window-island.exe') + '"') = 0) then
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Window Island');
end;
