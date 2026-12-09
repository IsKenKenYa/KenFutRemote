// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Connect / Pairing / Custom-Code dialog workflows for MainWindow (keeps MainWindow.xaml.cs <= 200 lines).

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;

namespace KenFutRemote.WinUI.Views;

internal static class MainWindowDialogs
{
    public static async Task ConnectDeviceAsync(
        XamlRoot xamlRoot,
        AppShellController ctrl,
        DeviceItem device,
        SharePermission permission,
        Action refreshAll,
        Action<DeviceItem, SharePermission> openStream)
    {
        if (device.SharePermission == SharePermission.ViewOnly) permission = SharePermission.ViewOnly;
        if (device.Id == AppShellController.LocalSelfId) { openStream(device, permission); return; }
        string endpoint = device.ObservedAddress ?? "";
        bool forceRelay = ctrl.State.Preferences.ForceRelay;
        // 强制走中转或账号同步设备尚无直连地址时，跳过局域网配对框，直接交由串流窗口调度中转取票。
        if (forceRelay || string.IsNullOrWhiteSpace(endpoint))
        {
            if (ctrl.AccountAuth.IsSignedIn)
            {
                bool hasServerIdentity = ctrl.ServerOwned.Any(d => string.Equals(d.Id, device.Id, StringComparison.Ordinal))
                    || ctrl.SharedDevices.Any(d => string.Equals(d.Id, device.Id, StringComparison.Ordinal));
                if (!hasServerIdentity)
                {
                    await UiFactory.ShowMessageAsync(
                        xamlRoot,
                        "无法使用中转",
                        "当前条目是本地局域网直连设备，未绑定账号设备 ID。请从已同步的「我的设备」或「共享设备」发起中转连接。",
                        AppStrings.T("action.ok"));
                    return;
                }
                openStream(device, permission);
                return;
            }
            await UiFactory.ShowMessageAsync(
                xamlRoot,
                "无法连接",
                forceRelay
                    ? "已开启「强制走中转调试」，请先在「设置 → 账户与网络」登录 kfr-server。"
                    : "该设备缺少直连地址且尚未登录 kfr-server，无法建立连接。",
                AppStrings.T("action.ok"));
            return;
        }

        bool isPaired = ctrl.State.SavedHosts.Any(h =>
            string.Equals(h.Endpoint, endpoint, StringComparison.OrdinalIgnoreCase) && h.Paired);

        DirectConnectResultDto res;
        if (isPaired)
        {
            // PublicKeyAuth: zero-code Ed25519 unattended reconnect!
            res = await ctrl.Store.DirectConnectAsync(endpoint, null, false, Environment.MachineName);
            if (res.Ok && !res.Accepted && res.NeedsPasscode)
            {
                string? code = await PromptCodeAsync(xamlRoot, device.DisplayName,
                    "首次配对或对端已撤销授权，请输入 6 位验证码（完成后自动记住免码秒连）。");
                if (code is null) return;
                res = await ctrl.Store.DirectConnectAsync(endpoint, code, true, Environment.MachineName);
            }
        }
        else
        {
            string? code = await PromptCodeAsync(xamlRoot, device.DisplayName,
                "输入对方屏幕上的 6 位验证码完成配对，以后免码秒连。");
            if (code is null) return;
            res = await ctrl.Store.DirectConnectAsync(endpoint, code, true, Environment.MachineName);
        }

        if (!res.Ok || !res.Accepted || string.IsNullOrEmpty(res.SessionId))
        {
            await UiFactory.ShowMessageAsync(xamlRoot, "连接失败", AppShellController.FormatConnectError(res), AppStrings.T("action.ok"));
            return;
        }

        await ctrl.RefreshStateAsync();
        refreshAll();
        openStream(AppShellController.ToStreamDevice(device.Id, device.DisplayName, res, device.SharePermission), permission);
    }

    public static async Task<string?> PromptCodeAsync(XamlRoot xamlRoot, string name, string subtitle)
    {
        string? code = await UiFactory.PromptPasscodeAsync(
            xamlRoot, AppStrings.F("stream.reauth_title", name), subtitle,
            AppStrings.T("stream.reauth_btn"), AppStrings.T("action.cancel"));
        if (code is null) return null;
        if (code.Length != 6 || !code.All(char.IsAsciiDigit))
        {
            await UiFactory.ShowMessageAsync(xamlRoot, "格式错误", "请输入恰好 6 位数字验证码。", AppStrings.T("action.ok"));
            return null;
        }
        return code;
    }

    public static async Task EditCustomCodeAsync(XamlRoot xamlRoot, AppShellController ctrl, Action refreshAll)
    {
        string? code = await PromptCodeAsync(xamlRoot, "自定义验证码", "设置 6 位数字自定义验证码（保存在 kfr-state.json）。");
        if (code is null) return;
        ctrl.State.Preferences.CustomAssistCode = code;
        if (await ctrl.SavePreferencesAsync(ctrl.State.Preferences)) refreshAll();
        else await UiFactory.ShowMessageAsync(xamlRoot, "保存验证码失败", "请检查状态目录权限后重试。");
    }
}
