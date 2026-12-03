// SPDX-License-Identifier: AGPL-3.0-only
// Native Windows Media Foundation + D3D11VA zero-copy hardware H.264/HEVC encoder & decoder
// (Intel Arc QSV / NVIDIA NVENC / AMD AMF, zero vendor SDK dependencies).
// Absorbs battle-tested WMF MFT initialization patterns from research/minirtc and Apollo.

#ifdef _WIN32

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <codecapi.h>
#include <d3d10_1.h>
#include <d3d11.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mftransform.h>
#include <strmif.h>
#include <wmcodecdsp.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

static std::atomic<int> g_mf_refcount{0};
static std::mutex g_mf_mutex;

void EnsureMfStarted() {
    std::lock_guard<std::mutex> lock(g_mf_mutex);
    if (g_mf_refcount.fetch_add(1) == 0) {
        CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }
}

void ReleaseMfRef() {
    std::lock_guard<std::mutex> lock(g_mf_mutex);
    if (g_mf_refcount.fetch_sub(1) == 1) {
        MFShutdown();
    }
}

GUID CodecSubtype(uint8_t codec_code) {
    // 1 = H.264, 2 = HEVC, 3 = AV1
    if (codec_code == 2) return MFVideoFormat_HEVC;
    if (codec_code == 3) return MFVideoFormat_AV1;
    return MFVideoFormat_H264;
}

void EnableD3D11Multithread(ID3D11Device* device) {
    if (!device) return;
    ComPtr<ID3D11Multithread> mt4;
    if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(&mt4))) && mt4) {
        mt4->SetMultithreadProtected(TRUE);
        return;
    }
    ComPtr<ID3D10Multithread> mt10;
    if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(&mt10))) && mt10) {
        mt10->SetMultithreadProtected(TRUE);
    }
}

HRESULT SetCodecUint(ICodecAPI* api, const GUID& key, ULONG val) {
    VARIANT v{};
    v.vt = VT_UI4;
    v.ulVal = val;
    return api->SetValue(&key, &v);
}

HRESULT SetCodecBool(ICodecAPI* api, const GUID& key, bool val) {
    VARIANT v{};
    v.vt = VT_BOOL;
    v.boolVal = val ? VARIANT_TRUE : VARIANT_FALSE;
    return api->SetValue(&key, &v);
}

// GPU color converter (BGRA8 <-> NV12) via ID3D11VideoProcessor (zero CPU copy on Intel Arc / NV / AMD).
struct D3D11ColorConverter {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<ID3D11VideoDevice> video_device;
    ComPtr<ID3D11VideoContext> video_context;
    ComPtr<ID3D11VideoProcessorEnumerator> vp_enum;
    ComPtr<ID3D11VideoProcessor> vp;
    UINT in_w = 0, in_h = 0, out_w = 0, out_h = 0;

    HRESULT Init(ID3D11Device* dev, UINT iw, UINT ih, UINT ow, UINT oh) {
        if (vp && in_w == iw && in_h == ih && out_w == ow && out_h == oh) {
            return S_OK;
        }
        vp.Reset();
        vp_enum.Reset();
        device = dev;
        device->GetImmediateContext(&context);
        HRESULT hr = device.As(&video_device);
        if (FAILED(hr)) return hr;
        hr = context.As(&video_context);
        if (FAILED(hr)) return hr;

        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc{};
        desc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputWidth = iw;
        desc.InputHeight = ih;
        desc.OutputWidth = ow;
        desc.OutputHeight = oh;
        desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;

        hr = video_device->CreateVideoProcessorEnumerator(&desc, &vp_enum);
        if (FAILED(hr)) return hr;
        hr = video_device->CreateVideoProcessor(vp_enum.Get(), 0, &vp);
        if (FAILED(hr)) return hr;

        in_w = iw;
        in_h = ih;
        out_w = ow;
        out_h = oh;
        return S_OK;
    }

    HRESULT Blit(ID3D11Device* dev, ID3D11Texture2D* src, UINT src_subresource, ID3D11Texture2D* dst,
                 UINT src_w, UINT src_h, UINT dst_w, UINT dst_h,
                 ID3D11VideoProcessorOutputView* cached_out_view = nullptr) {
        HRESULT hr = Init(dev, src_w, src_h, dst_w, dst_h);
        if (FAILED(hr)) return hr;

        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC in_desc{};
        in_desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        in_desc.Texture2D.MipSlice = 0;
        in_desc.Texture2D.ArraySlice = src_subresource;
        ComPtr<ID3D11VideoProcessorInputView> in_view;
        hr = video_device->CreateVideoProcessorInputView(src, vp_enum.Get(), &in_desc, &in_view);
        if (FAILED(hr)) return hr;

        ComPtr<ID3D11VideoProcessorOutputView> owned_out_view;
        ID3D11VideoProcessorOutputView* out_view_ptr = cached_out_view;
        if (!out_view_ptr) {
            D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out_desc{};
            out_desc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            out_desc.Texture2D.MipSlice = 0;
            hr = video_device->CreateVideoProcessorOutputView(dst, vp_enum.Get(), &out_desc, &owned_out_view);
            if (FAILED(hr)) return hr;
            out_view_ptr = owned_out_view.Get();
        }

        RECT src_rc{0, 0, static_cast<LONG>(src_w), static_cast<LONG>(src_h)};
        RECT dst_rc{0, 0, static_cast<LONG>(dst_w), static_cast<LONG>(dst_h)};
        video_context->VideoProcessorSetStreamSourceRect(vp.Get(), 0, TRUE, &src_rc);
        video_context->VideoProcessorSetStreamDestRect(vp.Get(), 0, TRUE, &dst_rc);
        video_context->VideoProcessorSetOutputTargetRect(vp.Get(), TRUE, &dst_rc);

        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.pInputSurface = in_view.Get();
        return video_context->VideoProcessorBlt(vp.Get(), out_view_ptr, 0, 1, &stream);
    }
};

static bool IsAnnexBKeyframe(const uint8_t* data, size_t len, uint8_t codec) {
    if (!data || len < 5) return false;
    for (size_t i = 0; i + 4 < len; ++i) {
        size_t sc = 0;
        if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) sc = 3;
        else if (i + 5 < len && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1) sc = 4;
        if (sc == 0) continue;
        uint8_t b = data[i + sc];
        if (codec == 1) {
            uint8_t nalu = b & 0x1F;
            if (nalu == 5) return true; // H.264 IDR
        } else if (codec == 2) {
            uint8_t nalu = (b >> 1) & 0x3F;
            if (nalu >= 16 && nalu <= 21) return true; // HEVC IRAP (BLA/IDR/CRA)
        }
        i += sc;
    }
    return false;
}

// 按「输入像素格式 + 输出编码格式」查询是否存在硬件编码器 MFT。
// 注册表里没有登记这对格式，就说明驱动没有宣告该能力，此时一律按不支持处理，绝不猜测。
static bool HasHardwareEncoder(const GUID& in_subtype, const GUID& out_subtype) {
    MFT_REGISTER_TYPE_INFO in_info{MFMediaType_Video, in_subtype};
    MFT_REGISTER_TYPE_INFO out_info{MFMediaType_Video, out_subtype};
    IMFActivate** acts = nullptr;
    UINT32 count = 0;
    HRESULT hr = MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER,
                           MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                           &in_info, &out_info, &acts, &count);
    bool found = SUCCEEDED(hr) && count > 0;
    if (acts) {
        for (UINT32 i = 0; i < count; ++i) {
            acts[i]->Release();
        }
        CoTaskMemFree(acts);
    }
    return found;
}

}  // namespace

struct KfrWinEncoder {
    static constexpr size_t kNv12RingSize = 4;

    uint8_t codec = 1;
    uint32_t width = 0;
    uint32_t height = 0;
    uint16_t fps = 60;
    uint32_t bitrate_kbps = 20000;
    bool is_async = false;
    bool use_d3d_input = false;
    DWORD in_id = 0;
    DWORD out_id = 0;
    uint64_t frame_index = 0;
    int pending_need_input = 0;
    size_t ring_index = 0;
    // 中文诊断：低延迟设置结果，或 ICodecAPI 缺失的原因。由 kfr_win_enc_diagnostic 借出给界面。
    std::string diagnostic;

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IMFDXGIDeviceManager> dxgi_mgr;
    ComPtr<IMFTransform> mft;
    ComPtr<IMFMediaEventGenerator> events;
    ComPtr<ICodecAPI> codec_api;
    ComPtr<ID3D11Texture2D> nv12_ring[kNv12RingSize];
    ComPtr<ID3D11VideoProcessorOutputView> nv12_out_views[kNv12RingSize];
    D3D11ColorConverter converter;
    std::mutex mu;
};

// 硬件编码器能力探测结果，字段顺序与 C# `KfrStreamNative.WinEncoderCaps` 逐字节一致。
struct KfrWinEncoderCaps {
    uint8_t h264;
    uint8_t hevc;
    uint8_t av1;
    uint8_t hevc_main10;
    uint8_t av1_ten_bit;
    uint8_t chroma_444;
    // 端到端是否真的能按 4:4:4 / 10-bit 编码：本文件的 kfr_win_enc_create 只接受 NV12 8-bit 输入，
    // 暂不支持 AYUV / P010，所以即使驱动宣告了这些格式，这里也必须报 0，避免主机承诺发不出的画面。
    uint8_t high_fidelity_encode_path;
    uint8_t reserved1;
};

struct KfrWinDecoder {
    uint8_t codec = 1;
    uint32_t width = 0;
    uint32_t height = 0;
    bool streaming_started = false;
    bool uses_d3d11 = false;

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IMFDXGIDeviceManager> dxgi_mgr;
    ComPtr<IMFTransform> mft;
    ComPtr<ID3D11Texture2D> cpu_nv12_tex;
    D3D11ColorConverter converter;
    std::mutex mu;
};

static HRESULT ConfigureDecoderOutput(KfrWinDecoder* dec) {
    for (DWORD i = 0;; ++i) {
        ComPtr<IMFMediaType> out_type;
        HRESULT hr = dec->mft->GetOutputAvailableType(0, i, &out_type);
        if (FAILED(hr)) return hr;
        GUID sub{};
        if (FAILED(out_type->GetGUID(MF_MT_SUBTYPE, &sub)) || sub != MFVideoFormat_NV12) {
            continue;
        }
        hr = dec->mft->SetOutputType(0, out_type.Get(), 0);
        if (FAILED(hr)) continue;
        UINT32 w = 0, h = 0;
        if (SUCCEEDED(MFGetAttributeSize(out_type.Get(), MF_MT_FRAME_SIZE, &w, &h)) && w > 0 && h > 0) {
            dec->width = w;
            dec->height = h;
        }
        return S_OK;
    }
}

static bool DrainEncoderOutput(
    KfrWinEncoder* enc,
    uint8_t* out_buf,
    uint32_t out_cap,
    uint32_t* out_len,
    uint8_t* out_is_idr) {
    MFT_OUTPUT_STREAM_INFO info{};
    if (FAILED(enc->mft->GetOutputStreamInfo(enc->out_id, &info))) return false;
    const bool mft_provides =
        (info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0;

    MFT_OUTPUT_DATA_BUFFER out_data{};
    out_data.dwStreamID = enc->out_id;
    ComPtr<IMFSample> alloc_sample;
    if (!mft_provides) {
        if (FAILED(MFCreateSample(&alloc_sample))) return false;
        ComPtr<IMFMediaBuffer> buf;
        DWORD sz = info.cbSize > 0 ? info.cbSize : (enc->width * enc->height * 2);
        if (FAILED(MFCreateMemoryBuffer(sz, &buf))) return false;
        alloc_sample->AddBuffer(buf.Get());
        out_data.pSample = alloc_sample.Get();
    }

    DWORD status = 0;
    HRESULT hr = enc->mft->ProcessOutput(0, 1, &out_data, &status);
    if (out_data.pEvents) out_data.pEvents->Release();
    if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
        ComPtr<IMFMediaType> cur;
        if (SUCCEEDED(enc->mft->GetOutputAvailableType(enc->out_id, 0, &cur))) {
            enc->mft->SetOutputType(enc->out_id, cur.Get(), 0);
        }
        if (mft_provides && out_data.pSample) out_data.pSample->Release();
        return false;
    }
    if (FAILED(hr) || !out_data.pSample) {
        if (mft_provides && out_data.pSample) out_data.pSample->Release();
        return false;
    }

    ComPtr<IMFMediaBuffer> contiguous;
    bool got = false;
    if (SUCCEEDED(out_data.pSample->ConvertToContiguousBuffer(&contiguous)) && contiguous) {
        BYTE* ptr = nullptr;
        DWORD cur_len = 0;
        if (SUCCEEDED(contiguous->Lock(&ptr, nullptr, &cur_len)) && ptr && cur_len > 0) {
            if (cur_len <= out_cap) {
                std::memcpy(out_buf, ptr, cur_len);
                *out_len = cur_len;
                UINT32 clean_pt = MFGetAttributeUINT32(out_data.pSample, MFSampleExtension_CleanPoint, 0);
                *out_is_idr = (clean_pt != 0 || IsAnnexBKeyframe(ptr, cur_len, enc->codec)) ? 1 : 0;
                got = true;
            }
            contiguous->Unlock();
        }
    }
    if (mft_provides && out_data.pSample) out_data.pSample->Release();
    return got;
}

extern "C" {

__declspec(dllexport) int32_t kfr_win_codec_probe_decoder(uint8_t codec) {
    EnsureMfStarted();
    int32_t supported = 0;
    if (codec == 1) {
        ComPtr<IMFTransform> t;
        if (SUCCEEDED(CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&t)))) {
            supported = 1;
        }
    } else {
        MFT_REGISTER_TYPE_INFO in_t{MFMediaType_Video, CodecSubtype(codec)};
        MFT_REGISTER_TYPE_INFO out_t{MFMediaType_Video, MFVideoFormat_NV12};
        IMFActivate** acts = nullptr;
        UINT32 count = 0;
        if (SUCCEEDED(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER,
                                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                                &in_t, &out_t, &acts, &count))) {
            supported = count > 0 ? 1 : 0;
            for (UINT32 i = 0; i < count; ++i) acts[i]->Release();
            CoTaskMemFree(acts);
        }
    }
    ReleaseMfRef();
    return supported;
}

// 探测本机硬件编码器真实具备的编码能力，供 Windows 外壳拼 codecs_mask。
// 只有驱动在 Media Foundation 里登记了对应「输入像素格式 + 输出编码格式」才置位，
// 探不到的位一律保持 0，让主机协商回 4:2:0 SDR 而不是凭空宣告高保真能力。
// 返回 0 表示探测完成；out_caps 为空指针时返回 -1。
__declspec(dllexport) int32_t kfr_win_codec_probe_encoder_caps(KfrWinEncoderCaps* out_caps) {
    if (!out_caps) return -1;
    std::memset(out_caps, 0, sizeof(*out_caps));

    EnsureMfStarted();
    // NV12 输入是这台机器能否提供该编码器的基础能力。
    out_caps->h264 = HasHardwareEncoder(MFVideoFormat_NV12, MFVideoFormat_H264) ? 1 : 0;
    out_caps->hevc = HasHardwareEncoder(MFVideoFormat_NV12, MFVideoFormat_HEVC) ? 1 : 0;
    out_caps->av1 = HasHardwareEncoder(MFVideoFormat_NV12, MFVideoFormat_AV1) ? 1 : 0;
    // Main10 / 10-bit 需要 P010（10-bit 4:2:0）输入格式，驱动没登记就按不支持处理。
    out_caps->hevc_main10 = HasHardwareEncoder(MFVideoFormat_P010, MFVideoFormat_HEVC) ? 1 : 0;
    out_caps->av1_ten_bit = HasHardwareEncoder(MFVideoFormat_P010, MFVideoFormat_AV1) ? 1 : 0;
    // 4:4:4 需要编码器登记 AYUV（4:4:4 打包 8-bit）输入。
    out_caps->chroma_444 = (HasHardwareEncoder(MFVideoFormat_AYUV, MFVideoFormat_H264) ||
                            HasHardwareEncoder(MFVideoFormat_AYUV, MFVideoFormat_HEVC) ||
                            HasHardwareEncoder(MFVideoFormat_AYUV, MFVideoFormat_AV1))
                               ? 1
                               : 0;
    // kfr_win_enc_create 只把 BGRA 转成 NV12（8-bit 4:2:0）再喂给编码器，没有 AYUV / P010 输入路径，
    // 因此端到端高保真编码能力恒为 0；扩展编码封装后在这里返回 1，外壳才会下发 4:4:4 / HDR10 能力位。
    out_caps->high_fidelity_encode_path = 0;
    ReleaseMfRef();
    return 0;
}

// 借出编码器自己的诊断文本（UTF-8），生命周期到 kfr_win_enc_destroy 为止，调用方不得释放。
__declspec(dllexport) const char* kfr_win_enc_diagnostic(KfrWinEncoder* enc) {
    if (!enc) return "";
    return enc->diagnostic.c_str();
}

__declspec(dllexport) KfrWinEncoder* kfr_win_enc_create(
    void* d3d11_device_ptr,
    uint8_t codec,
    uint32_t width,
    uint32_t height,
    uint16_t fps,
    uint32_t bitrate_kbps) {
    if (!d3d11_device_ptr || width < 64 || height < 64) return nullptr;
    // Align to even dimensions required by NV12 hardware encoders.
    width &= ~1u;
    height &= ~1u;
    if (fps < 15) fps = 60;
    if (bitrate_kbps < 500) bitrate_kbps = 8000;

    EnsureMfStarted();
    auto* enc = new KfrWinEncoder();
    enc->codec = codec;
    enc->width = width;
    enc->height = height;
    enc->fps = fps;
    enc->bitrate_kbps = bitrate_kbps;
    enc->device = reinterpret_cast<ID3D11Device*>(d3d11_device_ptr);
    enc->device->GetImmediateContext(&enc->context);
    EnableD3D11Multithread(enc->device.Get());

    UINT reset_token = 0;
    HRESULT hr = MFCreateDXGIDeviceManager(&reset_token, &enc->dxgi_mgr);
    if (SUCCEEDED(hr)) hr = enc->dxgi_mgr->ResetDevice(enc->device.Get(), reset_token);
    if (FAILED(hr)) {
        delete enc;
        ReleaseMfRef();
        return nullptr;
    }

    MFT_REGISTER_TYPE_INFO in_info{MFMediaType_Video, MFVideoFormat_NV12};
    MFT_REGISTER_TYPE_INFO out_info{MFMediaType_Video, CodecSubtype(codec)};
    IMFActivate** acts = nullptr;
    UINT32 count = 0;
    hr = MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER,
                   MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                   &in_info, &out_info, &acts, &count);
    if (FAILED(hr) || count == 0) {
        if (acts) CoTaskMemFree(acts);
        delete enc;
        ReleaseMfRef();
        return nullptr;
    }

    bool configured = false;
    for (UINT32 i = 0; i < count && !configured; ++i) {
        ComPtr<IMFTransform> mft;
        if (FAILED(acts[i]->ActivateObject(IID_PPV_ARGS(&mft)))) continue;

        ComPtr<IMFAttributes> attrs;
        if (FAILED(mft->GetAttributes(&attrs))) continue;

        bool is_async = MFGetAttributeUINT32(attrs.Get(), MF_TRANSFORM_ASYNC, FALSE) != 0;
        if (is_async) {
            if (FAILED(attrs->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK, TRUE))) continue;
        }

        bool d3d_aware = MFGetAttributeUINT32(attrs.Get(), MF_SA_D3D11_AWARE, FALSE) != 0;
        if (d3d_aware) {
            if (FAILED(mft->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER,
                                           reinterpret_cast<ULONG_PTR>(enc->dxgi_mgr.Get())))) {
                d3d_aware = false;
            }
        }
        if (!d3d_aware) continue; // Enforce zero-copy GPU input path.

        DWORD in_id = 0, out_id = 0;
        if (FAILED(mft->GetStreamIDs(1, &in_id, 1, &out_id))) {
            in_id = 0;
            out_id = 0;
        }

        ComPtr<ICodecAPI> api;
        if (SUCCEEDED(mft.As(&api)) && api) {
            const ULONG bitrate_bps = bitrate_kbps * 1000u;
            // 单帧 VBV 缓冲：目标码率 ÷ 帧率 = 一帧的字节预算，并夹在 [一帧, 两帧] 之间。
            // 缓冲过大码控动作滞后、缓冲过小会持续欠码，单帧是低延迟场景的稳定取值。
            const uint64_t one_frame_bytes =
                std::max<uint64_t>(1, static_cast<uint64_t>(bitrate_bps) / (8ULL * std::max<uint16_t>(1, fps)));
            const uint64_t two_frames_bytes = one_frame_bytes * 2;
            const uint64_t vbv_bytes = std::clamp<uint64_t>(one_frame_bytes, one_frame_bytes, two_frames_bytes);

            struct CodecApiSetting {
                const GUID* key;
                bool is_bool;
                bool bool_value;
                ULONG uint_value;
                const char* label;
            };
            const CodecApiSetting settings[] = {
                {&CODECAPI_AVLowLatencyMode, true, true, 0, "低延迟模式"},
                {&CODECAPI_AVEncCommonRealTime, true, true, 0, "实时编码模式"},
                {&CODECAPI_AVEncCommonRateControlMode, false, false,
                 static_cast<ULONG>(eAVEncCommonRateControlMode_CBR), "CBR 码率控制"},
                {&CODECAPI_AVEncCommonMeanBitRate, false, false, bitrate_bps, "平均码率"},
                {&CODECAPI_AVEncCommonBufferSize, false, false,
                 static_cast<ULONG>(std::min<uint64_t>(vbv_bytes, 0xFFFFFFFFULL)), "单帧 VBV 缓冲"},
                {&CODECAPI_AVEncCommonQualityVsSpeed, false, false, 15, "质量/速度档"},
                {&CODECAPI_AVEncMPVDefaultBPictureCount, false, false, 0, "关闭 B 帧"},
                {&CODECAPI_AVEncMPVGOPSize, false, false, static_cast<ULONG>(fps) * 2, "GOP 长度"},
            };
            std::string rejected;
            for (const CodecApiSetting& setting : settings) {
                HRESULT set_hr = setting.is_bool ? SetCodecBool(api.Get(), *setting.key, setting.bool_value)
                                                 : SetCodecUint(api.Get(), *setting.key, setting.uint_value);
                if (FAILED(set_hr)) {
                    if (!rejected.empty()) rejected += "、";
                    rejected += setting.label;
                }
            }
            if (rejected.empty()) {
                enc->diagnostic = "已启用低延迟 + 实时 CBR 码控，单帧 VBV 缓冲 " + std::to_string(vbv_bytes) + " 字节";
            } else {
                enc->diagnostic = "编码器拒绝了部分低延迟设置：" + rejected + "（其余设置已生效，零拷贝 D3D11 编码路径不变）";
            }
        } else {
            // 部分第三方 MFT 不实现 ICodecAPI；此时不能整体失败，但必须留下可读诊断而不是静默降级。
            enc->diagnostic =
                "编码器 MFT 未提供 ICodecAPI：低延迟模式、实时模式与单帧 VBV 缓冲都未能设置（零拷贝 D3D11 编码路径照常工作）";
        }

        ComPtr<IMFMediaType> out_type;
        MFCreateMediaType(&out_type);
        out_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
        out_type->SetGUID(MF_MT_SUBTYPE, CodecSubtype(codec));
        out_type->SetUINT32(MF_MT_AVG_BITRATE, bitrate_kbps * 1000u);
        out_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
        MFSetAttributeSize(out_type.Get(), MF_MT_FRAME_SIZE, width, height);
        MFSetAttributeRatio(out_type.Get(), MF_MT_FRAME_RATE, fps, 1);
        MFSetAttributeRatio(out_type.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
        if (codec == 1) out_type->SetUINT32(MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High);
        if (codec == 2) out_type->SetUINT32(MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8);
        // AV1（codec == 3）不写 profile：由编码器自行选择 Main Profile，硬塞 profile 会被部分驱动拒绝。

        if (FAILED(mft->SetOutputType(out_id, out_type.Get(), 0))) continue;

        ComPtr<IMFMediaType> in_type;
        MFCreateMediaType(&in_type);
        in_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
        in_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12);
        in_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
        MFSetAttributeSize(in_type.Get(), MF_MT_FRAME_SIZE, width, height);
        MFSetAttributeRatio(in_type.Get(), MF_MT_FRAME_RATE, fps, 1);
        MFSetAttributeRatio(in_type.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
        if (FAILED(mft->SetInputType(in_id, in_type.Get(), 0))) continue;

        if (FAILED(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0))) continue;
        if (FAILED(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0))) continue;

        enc->mft = mft;
        enc->codec_api = api;
        enc->is_async = is_async;
        enc->use_d3d_input = true;
        enc->in_id = in_id;
        enc->out_id = out_id;
        if (is_async) {
            mft.As(&enc->events);
        }
        acts[i]->DetachObject();
        configured = true;
    }

    for (UINT32 i = 0; i < count; ++i) {
        acts[i]->Release();
    }
    CoTaskMemFree(acts);

    if (!configured) {
        delete enc;
        ReleaseMfRef();
        return nullptr;
    }

    // Create a 4-slot GPU NV12 texture ring + cached VideoProcessorOutputViews so async hardware
    // encoders (Intel Arc QSV / NVENC / AMF) can pipeline multiple frames without GPU Blit stalls.
    if (FAILED(enc->converter.Init(enc->device.Get(), width, height, width, height))) {
        delete enc;
        ReleaseMfRef();
        return nullptr;
    }
    D3D11_TEXTURE2D_DESC nv12_desc{};
    nv12_desc.Width = width;
    nv12_desc.Height = height;
    nv12_desc.MipLevels = 1;
    nv12_desc.ArraySize = 1;
    nv12_desc.Format = DXGI_FORMAT_NV12;
    nv12_desc.SampleDesc.Count = 1;
    nv12_desc.Usage = D3D11_USAGE_DEFAULT;
    nv12_desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out_view_desc{};
    out_view_desc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
    out_view_desc.Texture2D.MipSlice = 0;
    for (size_t slot = 0; slot < KfrWinEncoder::kNv12RingSize; ++slot) {
        if (FAILED(enc->device->CreateTexture2D(&nv12_desc, nullptr, &enc->nv12_ring[slot])) ||
            FAILED(enc->converter.video_device->CreateVideoProcessorOutputView(
                enc->nv12_ring[slot].Get(), enc->converter.vp_enum.Get(), &out_view_desc, &enc->nv12_out_views[slot]))) {
            delete enc;
            ReleaseMfRef();
            return nullptr;
        }
    }

    return enc;
}

// Encodes one GPU BGRA8 ID3D11Texture2D to Annex-B H.264/HEVC.
// Returns 1 if an encoded frame was written to out_buf, 0 if buffered in HW pipeline, <0 on error.
__declspec(dllexport) int32_t kfr_win_enc_encode_texture(
    KfrWinEncoder* enc,
    void* bgra_tex2d_ptr,
    uint64_t pts_us,
    uint8_t force_idr,
    uint8_t* out_buf,
    uint32_t out_cap,
    uint32_t* out_len,
    uint8_t* out_is_idr) {
    if (!enc || !bgra_tex2d_ptr || !out_buf || !out_len || !out_is_idr) return -1;
    std::lock_guard<std::mutex> lock(enc->mu);
    *out_len = 0;
    *out_is_idr = 0;

    auto* src_tex = reinterpret_cast<ID3D11Texture2D*>(bgra_tex2d_ptr);
    D3D11_TEXTURE2D_DESC src_desc{};
    src_tex->GetDesc(&src_desc);

    const size_t slot = enc->ring_index;
    enc->ring_index = (enc->ring_index + 1) % KfrWinEncoder::kNv12RingSize;
    ID3D11Texture2D* target_nv12 = enc->nv12_ring[slot].Get();
    ID3D11VideoProcessorOutputView* cached_out_view =
        (src_desc.Width == enc->width && src_desc.Height == enc->height) ? enc->nv12_out_views[slot].Get() : nullptr;

    HRESULT hr = enc->converter.Blit(enc->device.Get(), src_tex, 0, target_nv12,
                                     src_desc.Width, src_desc.Height, enc->width, enc->height,
                                     cached_out_view);
    if (FAILED(hr)) return -2;

    if ((force_idr != 0 || enc->frame_index == 0) && enc->codec_api) {
        // 强制关键帧失败必须留下诊断：对端断流后将要不到可解码画面，靠 GOP 周期兜底。
        if (FAILED(SetCodecUint(enc->codec_api.Get(), CODECAPI_AVEncVideoForceKeyFrame, 1)) &&
            enc->diagnostic.find("强制关键帧") == std::string::npos) {
            enc->diagnostic += "；当前编码器拒绝 CODECAPI_AVEncVideoForceKeyFrame，关键帧只能靠 GOP 周期产生";
        }
    }

    ComPtr<IMFMediaBuffer> dxgi_buf;
    hr = MFCreateDXGISurfaceBuffer(__uuidof(ID3D11Texture2D), target_nv12, 0, FALSE, &dxgi_buf);
    if (FAILED(hr)) return -3;
    ComPtr<IMF2DBuffer> buf2d;
    if (SUCCEEDED(dxgi_buf.As(&buf2d)) && buf2d) {
        DWORD contiguous_len = 0;
        if (SUCCEEDED(buf2d->GetContiguousLength(&contiguous_len))) {
            dxgi_buf->SetCurrentLength(contiguous_len);
        }
    }

    ComPtr<IMFSample> sample;
    hr = MFCreateSample(&sample);
    if (FAILED(hr)) return -4;
    sample->AddBuffer(dxgi_buf.Get());
    sample->SetSampleTime(static_cast<LONGLONG>(pts_us) * 10);
    sample->SetSampleDuration(10000000LL / std::max<uint16_t>(1, enc->fps));
    enc->frame_index++;

    if (!enc->is_async) {
        hr = enc->mft->ProcessInput(enc->in_id, sample.Get(), 0);
        if (FAILED(hr)) return -5;
        return DrainEncoderOutput(enc, out_buf, out_cap, out_len, out_is_idr) ? 1 : 0;
    }

    // Async Hardware MFT (Intel Arc QSV / NVIDIA NVENC / AMD AMF):
    // Track METransformNeedInput credits across calls so pipelined async MFTs NEVER lose input
    // credits or stall in 1-frame-in-flight lockstep (~40 FPS -> full 120-165 FPS).
    bool fed = false;
    bool got_output = false;

    if (enc->pending_need_input > 0) {
        hr = enc->mft->ProcessInput(enc->in_id, sample.Get(), 0);
        if (FAILED(hr)) return -6;
        enc->pending_need_input--;
        fed = true;
    }

    for (int step = 0; step < 12; ++step) {
        if (fed && got_output) break;
        // Once input is fed and the encoder still has spare pipeline capacity (pending_need_input > 0),
        // only check non-blocking events so capture advances immediately without lockstep blocking.
        DWORD flags = (fed && enc->pending_need_input > 0) ? MF_EVENT_FLAG_NO_WAIT : 0;
        ComPtr<IMFMediaEvent> ev;
        hr = enc->events->GetEvent(flags, &ev);
        if (hr == MF_E_NO_EVENTS_AVAILABLE) break;
        if (FAILED(hr) || !ev) break;

        MediaEventType met = MEUnknown;
        ev->GetType(&met);
        if (met == METransformNeedInput) {
            if (!fed) {
                hr = enc->mft->ProcessInput(enc->in_id, sample.Get(), 0);
                if (FAILED(hr)) return -6;
                fed = true;
            } else {
                enc->pending_need_input++;
            }
        } else if (met == METransformHaveOutput) {
            // Never discard a ready inter-coded frame; emit the first ready output and leave any
            // subsequent output queued for the next capture tick to preserve reference-frame order.
            if (DrainEncoderOutput(enc, out_buf, out_cap, out_len, out_is_idr)) {
                got_output = true;
            }
        }
    }
    return got_output ? 1 : 0;
}

__declspec(dllexport) void kfr_win_enc_destroy(KfrWinEncoder* enc) {
    if (!enc) return;
    {
        std::lock_guard<std::mutex> lock(enc->mu);
        if (enc->mft) {
            enc->mft->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            ComPtr<IMFShutdown> sd;
            if (SUCCEEDED(enc->mft.As(&sd)) && sd) sd->Shutdown();
        }
    }
    delete enc;
    ReleaseMfRef();
}

__declspec(dllexport) KfrWinDecoder* kfr_win_dec_create(
    void* d3d11_device_ptr,
    uint8_t codec,
    uint32_t width,
    uint32_t height) {
    if (!d3d11_device_ptr) return nullptr;
    EnsureMfStarted();

    auto* dec = new KfrWinDecoder();
    dec->codec = codec;
    dec->width = width > 0 ? width : 1920;
    dec->height = height > 0 ? height : 1080;
    dec->device = reinterpret_cast<ID3D11Device*>(d3d11_device_ptr);
    dec->device->GetImmediateContext(&dec->context);
    EnableD3D11Multithread(dec->device.Get());

    UINT reset_token = 0;
    if (SUCCEEDED(MFCreateDXGIDeviceManager(&reset_token, &dec->dxgi_mgr))) {
        dec->dxgi_mgr->ResetDevice(dec->device.Get(), reset_token);
    }

    HRESULT hr = E_FAIL;
    if (codec == 1) {
        hr = CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&dec->mft));
    } else {
        MFT_REGISTER_TYPE_INFO in_t{MFMediaType_Video, CodecSubtype(codec)};
        MFT_REGISTER_TYPE_INFO out_t{MFMediaType_Video, MFVideoFormat_NV12};
        IMFActivate** acts = nullptr;
        UINT32 count = 0;
        hr = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER,
                       MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                       &in_t, &out_t, &acts, &count);
        if (SUCCEEDED(hr) && count > 0) {
            hr = MF_E_TOPO_CODEC_NOT_FOUND;
            for (UINT32 i = 0; i < count; ++i) {
                if (FAILED(hr)) {
                    ComPtr<IMFTransform> cand;
                    if (SUCCEEDED(acts[i]->ActivateObject(IID_PPV_ARGS(&cand)))) {
                        dec->mft = cand;
                        acts[i]->DetachObject();
                        hr = S_OK;
                    }
                }
                acts[i]->Release();
            }
            CoTaskMemFree(acts);
        }
    }

    if (FAILED(hr) || !dec->mft) {
        delete dec;
        ReleaseMfRef();
        return nullptr;
    }

    ComPtr<IMFAttributes> attrs;
    if (SUCCEEDED(dec->mft->GetAttributes(&attrs)) && attrs) {
        attrs->SetUINT32(CODECAPI_AVLowLatencyMode, TRUE);
        if (dec->dxgi_mgr && MFGetAttributeUINT32(attrs.Get(), MF_SA_D3D11_AWARE, FALSE)) {
            if (SUCCEEDED(dec->mft->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER,
                                                   reinterpret_cast<ULONG_PTR>(dec->dxgi_mgr.Get())))) {
                dec->uses_d3d11 = true;
            }
        }
    }

    ComPtr<IMFMediaType> in_type;
    MFCreateMediaType(&in_type);
    in_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    in_type->SetGUID(MF_MT_SUBTYPE, CodecSubtype(codec));
    in_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    MFSetAttributeSize(in_type.Get(), MF_MT_FRAME_SIZE, dec->width, dec->height);
    if (FAILED(dec->mft->SetInputType(0, in_type.Get(), 0))) {
        delete dec;
        ReleaseMfRef();
        return nullptr;
    }

    if (FAILED(ConfigureDecoderOutput(dec))) {
        delete dec;
        ReleaseMfRef();
        return nullptr;
    }

    dec->mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    dec->mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    dec->streaming_started = true;
    return dec;
}

// Decodes one Annex-B H.264/HEVC frame and blits GPU NV12 -> caller's BGRA8 ID3D11Texture2D.
// Returns 1 if a decoded frame was written into dst_bgra_tex2d, 0 if decoder needs more input, <0 on error.
__declspec(dllexport) int32_t kfr_win_dec_decode(
    KfrWinDecoder* dec,
    const uint8_t* annex_b,
    uint32_t len,
    uint64_t pts_us,
    void* dst_bgra_tex2d_ptr,
    uint32_t* out_width,
    uint32_t* out_height) {
    if (!dec || !annex_b || len == 0 || !dst_bgra_tex2d_ptr) return -1;
    std::lock_guard<std::mutex> lock(dec->mu);

    ComPtr<IMFMediaBuffer> in_buf;
    HRESULT hr = MFCreateMemoryBuffer(len, &in_buf);
    if (FAILED(hr)) return -2;
    BYTE* dst_ptr = nullptr;
    hr = in_buf->Lock(&dst_ptr, nullptr, nullptr);
    if (FAILED(hr)) return -2;
    std::memcpy(dst_ptr, annex_b, len);
    in_buf->Unlock();
    in_buf->SetCurrentLength(len);

    ComPtr<IMFSample> in_sample;
    hr = MFCreateSample(&in_sample);
    if (FAILED(hr)) return -3;
    in_sample->AddBuffer(in_buf.Get());
    in_sample->SetSampleTime(static_cast<LONGLONG>(pts_us) * 10);

    hr = dec->mft->ProcessInput(0, in_sample.Get(), 0);
    if (FAILED(hr) && hr != MF_E_NOTACCEPTING) return -4;

    bool got_frame = false;
    auto* dst_bgra = reinterpret_cast<ID3D11Texture2D*>(dst_bgra_tex2d_ptr);
    D3D11_TEXTURE2D_DESC dst_desc{};
    dst_bgra->GetDesc(&dst_desc);

    for (int attempt = 0; attempt < 6; ++attempt) {
        MFT_OUTPUT_STREAM_INFO info{};
        if (FAILED(dec->mft->GetOutputStreamInfo(0, &info))) break;
        const bool mft_provides =
            (info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0;

        MFT_OUTPUT_DATA_BUFFER out_data{};
        ComPtr<IMFSample> alloc_sample;
        if (!mft_provides) {
            if (FAILED(MFCreateSample(&alloc_sample))) break;
            ComPtr<IMFMediaBuffer> out_buf;
            DWORD sz = info.cbSize > 0 ? info.cbSize : (dec->width * dec->height * 2);
            if (FAILED(MFCreateMemoryBuffer(sz, &out_buf))) break;
            alloc_sample->AddBuffer(out_buf.Get());
            out_data.pSample = alloc_sample.Get();
        }

        DWORD status = 0;
        hr = dec->mft->ProcessOutput(0, 1, &out_data, &status);
        if (out_data.pEvents) out_data.pEvents->Release();

        if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
            if (mft_provides && out_data.pSample) out_data.pSample->Release();
            if (FAILED(ConfigureDecoderOutput(dec))) return -5;
            continue;
        }
        if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
            if (mft_provides && out_data.pSample) out_data.pSample->Release();
            break;
        }
        if (FAILED(hr) || !out_data.pSample) {
            if (mft_provides && out_data.pSample) out_data.pSample->Release();
            break;
        }

        ComPtr<IMFMediaBuffer> buf;
        if (SUCCEEDED(out_data.pSample->GetBufferByIndex(0, &buf)) && buf) {
            ComPtr<IMFDXGIBuffer> dxgi_buf;
            if (SUCCEEDED(buf.As(&dxgi_buf)) && dxgi_buf) {
                ComPtr<ID3D11Texture2D> src_nv12;
                UINT sub = 0;
                if (SUCCEEDED(dxgi_buf->GetResource(IID_PPV_ARGS(&src_nv12))) && src_nv12) {
                    dxgi_buf->GetSubresourceIndex(&sub);
                    D3D11_TEXTURE2D_DESC nv_desc{};
                    src_nv12->GetDesc(&nv_desc);
                    UINT w = dec->width > 0 ? std::min(dec->width, nv_desc.Width) : nv_desc.Width;
                    UINT h = dec->height > 0 ? std::min(dec->height, nv_desc.Height) : nv_desc.Height;
                    if (SUCCEEDED(dec->converter.Blit(dec->device.Get(), src_nv12.Get(), sub, dst_bgra, w, h, dst_desc.Width, dst_desc.Height))) {
                        got_frame = true;
                        if (out_width) *out_width = w;
                        if (out_height) *out_height = h;
                    }
                }
            } else {
                // Software/CPU NV12 fallback -> upload into GPU NV12 texture -> VideoProcessor blit to BGRA
                BYTE* raw = nullptr;
                DWORD raw_len = 0;
                if (SUCCEEDED(buf->Lock(&raw, nullptr, &raw_len)) && raw && raw_len >= dec->width * dec->height * 3 / 2) {
                    D3D11_TEXTURE2D_DESC cur{};
                    if (dec->cpu_nv12_tex) dec->cpu_nv12_tex->GetDesc(&cur);
                    if (!dec->cpu_nv12_tex || cur.Width != dec->width || cur.Height != dec->height) {
                        dec->cpu_nv12_tex.Reset();
                        D3D11_TEXTURE2D_DESC nd{};
                        nd.Width = dec->width;
                        nd.Height = dec->height;
                        nd.MipLevels = 1;
                        nd.ArraySize = 1;
                        nd.Format = DXGI_FORMAT_NV12;
                        nd.SampleDesc.Count = 1;
                        nd.Usage = D3D11_USAGE_DEFAULT;
                        nd.BindFlags = D3D11_BIND_SHADER_RESOURCE;
                        dec->device->CreateTexture2D(&nd, nullptr, &dec->cpu_nv12_tex);
                    }
                    if (dec->cpu_nv12_tex) {
                        dec->context->UpdateSubresource(dec->cpu_nv12_tex.Get(), 0, nullptr, raw, dec->width, 0);
                        if (SUCCEEDED(dec->converter.Blit(dec->device.Get(), dec->cpu_nv12_tex.Get(), 0, dst_bgra,
                                                          dec->width, dec->height, dst_desc.Width, dst_desc.Height))) {
                            got_frame = true;
                            if (out_width) *out_width = dec->width;
                            if (out_height) *out_height = dec->height;
                        }
                    }
                    buf->Unlock();
                }
            }
        }
        if (mft_provides && out_data.pSample) out_data.pSample->Release();
        if (got_frame) break;
    }
    return got_frame ? 1 : 0;
}

__declspec(dllexport) void kfr_win_dec_destroy(KfrWinDecoder* dec) {
    if (!dec) return;
    {
        std::lock_guard<std::mutex> lock(dec->mu);
        if (dec->mft) {
            ComPtr<IMFShutdown> sd;
            if (SUCCEEDED(dec->mft.As(&sd)) && sd) sd->Shutdown();
        }
    }
    delete dec;
    ReleaseMfRef();
}

}  // extern "C"

#endif  // _WIN32
