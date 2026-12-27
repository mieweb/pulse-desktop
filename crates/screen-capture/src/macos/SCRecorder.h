//
//  SCRecorder.h
//  ScreenCaptureKit wrapper for Rust
//
//  Provides C API for ScreenCaptureKit + AVAssetWriter
//

#ifndef SCRecorder_h
#define SCRecorder_h

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

typedef struct { uint32_t x, y, width, height; } SCCaptureRegion;

#ifdef __cplusplus
extern "C" {
#endif

// Opaque recorder handle
typedef struct SCRecorder SCRecorder;

// Event callback
typedef void (*SCRecorderCallback)(int32_t event, void* user_data);

// Events
#define SC_EVENT_STARTED 0
#define SC_EVENT_STOPPED 1
#define SC_EVENT_ERROR   2
#define SC_EVENT_FRAME   3

// Returns the number of JPEG bytes copied, or zero when no preview is available.
size_t sc_preview_jpeg(uint32_t display_id, SCCaptureRegion region, uint8_t *buffer, size_t capacity);

bool sc_system_audio_available(void);
typedef enum : uint8_t {
    SCAudioOff = 0,
    SCAudioMicrophone = 1,
    SCAudioSystem = 2,
} SCAudioSource;

// Create a new recorder
// Returns NULL on failure
// audio_device_id: optional device unique ID (NULL for auto-select)
SCRecorder* sc_recorder_create(
    const char* output_path,
    const SCCaptureRegion* region,
    uint32_t fps,
    uint32_t quality,
    uint32_t display_id,
    SCAudioSource audio_source,
    const char* audio_device_id,
    bool capture_cursor,
    char* error,
    size_t error_size
);

// Start recording
// Returns 0 on success, non-zero on error
int32_t sc_recorder_start(SCRecorder* recorder);

// Synchronous on a worker. Serialize with start, stop and other pans.
// The display and crop dimensions must match the original region recording.
int32_t sc_recorder_pan(SCRecorder* recorder, uint32_t display_id, SCCaptureRegion region);

// Mark the release time even while a pan is in flight. Still call stop to finalize.
void sc_recorder_mark_stop(SCRecorder* recorder);

// Stop recording
// Returns 0 on success, non-zero on error
int32_t sc_recorder_stop(SCRecorder* recorder);

// Get recording duration in seconds
double sc_recorder_duration(SCRecorder* recorder);

// Free the recorder
void sc_recorder_free(SCRecorder* recorder);

// Set callback for events
void sc_recorder_set_callback(
    SCRecorder* recorder,
    SCRecorderCallback callback,
    void* user_data
);

// Get last error message (NULL if no error)
const char* sc_recorder_last_error(SCRecorder* recorder);

// Rust logging bridge functions
// These allow Objective-C code to log through Rust's log system
void rust_log_info(const char* msg);
void rust_log_debug(const char* msg);
void rust_log_warn(const char* msg);
void rust_log_error(const char* msg);

#ifdef __cplusplus
}
#endif

#endif /* SCRecorder_h */
