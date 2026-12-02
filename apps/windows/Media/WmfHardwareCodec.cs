// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Zero-SDK Media Foundation DXGI Device Manager (`IMFDXGIDeviceManager`) + `ID3D11Multithread`
// hardware codec bridge (Intel QSV / NVIDIA NVENC / AMD AMF) modeled on research/minirtc & Apollo.

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Media;

public sealed record WmfDxgiBridgeStatus(
    bool MultithreadProtected,
    bool DxgiDeviceManagerReady,
    uint ResetToken,
    string? ErrorMessage);

public static unsafe class WmfHardwareCodecBridge
{
    private static readonly Guid IID_ID3D11Multithread = new("9B7E4E00-342C-4106-A19F-4F2704F689F0");
    private const uint MF_VERSION = 0x00020070;

    [DllImport("mfplat.dll")]
    private static extern int MFStartup(uint version, uint dwFlags);

    [DllImport("mfplat.dll")]
    private static extern int MFShutdown();

    [DllImport("mfplat.dll")]
    private static extern int MFCreateDXGIDeviceManager(out uint resetToken, out IntPtr ppDeviceManager);

    /// <summary>
    /// Enables `ID3D11Multithread::SetMultithreadProtected(TRUE)` (mandatory for Intel Arc QSV
    /// derived contexts per Apollo display_vram.cpp) and verifies `IMFDXGIDeviceManager::ResetDevice`
    /// on the supplied `ID3D11Device` pointer.
    /// </summary>
    public static WmfDxgiBridgeStatus ProbeAndPrepareD3D11Device(IntPtr d3d11Device)
    {
        if (d3d11Device == IntPtr.Zero)
        {
            return new WmfDxgiBridgeStatus(false, false, 0, "null ID3D11Device");
        }

        bool mtOk = false;
        if (Marshal.QueryInterface(d3d11Device, in IID_ID3D11Multithread, out IntPtr mtPtr) == 0 && mtPtr != IntPtr.Zero)
        {
            try
            {
                // ID3D11Multithread: slot 5 = SetMultithreadProtected
                var vtbl = *(IntPtr**)mtPtr;
                var setMt = (delegate* unmanaged[Stdcall]<IntPtr, int, int>)vtbl[5];
                setMt(mtPtr, 1);
                mtOk = true;
            }
            finally
            {
                Marshal.Release(mtPtr);
            }
        }

        bool mfStarted = MFStartup(MF_VERSION, 0) >= 0;
        IntPtr devMgr = IntPtr.Zero;
        try
        {
            int hr = MFCreateDXGIDeviceManager(out uint resetToken, out devMgr);
            if (hr < 0 || devMgr == IntPtr.Zero)
            {
                return new WmfDxgiBridgeStatus(mtOk, false, 0, $"MFCreateDXGIDeviceManager failed: 0x{hr:X8}");
            }

            // IMFDXGIDeviceManager: slot 7 = ResetDevice(IUnknown *pUnkDevice, UINT resetToken)
            var mgrVtbl = *(IntPtr**)devMgr;
            var resetDevice = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, uint, int>)mgrVtbl[7];
            hr = resetDevice(devMgr, d3d11Device, resetToken);
            if (hr < 0)
            {
                return new WmfDxgiBridgeStatus(mtOk, false, resetToken, $"IMFDXGIDeviceManager::ResetDevice failed: 0x{hr:X8}");
            }

            return new WmfDxgiBridgeStatus(mtOk, true, resetToken, null);
        }
        finally
        {
            if (devMgr != IntPtr.Zero) Marshal.Release(devMgr);
            if (mfStarted) MFShutdown();
        }
    }
}
