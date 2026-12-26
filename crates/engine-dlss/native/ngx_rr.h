#pragma once
#include <nvsdk_ngx_helpers_dlssd_vk.h>

// Bridge and Frame are owned by the common upscaler. The matrices are borrowed
// only during recording. The Rust caller retains every image through completion.
struct CameraMatrices {
    float world_to_view[16];
    float view_to_clip[16];
};

static NVSDK_NGX_Result create_rr(Bridge& b, VkCommandBuffer cmd, int quality) {
    NVSDK_NGX_DLSSD_Create_Params create{};
    create.InWidth = b.width;
    create.InHeight = b.height;
    create.InTargetWidth = b.output_width;
    create.InTargetHeight = b.output_height;
    create.InPerfQualityValue = static_cast<NVSDK_NGX_PerfQuality_Value>(quality);
    create.InDenoiseMode = NVSDK_NGX_DLSS_Denoise_Mode_DLUnified;
    create.InRoughnessMode = NVSDK_NGX_DLSS_Roughness_Mode_Packed;
    create.InUseHWDepth = NVSDK_NGX_DLSS_Depth_Type_HW;
    create.InFeatureCreateFlags = NVSDK_NGX_DLSS_Feature_Flags_IsHDR |
        NVSDK_NGX_DLSS_Feature_Flags_MVLowRes | NVSDK_NGX_DLSS_Feature_Flags_AutoExposure;
    return NGX_VULKAN_CREATE_DLSSD_EXT1(b.device, cmd, 1, 1, &b.feature, b.params, &create);
}

static uint32_t evaluate_rr(Bridge& b, VkCommandBuffer cmd, NVSDK_NGX_Resource_VK* images,
                            const Frame& frame, CameraMatrices camera) {
    NVSDK_NGX_VK_DLSSD_Eval_Params eval{};
    eval.pInColor = &images[0];
    eval.pInDepth = &images[1];
    eval.pInMotionVectors = &images[2];
    eval.pInOutput = &images[3];
    eval.pInDiffuseAlbedo = &images[4];
    eval.pInSpecularAlbedo = &images[5];
    eval.pInNormals = &images[6];
    eval.pInWorldToViewMatrix = camera.world_to_view;
    eval.pInViewToClipMatrix = camera.view_to_clip;
    eval.InJitterOffsetX = frame.jitter_x;
    eval.InJitterOffsetY = frame.jitter_y;
    eval.InMVScaleX = frame.motion_x;
    eval.InMVScaleY = frame.motion_y;
    eval.InFrameTimeDeltaInMsec = frame.delta_ms;
    eval.InReset = frame.reset != 0;
    eval.InPreExposure = 1.f;
    eval.InExposureScale = 1.f;
    eval.InRenderSubrectDimensions.Width = b.width;
    eval.InRenderSubrectDimensions.Height = b.height;
    const auto result = NGX_VULKAN_EVALUATE_DLSSD_EXT(cmd, b.feature, b.params, &eval);
    if (NVSDK_NGX_FAILED(result)) return result;
    b.last_rr_reset = eval.InReset;
    return 0;
}
