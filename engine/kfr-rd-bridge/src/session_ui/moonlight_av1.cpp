#include <d3d11.h>
#include <dxgi.h>
#include <wrl/client.h>

#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <new>

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/error.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
}

using Microsoft::WRL::ComPtr;

namespace {
struct Decoder {
    AVCodecContext* codec = nullptr;
    AVPacket* packet = nullptr;
    AVFrame* frame = nullptr;
    AVFrame* picture = nullptr;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<ID3D11VideoDevice> video_device;
    ComPtr<ID3D11VideoContext> video_context;
    ComPtr<ID3D11VideoProcessorEnumerator> enumerator;
    ComPtr<ID3D11VideoProcessor> processor;
    ComPtr<ID3D11VideoProcessorOutputView> output;
    HANDLE shared = nullptr;
    UINT width = 0;
    UINT height = 0;

    ~Decoder() {
        av_frame_free(&picture);
        av_frame_free(&frame);
        av_packet_free(&packet);
        avcodec_free_context(&codec);
    }

    int initialize(uint64_t luid) {
        const auto* av1 = avcodec_find_decoder_by_name("av1");
        if (!av1) return AVERROR_DECODER_NOT_FOUND;
        codec = avcodec_alloc_context3(av1);
        packet = av_packet_alloc();
        frame = av_frame_alloc();
        picture = av_frame_alloc();
        if (!codec || !packet || !frame || !picture) return AVERROR(ENOMEM);
        codec->hw_device_ctx = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
        if (!codec->hw_device_ctx) return AVERROR(ENOMEM);

        ComPtr<IDXGIFactory1> factory;
        HRESULT hr = CreateDXGIFactory1(IID_PPV_ARGS(factory.GetAddressOf()));
        if (FAILED(hr)) return hr;
        ComPtr<IDXGIAdapter1> adapter;
        for (UINT index = 0;; ++index) {
            hr = factory->EnumAdapters1(index, adapter.ReleaseAndGetAddressOf());
            if (FAILED(hr)) return hr;
            DXGI_ADAPTER_DESC1 desc{};
            hr = adapter->GetDesc1(&desc);
            if (FAILED(hr)) return hr;
            const auto id = (static_cast<uint64_t>(static_cast<uint32_t>(desc.AdapterLuid.HighPart)) << 32)
                | desc.AdapterLuid.LowPart;
            if (id == luid) break;
        }
        hr = D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
            device.GetAddressOf(), nullptr, context.GetAddressOf());
        if (FAILED(hr)) return hr;
        hr = device.As(&video_device);
        if (FAILED(hr)) return hr;
        hr = context.As(&video_context);
        if (FAILED(hr)) return hr;

        auto* hw = reinterpret_cast<AVHWDeviceContext*>(codec->hw_device_ctx->data);
        auto* d3d11 = static_cast<AVD3D11VADeviceContext*>(hw->hwctx);
        device->AddRef();
        d3d11->device = device.Get();
        const int status = av_hwdevice_ctx_init(codec->hw_device_ctx);
        if (status < 0) return status;
        codec->get_format = [](AVCodecContext*, const AVPixelFormat* formats) {
            for (; *formats != AV_PIX_FMT_NONE; ++formats) {
                if (*formats == AV_PIX_FMT_D3D11) return *formats;
            }
            return AV_PIX_FMT_NONE;
        };
        codec->pkt_timebase = {1, 1'000'000};
        codec->thread_count = 1;
        return avcodec_open2(codec, av1, nullptr);
    }

    HRESULT prepare_output(UINT w, UINT h) {
        if (width == w && height == h && output) return S_OK;
        output.Reset();
        shared = nullptr;
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC content{};
        content.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        content.InputWidth = content.OutputWidth = w;
        content.InputHeight = content.OutputHeight = h;
        content.InputFrameRate = content.OutputFrameRate = { 1, 1 };
        content.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        HRESULT hr = video_device->CreateVideoProcessorEnumerator(&content, enumerator.ReleaseAndGetAddressOf());
        if (FAILED(hr)) return hr;
        hr = video_device->CreateVideoProcessor(enumerator.Get(), 0, processor.ReleaseAndGetAddressOf());
        if (FAILED(hr)) return hr;
        D3D11_TEXTURE2D_DESC desc{};
        desc.Width = w;
        desc.Height = h;
        desc.MipLevels = desc.ArraySize = desc.SampleDesc.Count = 1;
        desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
        desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED;
        ComPtr<ID3D11Texture2D> texture;
        hr = device->CreateTexture2D(&desc, nullptr, texture.GetAddressOf());
        if (FAILED(hr)) return hr;
        ComPtr<IDXGIResource> resource;
        hr = texture.As(&resource);
        if (FAILED(hr)) return hr;
        hr = resource->GetSharedHandle(&shared);
        if (FAILED(hr)) return hr;
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC view{};
        view.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        hr = video_device->CreateVideoProcessorOutputView(
            texture.Get(), enumerator.Get(), &view, output.GetAddressOf());
        if (FAILED(hr)) return hr;
        width = w;
        height = h;
        return S_OK;
    }

    int decode(const uint8_t* data, size_t length, int64_t pts,
        uintptr_t* handle, uint32_t* w, uint32_t* h, uint64_t* pts_us) {
        if (length > static_cast<size_t>((std::numeric_limits<int>::max)())) return AVERROR(EINVAL);
        int status = av_new_packet(packet, static_cast<int>(length));
        if (status < 0) return status;
        std::memcpy(packet->data, data, length);
        packet->pts = pts;
        status = avcodec_send_packet(codec, packet);
        av_packet_unref(packet);
        if (status < 0) return status;
        // 每次取完待输出画面。共享句柄回调只接收最新一帧。
        while ((status = avcodec_receive_frame(codec, frame)) >= 0) {
            av_frame_unref(picture);
            av_frame_move_ref(picture, frame);
        }
        if (status != AVERROR(EAGAIN)) {
            av_frame_unref(picture);
            return status;
        }
        if (!picture->buf[0]) return 0;
        const int64_t picture_pts = picture->pts;
        HRESULT hr = picture->format == AV_PIX_FMT_D3D11 && picture_pts >= 0 ? present() : E_FAIL;
        av_frame_unref(picture);
        if (FAILED(hr)) return hr;
        *handle = reinterpret_cast<uintptr_t>(shared);
        *w = width;
        *h = height;
        *pts_us = static_cast<uint64_t>(picture_pts);
        return 1;
    }

    HRESULT present() {
        HRESULT hr = prepare_output(picture->width, picture->height);
        if (FAILED(hr)) return hr;
        auto* texture = reinterpret_cast<ID3D11Texture2D*>(picture->data[0]);
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC view{};
        view.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        view.Texture2D.ArraySlice = static_cast<UINT>(reinterpret_cast<uintptr_t>(picture->data[1]));
        ComPtr<ID3D11VideoProcessorInputView> input;
        hr = video_device->CreateVideoProcessorInputView(texture, enumerator.Get(), &view, input.GetAddressOf());
        if (FAILED(hr)) return hr;
        // 解码纹理可能按 GPU 要求填充，只转换有效画面。
        const RECT area{0, 0, static_cast<LONG>(width), static_cast<LONG>(height)};
        video_context->VideoProcessorSetStreamSourceRect(processor.Get(), 0, TRUE, &area);
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE color{};
        color.YCbCr_Matrix = picture->colorspace == AVCOL_SPC_BT709;
        color.Nominal_Range = picture->color_range == AVCOL_RANGE_JPEG
            ? D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255 : D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235;
        video_context->VideoProcessorSetStreamColorSpace(processor.Get(), 0, &color);
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.pInputSurface = input.Get();
        hr = video_context->VideoProcessorBlt(processor.Get(), output.Get(), 0, 1, &stream);
        if (SUCCEEDED(hr)) context->Flush();
        return hr;
    }
};
}

extern "C" int kfr_moonlight_av1_create(uint64_t luid, void** result) noexcept {
    std::unique_ptr<Decoder> decoder(new (std::nothrow) Decoder);
    if (!decoder) return AVERROR(ENOMEM);
    const int status = decoder->initialize(luid);
    if (status < 0) return status;
    *result = decoder.release();
    return 0;
}

extern "C" int kfr_moonlight_av1_decode(void* decoder, const uint8_t* data, size_t length,
    int64_t pts, uintptr_t* shared, uint32_t* width, uint32_t* height, uint64_t* pts_us) noexcept {
    return static_cast<Decoder*>(decoder)->decode(data, length, pts, shared, width, height, pts_us);
}

extern "C" void kfr_moonlight_av1_destroy(void* decoder) noexcept {
    delete static_cast<Decoder*>(decoder);
}
