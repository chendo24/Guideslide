#ifndef GUIDESLIDE_CORE_H
#define GUIDESLIDE_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Opaque Rust core engine handle owned by the SwiftUI application.
typedef struct GsEngine GsEngine;

/// Invoked once per rendered RGBA8888 frame during MP4 export.
/// Return true to continue, or false to cancel.
typedef bool (*GsMp4FrameCallback)(
    void *ctx,
    const uint8_t *rgba_ptr,
    uint32_t width,
    uint32_t height,
    uint32_t frame_index,
    uint32_t total_frames
);

/// Invoked periodically for long-running tasks (AI install/rewrite, MP4 export, OTA updates).
typedef void (*GsProgressCallback)(
    void *ctx,
    float progress,
    const char *message
);

// Memory deallocation
void gs_free_string(char *ptr);
void gs_free_bytes(uint8_t *ptr, size_t len);

// Metadata & shared 20-language UI dictionary
char *gs_app_version(void);
char *gs_i18n_dictionary_json(void);
char *gs_ai_backend_label(void);

// Engine lifecycle & state
GsEngine *gs_engine_create(const char *os_locale);
void gs_engine_destroy(GsEngine *engine);
char *gs_engine_snapshot_json(GsEngine *engine);
char *gs_engine_dispatch_json(GsEngine *engine, const char *cmd_json);
char *gs_engine_replace_step_image_raw(
    GsEngine *engine,
    const char *step_id,
    const uint8_t *bytes_ptr,
    size_t bytes_len
);

// High-speed native image rendering (raw RGBA8888 zero-PNG-roundtrip + PNG/JPEG)
uint8_t *gs_engine_render_step_rgba(
    GsEngine *engine,
    const char *step_id,
    bool thumb,
    bool include_blur,
    uint32_t *out_w,
    uint32_t *out_h,
    size_t *out_len
);
uint8_t *gs_engine_render_step_png(
    GsEngine *engine,
    const char *step_id,
    bool thumb,
    bool include_blur,
    size_t *out_len
);
uint8_t *gs_engine_render_cover_jpeg(
    GsEngine *engine,
    const char *dir_name,
    size_t *out_len
);

// Exports (docx, pdf, pptx, html, guideslide)
char *gs_engine_export_document(
    GsEngine *engine,
    const char *format,
    const char *output_path,
    const char *profile_id
);

// MP4 hardware encoding support (Rust renders frames -> Swift AVAssetWriter encodes H.264)
char *gs_mp4_quality_spec_json(const char *quality);
char *gs_engine_render_mp4_frames(
    GsEngine *engine,
    const char *quality,
    float pace_secs,
    const char *profile_id,
    GsMp4FrameCallback frame_cb,
    GsProgressCallback progress_cb,
    void *ctx
);

// Built-in local AI & offline photo check
void gs_ai_reset_cancel(void);
void gs_ai_cancel(void);
bool gs_ai_is_cancelled(void);
char *gs_ai_install(
    const char *preset,
    GsProgressCallback progress_cb,
    void *ctx
);
char *gs_engine_ai_polish(
    GsEngine *engine,
    const char *single_step_id,
    const char *analyses_json,
    bool offline_only,
    GsProgressCallback progress_cb,
    void *ctx
);

// Open-source OTA updater (chendo24/Guideslide)
char *gs_updater_check(void);
void gs_updater_cancel(void);
char *gs_updater_download_and_open(
    const char *info_json,
    GsProgressCallback progress_cb,
    void *ctx
);

#ifdef __cplusplus
}
#endif

#endif /* GUIDESLIDE_CORE_H */
