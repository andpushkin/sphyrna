; The installer for Windows, for Inno Setup 7. packaging/windows/build.sh says:
;   Version, such as 0.7.0; Arch: x86_64 or aarch64; Folder: where the program, LICENSE and README.md are
#if Arch == "aarch64"
  #define Computers "arm64"
#else
  ; Not x64compatible: on a computer with an arm64 processor Windows translates this program, and then it has no hypervisor.
  #define Computers "x64os"
#endif

[Setup]
; Never changes: by this Windows knows that it is the same program.
AppId={{6E0B6A52-6B0D-4C53-9C0B-5B1F2F0C7A11}
AppName=sphyrna
AppVersion={#Version}
AppVerName=sphyrna {#Version}
AppPublisher=Andrei Pushkin
AppPublisherURL=https://andpushkin.github.io/sphyrna/
AppSupportURL=https://github.com/andpushkin/sphyrna/issues
VersionInfoVersion={#Version}
OutputBaseFilename=sphyrna-{#Version}-windows-{#Arch}-setup
ArchitecturesAllowed={#Computers}
ArchitecturesInstallIn64BitMode={#Computers}
; 20H2: the first one that can give a machine its memory ahead of use.
MinVersion=10.0.19042
; For this user, without an administrator. Who wants it for all users can say so.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DefaultDirName={autopf}\sphyrna
DisableProgramGroupPage=yes
DisableDirPage=auto
ChangesEnvironment=yes
UninstallDisplayName=sphyrna
UninstallDisplayIcon={app}\sphyrna.exe
SetupIconFile=sphyrna.ico
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#Folder}\sphyrna.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Folder}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "{#Folder}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Tasks]
Name: "path"; Description: "Add sphyrna to the PATH, so that every terminal knows it"
Name: "platform"; Description: "Switch on the Windows Hypervisor Platform, which sphyrna needs (asks for an administrator, and for a restart)"; Check: NoPlatform

[Code]
const
  OwnKey = 'Software\sphyrna';
  Advice = 'sphyrna runs machines with the Windows Hypervisor Platform. To switch it on, run this as an administrator, and restart Windows:' + #13#10#13#10 +
    'dism /Online /Enable-Feature /FeatureName:HypervisorPlatform /All';
  OnlyText = $10000002; { RRF_RT_REG_SZ and RRF_NOEXPAND }
var
  Restart: Boolean;
  Platform: Integer;

function RegGetValue(Root: NativeInt; Key, Name: String; Flags: Cardinal; Kind, Data, Size: NativeInt): Integer;
  external 'RegGetValueW@advapi32.dll stdcall';

{ 1 is on, 2 is off, 3 is not there, as Windows says it, and 0 is no answer. Windows 11 has the library also where this is off, so that says nothing. }
function PlatformState: Integer;
var
  Locator, Service, Found, One: Variant;
begin
  Result := 0;
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Service := Locator.ConnectServer('.', 'root\CIMV2');
    Found := Service.ExecQuery('SELECT InstallState FROM Win32_OptionalFeature WHERE Name = ''HypervisorPlatform''');
    if Found.Count > 0 then begin
      One := Found.ItemIndex(0);
      Result := One.InstallState;
    end;
  except
    Log('No answer: ' + GetExceptionMessage);
  end;
end;
function InitializeSetup: Boolean;
begin
  Platform := PlatformState;
  Log('Windows Hypervisor Platform: state ' + IntToStr(Platform));
  Result := True;
end;
{ Without a person there is nobody who could agree to that. }
function NoPlatform: Boolean;
begin
  Result := not WizardSilent and (Platform <> 1) and ((Platform <> 0) or not FileExists(ExpandConstant('{sys}\WinHvPlatform.dll')));
end;

function PathRoot: Integer;
begin
  if IsAdminInstallMode then Result := HKEY_LOCAL_MACHINE else Result := HKEY_CURRENT_USER;
end;
function PathKey: String;
begin
  if IsAdminInstallMode then Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment' else Result := 'Environment';
end;
{ The value stays of the kind that it was. }
procedure WritePath(Value: String);
var
  Root: NativeInt;
  Ok: Boolean;
begin
  { HKEY_LOCAL_MACHINE and HKEY_CURRENT_USER, as Windows itself calls them. }
  if IsAdminInstallMode then Root := -2147483646 else Root := -2147483647;
  if Value = '' then
    Ok := RegDeleteValue(PathRoot, PathKey, 'Path')
  else if RegGetValue(Root, PathKey, 'Path', OnlyText, 0, 0, 0) = 0 then
    Ok := RegWriteStringValue(PathRoot, PathKey, 'Path', Value)
  else
    Ok := RegWriteExpandStringValue(PathRoot, PathKey, 'Path', Value);
  if not Ok then Log('The PATH cannot be written');
end;
{ Where the folder is in the PATH, or 0. }
function Find(Path, Folder: String): Integer;
begin
  Result := Pos(';' + Uppercase(Folder) + ';', ';' + Uppercase(Path) + ';');
end;
procedure AddToPath(Folder: String);
var
  Path: String;
begin
  if not RegQueryStringValue(PathRoot, PathKey, 'Path', Path) then begin
    { What cannot be read must not be replaced. }
    if RegValueExists(PathRoot, PathKey, 'Path') then begin Log('The PATH cannot be read, and stays as it is'); exit; end;
    Path := '';
  end;
  if Find(Path, Folder) > 0 then exit;
  { After a semicolon at the end comes another one: so RemoveFromPath finds out how it was. }
  if Path = '' then WritePath(Folder)
  else if Path[Length(Path)] = ';' then WritePath(Path + Folder + ';')
  else WritePath(Path + ';' + Folder);
end;
procedure RemoveFromPath(Folder: String);
var
  Path: String;
  At: Integer;
begin
  if not RegQueryStringValue(PathRoot, PathKey, 'Path', Path) then exit;
  At := Find(Path, Folder);
  if At = 0 then exit;
  { With the semicolon after it, or else the one before it. }
  if At + Length(Folder) <= Length(Path) then Delete(Path, At, Length(Folder) + 1)
  else if At > 1 then Delete(Path, At - 1, Length(Folder) + 1)
  else Path := '';
  WritePath(Path);
end;

{ Asks for an administrator, unless this one is. }
function Dism(What: String): Boolean;
var
  Code: Integer;
begin
  Result := ShellExec('runas', ExpandConstant('{sys}\dism.exe'), '/Online ' + What + ' /FeatureName:HypervisorPlatform /NoRestart', '', SW_SHOW, ewWaitUntilTerminated, Code)
    and ((Code = 0) or (Code = 3010));
  if Result then Restart := True;
  Log('dism ' + What + ': ' + IntToStr(Code));
end;
procedure SwitchOnPlatform;
begin
  if Dism('/Enable-Feature /All') then begin
    { For the uninstaller, which leaves alone what was on before. }
    if not RegWriteDWordValue(PathRoot, OwnKey, 'SwitchedOnPlatform', 1) then Log('The uninstaller will not know of this');
  end else MsgBox('The Windows Hypervisor Platform was not switched on.' + #13#10#13#10 + Advice, mbInformation, MB_OK);
end;
procedure CurStepChanged(Step: TSetupStep);
begin
  if Step <> ssPostInstall then exit;
  if WizardIsTaskSelected('path') then AddToPath(ExpandConstant('{app}')) else RemoveFromPath(ExpandConstant('{app}'));
  if WizardIsTaskSelected('platform') then SwitchOnPlatform;
end;
function NeedRestart: Boolean;
begin
  Result := Restart;
end;
procedure SwitchOffPlatform;
var
  Ours: Cardinal;
  Why: String;
begin
  if not RegQueryDWordValue(PathRoot, OwnKey, 'SwitchedOnPlatform', Ours) or (Ours <> 1) then exit;
  { Before Windows asks for an administrator, which says nothing about the reason. }
  if not UninstallSilent then begin
    Why := 'When sphyrna was installed, it switched on the Windows Hypervisor Platform. This is now switched off again, and Windows has to restart for that.';
    if not IsAdmin then Why := Why + #13#10#13#10 + 'Windows asks for an administrator next. If another program needs the platform too, answer No there: then it stays on.';
    MsgBox(Why, mbInformation, MB_OK);
  end;
  if UninstallSilent and not IsAdmin then Log('The Windows Hypervisor Platform stays on: nobody can agree to switch it off')
  else if not Dism('/Disable-Feature') and not UninstallSilent then
    MsgBox('The Windows Hypervisor Platform stays on. To switch it off, run this as an administrator, and restart Windows:' + #13#10#13#10 +
      'dism /Online /Disable-Feature /FeatureName:HypervisorPlatform', mbInformation, MB_OK);
  RegDeleteValue(PathRoot, OwnKey, 'SwitchedOnPlatform');
  RegDeleteKeyIfEmpty(PathRoot, OwnKey);
end;
procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step <> usUninstall then exit;
  RemoveFromPath(ExpandConstant('{app}'));
  SwitchOffPlatform;
end;
function UninstallNeedRestart: Boolean;
begin
  Result := Restart;
end;
