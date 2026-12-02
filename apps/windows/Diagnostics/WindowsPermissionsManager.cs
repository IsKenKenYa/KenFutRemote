// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Native non-prompting Windows Firewall & Unattended Service readiness inspector + 1-click UAC setup
// (Windows counterpart to apps/macos/Sources/KenFutRemoteMac/Permissions/MacPermissionsManager.swift).

using System.Diagnostics;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using Microsoft.Win32;

namespace KenFutRemote.WinUI.Diagnostics;

public sealed record WindowsPermissionSnapshot(
    bool FirewallUdp52888Allowed,
    bool FirewallUdp52889Allowed,
    bool UnattendedServiceInstalled,
    bool IsProcessElevated)
{
    public bool AllLanFirewallRulesReady => FirewallUdp52888Allowed && FirewallUdp52889Allowed;

    public int MissingRequiredCount =>
        (FirewallUdp52888Allowed ? 0 : 1) +
        (FirewallUdp52889Allowed ? 0 : 1);
}

internal sealed class OnboardingPrefsDto
{
    public bool FirstRunPermissionPromptCompleted { get; set; }
}

public sealed class WindowsPermissionsManager
{
    private const string FirewallRulesRegPath =
        @"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
    private const string ScheduledTaskTreeRegPath =
        @"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tree\KenFutRemoteDaemon";

    private readonly string _prefsPath;

    public WindowsPermissionSnapshot Snapshot { get; private set; }
    public bool FirstRunPromptCompleted { get; private set; }

    public WindowsPermissionsManager(string? baseDirectoryOverride = null)
    {
        string dir = baseDirectoryOverride
            ?? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "KenFutRemote");
        _prefsPath = Path.Combine(dir, "onboarding-prefs.json");
        FirstRunPromptCompleted = LoadPromptCompleted();
        Snapshot = RefreshNoPrompt();
    }

    /// <summary>
    /// Fast (&lt;2ms), zero-UAC read-only probe of Windows Firewall rules and unattended service status.
    /// </summary>
    public WindowsPermissionSnapshot RefreshNoPrompt()
    {
        bool udp52888 = false;
        bool udp52889 = false;

        try
        {
            using var key = Registry.LocalMachine.OpenSubKey(FirewallRulesRegPath, writable: false);
            if (key is not null)
            {
                foreach (string name in key.GetValueNames())
                {
                    if (key.GetValue(name) is not string val) continue;
                    if (!val.Contains("Action=Allow", StringComparison.OrdinalIgnoreCase) ||
                        !val.Contains("Active=TRUE", StringComparison.OrdinalIgnoreCase) ||
                        !val.Contains("Dir=In", StringComparison.OrdinalIgnoreCase) ||
                        !val.Contains("Protocol=17", StringComparison.OrdinalIgnoreCase))
                    {
                        continue;
                    }

                    // Ensure rule applies to Private or Domain (or has no restrictive Public-only profile)
                    bool hasProfileTag = val.Contains("Profile=", StringComparison.OrdinalIgnoreCase);
                    bool allowsLan = !hasProfileTag
                        || val.Contains("Profile=Private", StringComparison.OrdinalIgnoreCase)
                        || val.Contains("Profile=Domain", StringComparison.OrdinalIgnoreCase);
                    if (!allowsLan) continue;

                    if (val.Contains("LPort=52888|", StringComparison.OrdinalIgnoreCase)) udp52888 = true;
                    if (val.Contains("LPort=52889|", StringComparison.OrdinalIgnoreCase)) udp52889 = true;
                    if (udp52888 && udp52889) break;
                }
            }
        }
        catch
        {
            // Keep conservative false if registry cannot be inspected
        }

        bool serviceInstalled = false;
        try
        {
            using var taskKey = Registry.LocalMachine.OpenSubKey(ScheduledTaskTreeRegPath, writable: false);
            serviceInstalled = taskKey is not null;
        }
        catch { }

        bool elevated = false;
        try
        {
            using var id = WindowsIdentity.GetCurrent();
            elevated = new WindowsPrincipal(id).IsInRole(WindowsBuiltInRole.Administrator);
        }
        catch { }

        Snapshot = new WindowsPermissionSnapshot(udp52888, udp52889, serviceInstalled, elevated);
        return Snapshot;
    }

    public void MarkFirstRunPromptCompleted()
    {
        FirstRunPromptCompleted = true;
        try
        {
            string? dir = Path.GetDirectoryName(_prefsPath);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            string tmp = _prefsPath + ".tmp";
            var dto = new OnboardingPrefsDto { FirstRunPermissionPromptCompleted = true };
            File.WriteAllText(tmp, JsonSerializer.Serialize(dto), new UTF8Encoding(false));
            File.Move(tmp, _prefsPath, overwrite: true);
        }
        catch { }
    }

    /// <summary>
    /// Triggers a single UAC-elevated PowerShell helper to allow UDP :52888 & :52889 on Private/Domain networks.
    /// </summary>
    public async Task<(bool Ok, string Message)> RequestLanFirewallAuthorizationAsync(CancellationToken ct = default)
    {
        string? scriptPath = LocateBundledScript("setup-windows-firewall.ps1");
        if (scriptPath is null)
        {
            return (false, "未找到 Scripts\\setup-windows-firewall.ps1 授权脚本。");
        }

        string winUiExe = Environment.ProcessPath ?? "";
        string kfrdExe = LanDirectClient.LocateKfrdBinary() ?? "";

        var psi = new ProcessStartInfo
        {
            FileName = "powershell.exe",
            Arguments = $"-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File \"{scriptPath}\" -WinUIExe \"{winUiExe}\" -KfrdExe \"{kfrdExe}\"",
            UseShellExecute = true,
            Verb = "runas",
        };

        try
        {
            using var proc = Process.Start(psi);
            if (proc is null)
            {
                return (false, "无法拉起 Windows UAC 权限授权窗口。");
            }

            using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeoutCts.CancelAfter(TimeSpan.FromSeconds(30));
            await proc.WaitForExitAsync(timeoutCts.Token);

            var updated = RefreshNoPrompt();
            if (proc.ExitCode == 0 && updated.AllLanFirewallRulesReady)
            {
                return (true, "已成功放行专用局域网 UDP 52888（验证）与 UDP 52889（媒体流）防火墙规则。");
            }
            return (false, $"防火墙配置脚本退出码 {proc.ExitCode}，请检查系统安全软件是否拦截了规则写入。");
        }
        catch (System.ComponentModel.Win32Exception ex) when (ex.NativeErrorCode == 1223)
        {
            return (false, "已取消 Windows UAC 授权。");
        }
        catch (Exception ex)
        {
            return (false, $"授权失败：{ex.Message}");
        }
    }

    public static string? LocateBundledScript(string fileName)
    {
        string bundled = Path.Combine(AppContext.BaseDirectory, "Scripts", fileName);
        if (File.Exists(bundled)) return bundled;

        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        for (int i = 0; i < 8 && dir is not null; i++)
        {
            string candidate = Path.Combine(dir.FullName, "scripts", fileName);
            if (File.Exists(candidate)) return candidate;
            dir = dir.Parent;
        }
        return null;
    }

    private bool LoadPromptCompleted()
    {
        try
        {
            if (!File.Exists(_prefsPath)) return false;
            var dto = JsonSerializer.Deserialize<OnboardingPrefsDto>(File.ReadAllText(_prefsPath, Encoding.UTF8));
            return dto?.FirstRunPermissionPromptCompleted ?? false;
        }
        catch
        {
            return false;
        }
    }
}
