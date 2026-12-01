#include <windows.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <dxgi1_3.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

enum { SOURCE_WIDTH = 1280, SOURCE_HEIGHT = 720 };
static const UINT swap_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

typedef struct {
    HWND window;
    ID3D11Device *device;
    ID3D11DeviceContext *context;
    IDXGISwapChain2 *swap_chain;
    HANDLE frame_ready;
    ID3D11RenderTargetView *back_buffer;
    ID3D11RenderTargetView *source_target;
    ID3D11ShaderResourceView *source_view;
    ID3D11VertexShader *vertex;
    ID3D11PixelShader *pattern;
    ID3D11PixelShader *composite;
    ID3D11SamplerState *sampler;
    ID3D11Buffer *constants;
    UINT width;
    UINT height;
    BOOL occluded;
} Renderer;

typedef struct {
    float seconds;
    float show_overlay;
    float source_scale_x;
    float source_scale_y;
} Constants;

static const char shader_source[] =
    "cbuffer Frame : register(b0) { float time; float overlay; float2 sourceScale; };\n"
    "Texture2D videoFrame : register(t0);\n"
    "SamplerState videoSampler : register(s0);\n"
    "struct Vertex { float4 position : SV_Position; float2 uv : TEXCOORD0; };\n"
    "Vertex fullScreenTriangle(uint id : SV_VertexID) {\n"
    "    Vertex v;\n"
    "    v.uv = float2((id << 1) & 2, id & 2);\n"
    "    v.position = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);\n"
    "    return v;\n"
    "}\n"
    "float4 drawPattern(Vertex v) : SV_Target {\n"
    "    float sweep = abs(v.uv.x - frac(time * 0.75));\n"
    "    float grid = step(0.94, max(frac(v.uv.x * 32), frac(v.uv.y * 18)));\n"
    "    float3 color = lerp(float3(0.04, 0.09, 0.16), float3(0.10, 0.34, 0.55), v.uv.y);\n"
    "    color += grid * 0.07 + (1.0 - smoothstep(0.008, 0.018, sweep)) * float3(0.35, 0.55, 0.38);\n"
    "    return float4(color, 1);\n"
    "}\n"
    "float4 compositeFrame(Vertex v) : SV_Target {\n"
    "    float2 sampleUV = (v.uv - 0.5) * sourceScale + 0.5;\n"
    "    float3 color = 0;\n"
    "    if (all(sampleUV >= 0) && all(sampleUV <= 1))\n"
    "        color = videoFrame.SampleLevel(videoSampler, sampleUV, 0).rgb;\n"
    "    float2 panel = (v.uv - float2(0.025, 0.04)) / float2(0.22, 0.14);\n"
    "    if (overlay > 0.5 && all(panel >= 0) && all(panel <= 1)) {\n"
    "        color = lerp(color, float3(0.015, 0.025, 0.035), 0.8);\n"
    "        float bar = floor(panel.x * 16);\n"
    "        float height = 0.35 + 0.25 * sin(bar * 0.9 - time * 5);\n"
    "        if (frac(panel.x * 16) < 0.65 && panel.y > 1.0 - height && panel.y < 0.92)\n"
    "            color = float3(0.32, 0.86, 0.68);\n"
    "    }\n"
    "    return float4(color, 1);\n"
    "}\n";

static void destroy_renderer(Renderer *renderer) {
    if (!renderer) return;
    if (renderer->context) ID3D11DeviceContext_ClearState(renderer->context);
    if (renderer->constants) ID3D11Buffer_Release(renderer->constants);
    if (renderer->sampler) ID3D11SamplerState_Release(renderer->sampler);
    if (renderer->composite) ID3D11PixelShader_Release(renderer->composite);
    if (renderer->pattern) ID3D11PixelShader_Release(renderer->pattern);
    if (renderer->vertex) ID3D11VertexShader_Release(renderer->vertex);
    if (renderer->source_view) ID3D11ShaderResourceView_Release(renderer->source_view);
    if (renderer->source_target) ID3D11RenderTargetView_Release(renderer->source_target);
    if (renderer->back_buffer) ID3D11RenderTargetView_Release(renderer->back_buffer);
    if (renderer->frame_ready) CloseHandle(renderer->frame_ready);
    if (renderer->swap_chain) IDXGISwapChain2_Release(renderer->swap_chain);
    if (renderer->context) ID3D11DeviceContext_Release(renderer->context);
    if (renderer->device) ID3D11Device_Release(renderer->device);
    free(renderer);
}

static HRESULT create_swap_chain(Renderer *renderer) {
    IDXGIDevice *dxgi_device = NULL;
    IDXGIAdapter *adapter = NULL;
    IDXGIFactory2 *factory = NULL;
    IDXGISwapChain1 *swap_chain = NULL;
    DXGI_SWAP_CHAIN_DESC1 description = {0};
    description.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    description.SampleDesc.Count = 1;
    description.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    description.BufferCount = 2;
    description.Scaling = DXGI_SCALING_STRETCH;
    description.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    description.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
    description.Flags = swap_flags;

    HRESULT result = ID3D11Device_QueryInterface(renderer->device, &IID_IDXGIDevice, (void **)&dxgi_device);
    if (SUCCEEDED(result)) result = IDXGIDevice_GetAdapter(dxgi_device, &adapter);
    if (SUCCEEDED(result)) result = IDXGIAdapter_GetParent(adapter, &IID_IDXGIFactory2, (void **)&factory);
    if (SUCCEEDED(result)) {
        result = IDXGIFactory2_CreateSwapChainForHwnd(factory, (IUnknown *)renderer->device,
            renderer->window, &description, NULL, NULL, &swap_chain);
    }
    if (SUCCEEDED(result)) result = IDXGIFactory2_MakeWindowAssociation(factory, renderer->window, DXGI_MWA_NO_ALT_ENTER);
    if (SUCCEEDED(result)) result = IDXGISwapChain1_QueryInterface(swap_chain, &IID_IDXGISwapChain2, (void **)&renderer->swap_chain);
    if (SUCCEEDED(result)) result = IDXGISwapChain2_SetMaximumFrameLatency(renderer->swap_chain, 1);
    if (SUCCEEDED(result)) {
        renderer->frame_ready = IDXGISwapChain2_GetFrameLatencyWaitableObject(renderer->swap_chain);
        if (!renderer->frame_ready) result = E_FAIL;
    }

    if (swap_chain) IDXGISwapChain1_Release(swap_chain);
    if (factory) IDXGIFactory2_Release(factory);
    if (adapter) IDXGIAdapter_Release(adapter);
    if (dxgi_device) IDXGIDevice_Release(dxgi_device);
    return result;
}

static HRESULT compile_shader(const char *entry, const char *profile, ID3DBlob **code) {
    ID3DBlob *diagnostics = NULL;
    const HRESULT result = D3DCompile(shader_source, sizeof(shader_source) - 1, "overlay", NULL, NULL,
        entry, profile, D3DCOMPILE_ENABLE_STRICTNESS, 0, code, &diagnostics);
    if (diagnostics) {
        fwrite(ID3D10Blob_GetBufferPointer(diagnostics), 1, ID3D10Blob_GetBufferSize(diagnostics), stderr);
        ID3D10Blob_Release(diagnostics);
    }
    return result;
}

static HRESULT create_pixel_shader(ID3D11Device *device, const char *entry, ID3D11PixelShader **shader) {
    ID3DBlob *code = NULL;
    HRESULT result = compile_shader(entry, "ps_5_0", &code);
    if (SUCCEEDED(result)) {
        result = ID3D11Device_CreatePixelShader(device, ID3D10Blob_GetBufferPointer(code),
            ID3D10Blob_GetBufferSize(code), NULL, shader);
    }
    if (code) ID3D10Blob_Release(code);
    return result;
}

static HRESULT create_pipeline(Renderer *renderer) {
    ID3D11Device *device = renderer->device;
    ID3DBlob *code = NULL;
    HRESULT result = compile_shader("fullScreenTriangle", "vs_5_0", &code);
    if (SUCCEEDED(result)) {
        result = ID3D11Device_CreateVertexShader(device, ID3D10Blob_GetBufferPointer(code),
            ID3D10Blob_GetBufferSize(code), NULL, &renderer->vertex);
    }
    if (code) ID3D10Blob_Release(code);
    if (FAILED(result)) return result;
    result = create_pixel_shader(device, "drawPattern", &renderer->pattern);
    if (FAILED(result)) return result;
    result = create_pixel_shader(device, "compositeFrame", &renderer->composite);
    if (FAILED(result)) return result;

    D3D11_TEXTURE2D_DESC texture_desc = {0};
    texture_desc.Width = SOURCE_WIDTH;
    texture_desc.Height = SOURCE_HEIGHT;
    texture_desc.MipLevels = 1;
    texture_desc.ArraySize = 1;
    texture_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    texture_desc.SampleDesc.Count = 1;
    texture_desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
    ID3D11Texture2D *texture = NULL;
    result = ID3D11Device_CreateTexture2D(device, &texture_desc, NULL, &texture);
    if (FAILED(result)) return result;
    result = ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)texture, NULL, &renderer->source_target);
    if (SUCCEEDED(result)) {
        result = ID3D11Device_CreateShaderResourceView(device, (ID3D11Resource *)texture, NULL, &renderer->source_view);
    }
    ID3D11Texture2D_Release(texture);
    if (FAILED(result)) return result;

    D3D11_SAMPLER_DESC sampler_desc = {0};
    sampler_desc.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
    sampler_desc.AddressU = D3D11_TEXTURE_ADDRESS_CLAMP;
    sampler_desc.AddressV = D3D11_TEXTURE_ADDRESS_CLAMP;
    sampler_desc.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    sampler_desc.MaxAnisotropy = 1;
    sampler_desc.ComparisonFunc = D3D11_COMPARISON_NEVER;
    sampler_desc.MaxLOD = D3D11_FLOAT32_MAX;
    result = ID3D11Device_CreateSamplerState(device, &sampler_desc, &renderer->sampler);
    if (FAILED(result)) return result;

    D3D11_BUFFER_DESC buffer_desc = {0};
    buffer_desc.ByteWidth = sizeof(Constants);
    buffer_desc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    return ID3D11Device_CreateBuffer(device, &buffer_desc, NULL, &renderer->constants);
}

static HRESULT resize_back_buffer(Renderer *renderer, UINT width, UINT height) {
    if (renderer->back_buffer && renderer->width == width && renderer->height == height) return S_OK;
    ID3D11DeviceContext_OMSetRenderTargets(renderer->context, 0, NULL, NULL);
    if (renderer->back_buffer) {
        ID3D11RenderTargetView_Release(renderer->back_buffer);
        renderer->back_buffer = NULL;
    }
    HRESULT result = IDXGISwapChain2_ResizeBuffers(renderer->swap_chain, 0, width, height, DXGI_FORMAT_UNKNOWN, swap_flags);
    if (FAILED(result)) return result;
    ID3D11Texture2D *buffer = NULL;
    result = IDXGISwapChain2_GetBuffer(renderer->swap_chain, 0, &IID_ID3D11Texture2D, (void **)&buffer);
    if (FAILED(result)) return result;
    result = ID3D11Device_CreateRenderTargetView(renderer->device, (ID3D11Resource *)buffer, NULL, &renderer->back_buffer);
    ID3D11Texture2D_Release(buffer);
    renderer->width = width;
    renderer->height = height;
    return result;
}

int32_t kfr_overlay_create(void *window, void **output) {
    *output = NULL;
    Renderer *renderer = calloc(1, sizeof(*renderer));
    if (!renderer) return E_OUTOFMEMORY;
    renderer->window = window;
    const D3D_FEATURE_LEVEL level = D3D_FEATURE_LEVEL_11_0;
    HRESULT result = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0,
        &level, 1, D3D11_SDK_VERSION, &renderer->device, NULL, &renderer->context);
    if (SUCCEEDED(result)) result = create_swap_chain(renderer);
    if (SUCCEEDED(result)) result = create_pipeline(renderer);
    if (FAILED(result)) {
        destroy_renderer(renderer);
        return result;
    }
    *output = renderer;
    return S_OK;
}

int32_t kfr_overlay_present(void *native, float seconds, int32_t show_overlay) {
    Renderer *renderer = native;
    RECT rect;
    if (IsIconic(renderer->window)) return S_FALSE;
    if (!GetClientRect(renderer->window, &rect)) return HRESULT_FROM_WIN32(GetLastError());
    if (rect.right <= 0 || rect.bottom <= 0) return S_FALSE;
    if (renderer->occluded) {
        HRESULT test = IDXGISwapChain2_Present(renderer->swap_chain, 0, DXGI_PRESENT_TEST);
        if (test == DXGI_STATUS_OCCLUDED) return S_FALSE;
        if (FAILED(test)) return test;
        renderer->occluded = FALSE;
    }

    const UINT width = (UINT)rect.right;
    const UINT height = (UINT)rect.bottom;
    HRESULT result = resize_back_buffer(renderer, width, height);
    if (FAILED(result)) return result;
    DWORD ready = WaitForSingleObject(renderer->frame_ready, 32);
    if (ready == WAIT_TIMEOUT) return S_FALSE;
    if (ready != WAIT_OBJECT_0) return HRESULT_FROM_WIN32(GetLastError());

    ID3D11DeviceContext *context = renderer->context;
    const float aspect_ratio = ((float)width / height) / ((float)SOURCE_WIDTH / SOURCE_HEIGHT);
    Constants constants = {seconds, show_overlay ? 1.0f : 0.0f, 1.0f, 1.0f};
    if (aspect_ratio > 1.0f) constants.source_scale_x = aspect_ratio;
    else constants.source_scale_y = 1.0f / aspect_ratio;
    ID3D11DeviceContext_UpdateSubresource(context, (ID3D11Resource *)renderer->constants, 0, NULL, &constants, 0, 0);
    ID3D11DeviceContext_IASetPrimitiveTopology(context, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(context, renderer->vertex, NULL, 0);
    ID3D11DeviceContext_PSSetConstantBuffers(context, 0, 1, &renderer->constants);

    const D3D11_VIEWPORT source_viewport = {0, 0, SOURCE_WIDTH, SOURCE_HEIGHT, 0, 1};
    ID3D11DeviceContext_RSSetViewports(context, 1, &source_viewport);
    ID3D11DeviceContext_OMSetRenderTargets(context, 1, &renderer->source_target, NULL);
    ID3D11DeviceContext_PSSetShader(context, renderer->pattern, NULL, 0);
    ID3D11DeviceContext_Draw(context, 3, 0);

    const D3D11_VIEWPORT output_viewport = {0, 0, (float)width, (float)height, 0, 1};
    ID3D11DeviceContext_RSSetViewports(context, 1, &output_viewport);
    ID3D11DeviceContext_OMSetRenderTargets(context, 1, &renderer->back_buffer, NULL);
    ID3D11DeviceContext_PSSetShader(context, renderer->composite, NULL, 0);
    ID3D11DeviceContext_PSSetShaderResources(context, 0, 1, &renderer->source_view);
    ID3D11DeviceContext_PSSetSamplers(context, 0, 1, &renderer->sampler);
    ID3D11DeviceContext_Draw(context, 3, 0);
    ID3D11ShaderResourceView *unbind = NULL;
    ID3D11DeviceContext_PSSetShaderResources(context, 0, 1, &unbind);

    result = IDXGISwapChain2_Present(renderer->swap_chain, 1, 0);
    renderer->occluded = result == DXGI_STATUS_OCCLUDED;
    return renderer->occluded ? S_FALSE : result;
}

void kfr_overlay_destroy(void *renderer) {
    destroy_renderer(renderer);
}
