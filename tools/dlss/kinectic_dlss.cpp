#include <windows.h>
#include <d3d11.h>
#include <dxgi.h>
#include <wrl/client.h>

#include "nvsdk_ngx.h"
#include "nvsdk_ngx_helpers.h"
#include "nvsdk_ngx_helpers_d3d.h"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <mutex>
#include <stdexcept>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

constexpr unsigned input_width = 1920;
constexpr unsigned input_height = 1080;
constexpr unsigned output_width = 3840;
constexpr unsigned output_height = 2160;
// Stable project identity for the custom Kinectic renderer.
constexpr char project_id[] = "e1ca29d7-e7af-4b91-bc9e-07c742ff5b65";
std::mutex ngx_lock;

void require(HRESULT result, const char* operation) {
    if (FAILED(result)) {
        char message[160]{};
        std::snprintf(message, sizeof(message), "%s failed (HRESULT 0x%08lx).",
            operation, static_cast<unsigned long>(result));
        throw std::runtime_error(message);
    }
}

void require_ngx(NVSDK_NGX_Result result, const char* operation) {
    if (NVSDK_NGX_FAILED(result)) {
        char message[160]{};
        std::snprintf(message, sizeof(message), "%s failed (NGX 0x%08x).",
            operation, static_cast<unsigned>(result));
        throw std::runtime_error(message);
    }
}

std::filesystem::path module_directory() {
    static int module_anchor;
    HMODULE module{};
    if (!GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        reinterpret_cast<LPCWSTR>(&module_anchor), &module)) {
        throw std::runtime_error("Could not locate the DLSS bridge module.");
    }
    wchar_t path[32768]{};
    const DWORD copied = GetModuleFileNameW(module, path, ARRAYSIZE(path));
    if (!copied || copied >= ARRAYSIZE(path)) {
        throw std::runtime_error("Could not locate the DLSS bridge directory.");
    }
    return std::filesystem::path(path).parent_path();
}

void NVSDK_CONV discard_log(const char*, NVSDK_NGX_Logging_Level, NVSDK_NGX_Feature) {}

struct Ngx {
    bool initialized{};
    ID3D11Device* device{};
    NVSDK_NGX_Parameter* params{};
    NVSDK_NGX_Handle* feature{};

    ~Ngx() {
        if (feature) NVSDK_NGX_D3D11_ReleaseFeature(feature);
        if (params) NVSDK_NGX_D3D11_DestroyParameters(params);
        if (initialized) NVSDK_NGX_D3D11_Shutdown1(device);
    }
};

struct Graphics {
    ComPtr<IDXGIAdapter1> adapter;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;

    Graphics() {
        ComPtr<IDXGIFactory1> factory;
        require(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "Create DXGI factory");
        for (UINT index = 0;; ++index) {
            adapter.Reset();
            const auto result = factory->EnumAdapters1(index, &adapter);
            if (result == DXGI_ERROR_NOT_FOUND) {
                throw std::runtime_error("No NVIDIA hardware adapter is available.");
            }
            require(result, "Enumerate DXGI adapters");
            DXGI_ADAPTER_DESC1 desc{};
            require(adapter->GetDesc1(&desc), "Read DXGI adapter description");
            if (desc.VendorId == 0x10de && !(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) break;
        }
        require(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, 0, nullptr, 0,
            D3D11_SDK_VERSION, &device, nullptr, &context), "Create NVIDIA D3D11 device");
    }

    ComPtr<ID3D11Texture2D> texture(unsigned width, unsigned height,
                                   DXGI_FORMAT format, UINT bind, const void* pixels = nullptr,
                                   UINT pitch = 0) const {
        D3D11_TEXTURE2D_DESC desc{};
        desc.Width = width;
        desc.Height = height;
        desc.MipLevels = desc.ArraySize = desc.SampleDesc.Count = 1;
        desc.Format = format;
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.BindFlags = bind;
        D3D11_SUBRESOURCE_DATA data{pixels, pitch, 0};
        ComPtr<ID3D11Texture2D> result;
        require(device->CreateTexture2D(&desc, pixels ? &data : nullptr, &result),
            "Allocate DLSS texture");
        return result;
    }
};

float halton(unsigned index, unsigned base) {
    float result = 0;
    float scale = 1;
    while (index > 0) {
        scale /= static_cast<float>(base);
        result += scale * static_cast<float>(index % base);
        index /= base;
    }
    return result - 0.5f;
}

void process(const uint8_t* rgb, const float* depth, unsigned count, uint8_t* result) {
    std::lock_guard<std::mutex> lock(ngx_lock);
    Graphics gpu;
    Ngx ngx;
    ngx.device = gpu.device.Get();
    const auto path = module_directory();
    if (!std::filesystem::is_regular_file(path / L"nvngx_dlss.dll")) {
        throw std::runtime_error("The NVIDIA DLSS runtime is missing beside the bridge.");
    }
    const auto cache = path / L"ngx-local";
    std::filesystem::create_directories(cache);
    const auto* search = path.c_str();
    NVSDK_NGX_FeatureCommonInfo info{};
    info.PathListInfo.Path = &search;
    info.PathListInfo.Length = 1;
    info.LoggingInfo.LoggingCallback = discard_log;
    info.LoggingInfo.DisableOtherLoggingSinks = true;
    // Use the local model. NGX feature updates require a separate opt-in call.
    require_ngx(NVSDK_NGX_D3D11_Init_with_ProjectID(project_id, NVSDK_NGX_ENGINE_TYPE_CUSTOM,
        "Kinectic DLSS local review 1", cache.c_str(), ngx.device, &info), "Initialize NVIDIA NGX");
    ngx.initialized = true;

    require_ngx(NVSDK_NGX_D3D11_GetCapabilityParameters(&ngx.params), "Read NGX capabilities");
    int available = 0;
    require_ngx(ngx.params->Get(NVSDK_NGX_Parameter_SuperSampling_Available, &available),
        "Query DLSS Super Resolution availability");
    if (available == 0) {
        int needs_driver = 0;
        ngx.params->Get(NVSDK_NGX_Parameter_SuperSampling_NeedsUpdatedDriver, &needs_driver);
        throw std::runtime_error(needs_driver ? "DLSS requests a newer NVIDIA driver."
            : "NGX did not expose DLSS Super Resolution on this device.");
    }

    unsigned optimal_w{}, optimal_h{}, max_w{}, max_h{}, min_w{}, min_h{};
    float sharpness{};
    require_ngx(NGX_DLSS_GET_OPTIMAL_SETTINGS(ngx.params, output_width, output_height,
        NVSDK_NGX_PerfQuality_Value_MaxPerf, &optimal_w, &optimal_h, &max_w, &max_h,
        &min_w, &min_h, &sharpness), "Read DLSS Performance settings");
    if (optimal_w != input_width || optimal_h != input_height) {
        throw std::runtime_error("The driver recommends a different DLSS input size for 4K.");
    }

    NVSDK_NGX_DLSS_Create_Params create{};
    create.Feature = {optimal_w, optimal_h, output_width, output_height, NVSDK_NGX_PerfQuality_Value_MaxPerf};
    create.InFeatureCreateFlags = NVSDK_NGX_DLSS_Feature_Flags_MVLowRes;
    require_ngx(NGX_D3D11_CREATE_DLSS_EXT(gpu.context.Get(), &ngx.feature, ngx.params, &create),
        "Create D3D11 DLSS Super Resolution");

    constexpr size_t input_pixels = static_cast<size_t>(input_width) * input_height;
    const auto color = gpu.texture(input_width, input_height, DXGI_FORMAT_R8G8B8A8_UNORM,
        D3D11_BIND_SHADER_RESOURCE);
    const auto depth_texture = gpu.texture(input_width, input_height, DXGI_FORMAT_R32_FLOAT,
        D3D11_BIND_SHADER_RESOURCE);
    // The review camera and mesh are stationary. Subpixel jitter is passed
    // separately below and is excluded from the low-resolution motion vectors.
    const std::vector<uint32_t> zero_mv(input_pixels);
    const auto motion = gpu.texture(input_width, input_height, DXGI_FORMAT_R16G16_FLOAT,
        D3D11_BIND_SHADER_RESOURCE, zero_mv.data(), input_width * sizeof(uint32_t));
    const auto output = gpu.texture(output_width, output_height, DXGI_FORMAT_R8G8B8A8_UNORM,
        D3D11_BIND_UNORDERED_ACCESS | D3D11_BIND_SHADER_RESOURCE);
    std::vector<uint8_t> rgba(input_pixels * 4, 255);

    for (unsigned i = 0; i < count; ++i) {
        const auto* colors = rgb + i * input_pixels * 3;
        const auto* depths = depth + i * input_pixels;
        for (size_t p = 0; p < input_pixels; ++p) {
            for (unsigned channel = 0; channel < 3; ++channel) {
                rgba[p * 4 + channel] = colors[p * 3 + channel];
            }
            if (!std::isfinite(depths[p]) || depths[p] < 0.f || depths[p] > 1.f) {
                throw std::runtime_error("DLSS depth samples must be finite and in the 0–1 D3D range.");
            }
        }
        gpu.context->UpdateSubresource(color.Get(), 0, nullptr, rgba.data(), input_width * 4, 0);
        gpu.context->UpdateSubresource(depth_texture.Get(), 0, nullptr, depths, input_width * sizeof(float), 0);

        NVSDK_NGX_D3D11_DLSS_Eval_Params evaluate{};
        evaluate.Feature.pInColor = color.Get();
        evaluate.Feature.pInOutput = output.Get();
        evaluate.pInDepth = depth_texture.Get();
        evaluate.pInMotionVectors = motion.Get();
        evaluate.InJitterOffsetX = halton(i + 1, 2);
        evaluate.InJitterOffsetY = halton(i + 1, 3);
        evaluate.InRenderSubrectDimensions = {input_width, input_height};
        evaluate.InReset = i == 0;
        require_ngx(NGX_D3D11_EVALUATE_DLSS_EXT(gpu.context.Get(), ngx.feature, ngx.params, &evaluate),
            "Evaluate D3D11 DLSS Super Resolution");
    }

    D3D11_TEXTURE2D_DESC desc{};
    output->GetDesc(&desc);
    desc.Usage = D3D11_USAGE_STAGING;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    desc.BindFlags = 0;
    ComPtr<ID3D11Texture2D> staging;
    require(gpu.device->CreateTexture2D(&desc, nullptr, &staging), "Allocate DLSS readback");
    gpu.context->CopyResource(staging.Get(), output.Get());
    D3D11_MAPPED_SUBRESOURCE mapped{};
    require(gpu.context->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &mapped), "Read DLSS output");
    for (unsigned row = 0; row < output_height; ++row) {
        const auto* source = static_cast<const uint8_t*>(mapped.pData) + row * mapped.RowPitch;
        auto* destination = result + static_cast<size_t>(row) * output_width * 3;
        for (unsigned x = 0; x < output_width; ++x) {
            std::copy_n(source + x * 4, 3, destination + x * 3);
        }
    }
    gpu.context->Unmap(staging.Get(), 0);
    require(gpu.device->GetDeviceRemovedReason(), "Check NVIDIA D3D11 device");
}

}

// Inputs are consecutive top-down RGB8 and D3D-depth frames. The caller
// provides a separate output buffer for 3840 x 2160 tightly packed RGB8.
extern "C" __declspec(dllexport) int kinectic_dlss_4k(const uint8_t* rgb8, const float* depth,
    unsigned width, unsigned height, unsigned count, uint8_t* out_rgb8,
    char* error, unsigned error_capacity) noexcept {
    if (error && error_capacity) error[0] = '\0';
    try {
        if (!rgb8 || !depth || !out_rgb8 || width != input_width || height != input_height
            || count == 0 || count > 16) {
            throw std::runtime_error("DLSS expects 1–16 packed 1920×1080 RGB and depth frames.");
        }
        process(rgb8, depth, count, out_rgb8);
        return 0;
    } catch (const std::exception& failure) {
        if (error && error_capacity) std::snprintf(error, error_capacity, "%s", failure.what());
    } catch (...) {
        if (error && error_capacity) std::snprintf(error, error_capacity, "Unknown DLSS bridge error.");
    }
    return 1;
}
