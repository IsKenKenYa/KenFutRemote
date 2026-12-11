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

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "快捷方式:"
Name: "installservice"; Description: "安装 KenFutRemote Session 0 系统服务（支持锁屏、登录界面与 UAC 远控）"; GroupDescription: "系统服务与网络:"
Name: "firewall"; Description: "添加 Windows 防火墙放行规则（提升 P2P 直连成功率）"; GroupDescription: "系统服务与网络:"
Name: "autostart"; Description: "开机自动启动 KenFutRemote"; GroupDescription: "系统服务与网络:"

[Files]
Source: "{#PublishDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\KenFutRemote"; Filename: "{app}\KenFutRemote.WinUI.exe"
Name: "{group}\卸载 KenFutRemote"; Filename: "{uninstallexe}"
Name: "{autodesktop}\KenFutRemote"; Filename: "{app}\KenFutRemote.WinUI.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "KenFutRemote"; ValueData: """{app}\KenFutRemote.WinUI.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""KenFutRemote Client"" dir=in action=allow program=""{app}\KenFutRemote.WinUI.exe"" enable=yes"; Flags: runhidden waituntilterminated; Tasks: firewall
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""KenFutRemote Service"" dir=in action=allow program=""{app}\kfr-service.exe"" enable=yes"; Flags: runhidden waituntilterminated; Tasks: firewall
Filename: "{app}\kfr-service.exe"; Parameters: "--install-service"; Flags: runhidden waituntilterminated; Tasks: installservice; Check: FileExists(ExpandConstant('{app}\kfr-service.exe'))
Filename: "{app}\KenFutRemote.WinUI.exe"; Description: "立即启动 KenFutRemote"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\kfr-service.exe"; Parameters: "--uninstall-service"; Flags: runhidden waituntilterminated; RunOnceId: "UninstallKfrService"; Check: FileExists(ExpandConstant('{app}\kfr-service.exe'))
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""KenFutRemote Client"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveClientFw"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""KenFutRemote Service"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveServiceFw"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  // 覆盖安装或升级前，自动停止 Session 0 服务并结束常驻托盘与后台进程，避免文件占用报错。
  Exec(ExpandConstant('{sys}\sc.exe'), 'stop KenFutRemote', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(600);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM KenFutRemote.WinUI.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM kfr-service.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(400);
  Result := '';
end;
