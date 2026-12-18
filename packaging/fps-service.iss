[Setup]
AppId=WindowIsland.FpsCollector
AppName=Window Island FPS
AppVersion=1.1.0
AppPublisher=Mintflavored
DefaultDirName={commonpf64}\Window Island FPS
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
OutputBaseFilename=WindowIsland-FPS-Setup
Compression=lzma2
UninstallDisplayIcon={app}\WindowIsland-FPS.exe

[Files]
Source: "{#Collector}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#NativeCapture}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PresentMonExecutable}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PresentMonLicense}"; DestDir: "{app}"; DestName: "PresentMon-LICENSE.txt"; Flags: ignoreversion

[Code]
function CollectorCommand(const Argument: String): Boolean;
var
  ExitCode: Integer;
begin
  Result := Exec(ExpandConstant('{app}\WindowIsland-FPS.exe'), Argument,
    ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ExitCode) and (ExitCode = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if CompareText(ExpandConstant('{app}'), ExpandConstant('{commonpf64}\Window Island FPS')) <> 0 then begin
    Result := 'Window Island FPS must be installed in its protected Program Files directory.';
    Exit;
  end;
  if RegKeyExists(HKLM64, 'SYSTEM\CurrentControlSet\Services\WindowIslandFps') and
    not CollectorCommand('--stop') then
    Result := 'Could not stop the existing Window Island FPS service.';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and not CollectorCommand('--register') then
    RaiseException('Could not start the Window Island FPS service.');
end;

function InitializeUninstall(): Boolean;
begin
  Result := CollectorCommand('--remove');
end;
