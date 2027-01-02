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
MinVersion=10.0.17763
; For this user, without an administrator. Who wants it for all users can say so.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DefaultDirName={autopf}\sphyrna
DisableProgramGroupPage=yes
DisableDirPage=auto
ChangesEnvironment=yes
UninstallDisplayName=sphyrna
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
  Advice = 'sphyrna runs machines with the Windows Hypervisor Platform. To switch it on, run this as an administrator, and restart Windows:' + #13#10#13#10 +
    'dism /Online /Enable-Feature /FeatureName:HypervisorPlatform /All';
  OnlyText = $10000002; { RRF_RT_REG_SZ and RRF_NOEXPAND }
var
  Restart: Boolean;

function RegGetValue(Root: NativeInt; Key, Name: String; Flags: Cardinal; Kind, Data, Size: NativeInt): Integer;
  external 'RegGetValueW@advapi32.dll stdcall';

{ Without a person there is nobody who could agree to that. }
function NoPlatform: Boolean;
begin
  Result := not WizardSilent and not FileExists(ExpandConstant('{sys}\WinHvPlatform.dll'));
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
  if not RegQueryStringValue(PathRoot, PathKey, 'Path', Path) then Path := '';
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

procedure SwitchOnPlatform;
var
  Code: Integer;
begin
  if ShellExec('runas', ExpandConstant('{sys}\dism.exe'), '/Online /Enable-Feature /FeatureName:HypervisorPlatform /All /NoRestart', '', SW_SHOW, ewWaitUntilTerminated, Code)
    and ((Code = 0) or (Code = 3010)) then Restart := True
  else MsgBox('The Windows Hypervisor Platform was not switched on.' + #13#10#13#10 + Advice, mbInformation, MB_OK);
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
procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then RemoveFromPath(ExpandConstant('{app}'));
end;
