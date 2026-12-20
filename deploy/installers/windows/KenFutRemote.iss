; KenFutRemote Windows Installer Script (Inno Setup 6)
; License: AGPL-3.0-only
; Compiles with: iscc /DAppVersion=0.1.0 /DPublishDir=path\to\publish deploy\installers\windows\KenFutRemote.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef PublishDir
  #define PublishDir "..\..\..\apps\windows\bin\x64\Release\net10.0-windows10.0.22621.0\win-x64\publish"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\..\dist"
#endif

[Setup]
AppId={{8D6B9E12-4F5A-4E2F-9C3B-7A1E6D8C2B90}
AppName=KenFutRemote
AppVersion={#AppVersion}
AppVerName=KenFutRemote {#AppVersion}
AppPublisher=KenFutRemote
AppPublisherURL=https://github.com/IsKenKenYa/KenFutRemote
AppSupportURL=https://github.com/IsKenKenYa/KenFutRemote/issues
DefaultDirName={autopf}\KenFutRemote
DefaultGroupName=KenFutRemote
AllowNoIcons=yes
LicenseFile=..\..\..\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=KenFutRemote-{#AppVersion}-Windows-x64-Setup
SetupIconFile=..\..\..\apps\windows\Assets\app.ico
UninstallDisplayIcon={app}\KenFutRemote.WinUI.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
WizardResizable=yes
WizardImageFile=wizard-sidebar.bmp
WizardSmallImageFile=wizard-small.bmp
WizardImageStretch=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
CloseApplications=yes
RestartApplications=no
ShowLanguageDialog=no

[Languages]
#if FileExists(AddBackslash(CompilerPath) + "Languages\ChineseSimplified.isl")
Name: "zh_CN"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#else
Name: "zh_CN"; MessagesFile: "ChineseSimplified.isl"
#endif

[CustomMessages]
zh_CN.Shortcuts=快捷方式
zh_CN.ServicesAndNetwork=系统服务与网络
zh_CN.CreateDesktopIcon=创建桌面快捷方式
zh_CN.InstallService=安装 KenFutRemote 系统服务（支持远程控制锁屏、登录界面和权限提示）
zh_CN.ConfigureFirewall=添加 Windows 防火墙规则，允许设备直连
zh_CN.StartAutomatically=开机自动启动 KenFutRemote
zh_CN.LaunchApp=立即启动 KenFutRemote
zh_CN.FirewallError=无法更新 KenFutRemote 的防火墙规则。请检查 Windows 防火墙服务后重试。
zh_CN.EasyTierStopError=无法停止 KenFutRemote 随附的 EasyTier。请退出应用后重试。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:Shortcuts}"
Name: "installservice"; Description: "{cm:InstallService}"; GroupDescription: "{cm:ServicesAndNetwork}"
Name: "firewall"; Description: "{cm:ConfigureFirewall}"; GroupDescription: "{cm:ServicesAndNetwork}"
Name: "autostart"; Description: "{cm:StartAutomatically}"; GroupDescription: "{cm:ServicesAndNetwork}"

[Files]
Source: "{#PublishDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\KenFutRemote"; Filename: "{app}\KenFutRemote.WinUI.exe"
Name: "{group}\卸载 KenFutRemote"; Filename: "{uninstallexe}"
Name: "{autodesktop}\KenFutRemote"; Filename: "{app}\KenFutRemote.WinUI.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "KenFutRemote"; ValueData: """{app}\KenFutRemote.WinUI.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\kfr-service.exe"; Parameters: "--install-service"; Flags: runhidden waituntilterminated; Tasks: installservice; Check: FileExists(ExpandConstant('{app}\kfr-service.exe'))
Filename: "{app}\KenFutRemote.WinUI.exe"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\sc.exe"; Parameters: "stop KenFutRemote"; Flags: runhidden waituntilterminated; RunOnceId: "StopKfrService"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM KenFutRemote.WinUI.exe /T"; Flags: runhidden waituntilterminated; RunOnceId: "StopKfrClient"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM kfr-service.exe /T"; Flags: runhidden waituntilterminated; RunOnceId: "StopKfrServiceExe"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM easytier-core.exe /T"; Flags: runhidden waituntilterminated; RunOnceId: "StopEasyTier"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM sunshine.exe /T"; Flags: runhidden waituntilterminated; RunOnceId: "StopSunshine"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM apollo.exe /T"; Flags: runhidden waituntilterminated; RunOnceId: "StopApollo"
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -Command ""Start-Sleep -Milliseconds 800"""; Flags: runhidden waituntilterminated; RunOnceId: "WaitProcessExit"
Filename: "{app}\kfr-service.exe"; Parameters: "--uninstall-service"; Flags: runhidden waituntilterminated; RunOnceId: "UninstallKfrService"; Check: FileExists(ExpandConstant('{app}\kfr-service.exe'))
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""KenFutRemote Client"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveClientFw"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""KenFutRemote Service"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveServiceFw"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""KenFutRemote EasyTier"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveEasyTierFw"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""KenFutRemote Sunshine"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveSunshineFw"

[Code]
const
  TrayMenuCommand = $0111;
  TrayExitUiOnly = 1003;

procedure AddFirewallRule(const Name, Executable: String);
var
  ResultCode: Integer;
begin
  if not FileExists(Executable) then
    Exit;
  if not Exec(ExpandConstant('{sys}\netsh.exe'),
      'advfirewall firewall add rule name="' + Name +
      '" dir=in action=allow program="' + Executable + '" enable=yes',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    RaiseException(CustomMessage('FirewallError'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if (CurStep <> ssPostInstall) or not WizardIsTaskSelected('firewall') then
    Exit;
  if not Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
      '-NoProfile -NonInteractive -Command "$ErrorActionPreference = ''Stop''; ' +
      'Get-NetFirewallRule -PolicyStore PersistentStore | Where-Object { ' +
      '$_.DisplayName -like ''KenFutRemote*'' } | Remove-NetFirewallRule"',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    RaiseException(CustomMessage('FirewallError'));
  AddFirewallRule('KenFutRemote Client', ExpandConstant('{app}\KenFutRemote.WinUI.exe'));
  AddFirewallRule('KenFutRemote Service', ExpandConstant('{app}\kfr-service.exe'));
  AddFirewallRule('KenFutRemote EasyTier', ExpandConstant('{app}\sidecars\easytier-core.exe'));
  AddFirewallRule('KenFutRemote Sunshine', ExpandConstant('{app}\sidecars\apollo\sunshine.exe'));
end;

procedure StopProcessByImage(const ImageName: String);
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM ' + ImageName + ' /T',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure StopAllRunningProcesses();
var
  ResultCode: Integer;
  TrayWindow: HWND;
begin
  // 优先通过托盘消息让主界面优雅退出并清理通知区域图标。
  TrayWindow := FindWindowByWindowName('KenFutRemoteTray');
  if (TrayWindow <> 0) and PostMessage(TrayWindow, TrayMenuCommand, TrayExitUiOnly, 0) then
    Sleep(1500)
  else if Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM KenFutRemote.WinUI.exe',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0) then
    Sleep(1500);

  Exec(ExpandConstant('{sys}\sc.exe'), 'stop KenFutRemote', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(600);

  StopProcessByImage('KenFutRemote.WinUI.exe');
  StopProcessByImage('kfr-service.exe');
  StopProcessByImage('easytier-core.exe');
  StopProcessByImage('sunshine.exe');
  StopProcessByImage('apollo.exe');
  Sleep(800);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopAllRunningProcesses();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopAllRunningProcesses();
end;
