// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Single unified Windows permission, firewall, and legacy-process cleanup manager.
// Fast (<2ms) read-only probes + 1-click UAC helper capturing real stdout/stderr & exit code.

using System.Diagnostics;
using System.Security.Principal;
using System.Text;
using Microsoft.Win32;

namespace KenFutRemote.WinUI.SystemSetup;

public sealed record WindowsSystemSnapshot(
    bool Firewall52888Allowed,
    bool Firewall52889Allowed,
    bool StaleKfrdRunning,
    bool StaleProgramDataExists,
    bool IsProcessElevated)
{
    public bool AllFirewallReady => Firewall52888Allowed && Firewall52889Allowed;
    // Only an actively running legacy kfrd.exe blocks UDP :52888; a stopped ProgramData dir does not block ports.
    public bool HasLegacyConflict => StaleKfrdRunning;
    public bool NeedsAttention => !AllFirewallReady || HasLegacyConflict;
}

public sealed record ElevatedActionResult(bool Ok, int ExitCode, string Summary, string Details);

public sealed class WindowsSystemSetupManager
{
    private const string FirewallRulesRegPath =
        @"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";

    public WindowsSystemSnapshot Snapshot { get; private set; }

    public WindowsSystemSetupManager()
    {
        Snapshot = RefreshFast();
    }

    /// <summary>
    /// Fast (&lt;2ms), zero-UAC, non-blocking inspection of firewall rules, stale `kfrd.exe`, and `ProgramData`.
    /// </summary>
    public WindowsSystemSnapshot RefreshFast()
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
                        continue;

                    bool hasProfile = val.Contains("Profile=", StringComparison.OrdinalIgnoreCase);
                    bool allowsLan = !hasProfile
                        || val.Contains("Profile=Private", StringComparison.OrdinalIgnoreCase)
                        || val.Contains("Profile=Domain", StringComparison.OrdinalIgnoreCase);
                    if (!allowsLan) continue;

                    if (val.Contains("LPort=52888|", StringComparison.OrdinalIgnoreCase)) udp52888 = true;
                    if (val.Contains("LPort=52889|", StringComparison.OrdinalIgnoreCase)) udp52889 = true;
                    if (udp52888 && udp52889) break;
                }
            }
        }
        catch { }

        bool staleKfrd = false;
        try { staleKfrd = Process.GetProcessesByName("kfrd").Length > 0; } catch { }

        bool staleProgData = false;
        try
        {
            string pd = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), "KenFutRemote");
            staleProgData = Directory.Exists(pd);
        }
        catch { }

        bool elevated = false;
        try
        {
            using var id = WindowsIdentity.GetCurrent();
            elevated = new WindowsPrincipal(id).IsInRole(WindowsBuiltInRole.Administrator);
        }
        catch { }

        Snapshot = new WindowsSystemSnapshot(udp52888, udp52889, staleKfrd, staleProgData, elevated);
        return Snapshot;
    }

    public Task<ElevatedActionResult> RunSetupFirewallAsync(CancellationToken ct = default) =>
        RunElevatedScriptAsync("SetupFirewall", ct);

    public Task<ElevatedActionResult> RunCleanupAndFirewallAsync(CancellationToken ct = default) =>
        RunElevatedScriptAsync("CleanupAndFirewall", ct);

    private async Task<ElevatedActionResult> RunElevatedScriptAsync(string action, CancellationToken ct)
    {
        string? scriptPath = LocateScript("windows-system-setup.ps1");
        if (scriptPath is null)
            return new ElevatedActionResult(false, -1, "未找到 Scripts\\windows-system-setup.ps1", "");

        string logFile = Path.Combine(Path.GetTempPath(), $"kfr-setup-{Guid.NewGuid():N}.log");
        string winUiExe = Environment.ProcessPath ?? "";
        var psi = new ProcessStartInfo
        {
            FileName = "powershell.exe",
            Arguments = $"-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File \"{scriptPath}\" -Action {action} -WinUIExe \"{winUiExe}\" -ResultLogPath \"{logFile}\"",
            UseShellExecute = true,
            Verb = "runas",
        };

        try
        {
            using var proc = Process.Start(psi);
            if (proc is null)
                return new ElevatedActionResult(false, -2, "无法启动 Windows UAC 提权窗口", "");

            using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeoutCts.CancelAfter(TimeSpan.FromSeconds(25));
            await proc.WaitForExitAsync(timeoutCts.Token);

            string details = "";
            if (File.Exists(logFile))
            {
                try { details = File.ReadAllText(logFile, Encoding.UTF8).Trim(); } catch { }
                try { File.Delete(logFile); } catch { }
            }

            var after = RefreshFast();
            bool ok = proc.ExitCode == 0 && after.AllFirewallReady && (action != "CleanupAndFirewall" || !after.HasLegacyConflict);
            string summary = ok
                ? "系统防火墙与后台环境已就绪"
                : $"提权脚本返回退出码 {proc.ExitCode}";
            return new ElevatedActionResult(ok, proc.ExitCode, summary, details);
        }
        catch (System.ComponentModel.Win32Exception ex) when (ex.NativeErrorCode == 1223)
        {
            return new ElevatedActionResult(false, 1223, "已取消 UAC 授权", "");
        }
        catch (Exception ex)
        {
            return new ElevatedActionResult(false, -3, $"执行失败：{ex.Message}", "");
        }
    }

    private static string? LocateScript(string fileName)
    {
        string bundled = Path.Combine(AppContext.BaseDirectory, "Scripts", fileName);
        if (File.Exists(bundled)) return bundled;
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        for (int i = 0; i < 8 && dir is not null; i++)
        {
            string cand = Path.Combine(dir.FullName, "scripts", fileName);
            if (File.Exists(cand)) return cand;
            dir = dir.Parent;
        }
        return null;
    }
}
