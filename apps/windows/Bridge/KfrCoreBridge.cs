// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Control-plane seam (UniFFI C# bindings) + minimal P/Invoke entry for kfr_stream.h.

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Bridge;

public enum DevicePlatform
{
    Windows,
    Macos,
    Linux,
    Ios,
    Android,
}

public enum SharePermission
{
    ViewOnly,
    Control,
    Admin,
}

public sealed record DeviceSummary(
    string DeviceId,
    string DisplayName,
    DevicePlatform Platform,
    bool IsOnline,
    string? OwnerUsername = null,
    SharePermission? Permission = null,
    uint? MaxRelayBitrateKbps = null);

/// <summary>
/// Control-plane contract to be backed by UniFFI-generated C# bindings from crates/kfr-core.
/// </summary>
public interface IKfrCoreClient
{
    Task<IReadOnlyList<DeviceSummary>> ListOwnedDevicesAsync(CancellationToken ct = default);
    Task<IReadOnlyList<DeviceSummary>> ListSharedDevicesAsync(CancellationToken ct = default);
}

/// <summary>
/// Minimal C ABI entry mirroring crates/kfr-core/native/include/kfr_stream.h.
/// </summary>
public static partial class KfrStreamNative
{
    public const uint AbiVersion = 1;

    [LibraryImport("kfr_core", EntryPoint = "kfr_exchange_client_interface")]
    public static partial IntPtr ExchangeClientInterface(uint abiVersion);
}
