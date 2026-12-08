#ifndef SONIC_FFI_H
#define SONIC_FFI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Status codes
#define SONIC_STATUS_OK 0
#define SONIC_STATUS_INVALID_ARGS 1
#define SONIC_STATUS_UNSUPPORTED_FORMAT 2
#define SONIC_STATUS_DECODE_ERROR 3
#define SONIC_STATUS_ENCODE_ERROR 4
#define SONIC_STATUS_NOT_IMPLEMENTED 5
#define SONIC_STATUS_INVALID_PRESET 6
#define SONIC_STATUS_INTERNAL_ERROR 7
#define SONIC_STATUS_INVALID_OUTPUT_FORMAT 8

// Presets for preset-based transcode APIs.
#define SONIC_PRESET_LOW 0
#define SONIC_PRESET_MEDIUM 1
#define SONIC_PRESET_HIGH 2
#define SONIC_PRESET_VERY_HIGH 3
#define SONIC_OUTPUT_AAC 0
#define SONIC_OUTPUT_MP3 1
#define SONIC_OUTPUT_M4A 2
#define SONIC_OUTPUT_OPUS 3

#define SONIC_INPUT_MP3 0
#define SONIC_INPUT_WAV 1
#define SONIC_INPUT_FLAC 2
#define SONIC_INPUT_M4A 3
#define SONIC_INPUT_AAC 4
#define SONIC_INPUT_OGG 5
#define SONIC_INPUT_OPUS 6
#define SONIC_INPUT_AIFF 7

#define SONIC_CAP_INPUT_MP3 (1u << 0)
#define SONIC_CAP_INPUT_WAV (1u << 1)
#define SONIC_CAP_INPUT_FLAC (1u << 2)
#define SONIC_CAP_INPUT_M4A (1u << 3)
#define SONIC_CAP_INPUT_AAC (1u << 4)
#define SONIC_CAP_INPUT_OGG (1u << 5)
#define SONIC_CAP_INPUT_OPUS (1u << 6)
#define SONIC_CAP_INPUT_AIFF (1u << 7)
#define SONIC_CAP_OUTPUT_AAC (1u << 8)
#define SONIC_CAP_OUTPUT_MP3 (1u << 9)
#define SONIC_CAP_OUTPUT_M4A (1u << 10)
#define SONIC_CAP_OUTPUT_OPUS (1u << 11)
#define SONIC_CAP_AAC_FDK (1u << 16)


typedef struct SonicAudioInfo {
    uint32_t input_format;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t bits_per_sample;
    uint64_t duration_ms;
    uint64_t total_samples_per_channel;
    uint32_t has_metadata;
    uint32_t has_artwork;
} SonicAudioInfo;

typedef struct SonicBuffer {
    uint8_t* ptr;
    size_t len;
    size_t cap;
} SonicBuffer;

typedef struct SonicTranscodeOptions {
    uint32_t output_format;
    uint32_t preset;
    // Set to 0 to use preset. Set > 0 to override preset with an explicit bitrate.
    uint32_t bitrate_kbps;
    uint32_t reserved;
} SonicTranscodeOptions;

typedef struct SonicBatchOptions {
    SonicTranscodeOptions transcode;
    // Set to 0 to use Sonic's default worker count. Set > 0 to choose explicitly.
    uint32_t workers;
    uint32_t reserved;
} SonicBatchOptions;

typedef struct SonicBatchResult {
    uint64_t files_total;
    uint64_t files_completed;
    uint64_t files_failed;
    uint64_t input_bytes;
    uint64_t output_bytes;
    uint32_t workers_used;
} SonicBatchResult;

typedef struct SonicCapabilities {
    uint32_t abi_version;
    uint32_t input_formats;
    uint32_t output_formats;
    uint32_t features;
    uint32_t preset_count;
} SonicCapabilities;

// Transcodes MP3 bytes to AAC bytes.
//
// - input_ptr/input_len: input MP3 data
// - preset: SONIC_PRESET_LOW or SONIC_PRESET_MEDIUM
// - out_data_ptr/out_data_len/out_data_cap: allocated output buffer on success
// - out_error: optional allocated C string on error (nullable)
//
// Memory ownership:
// - Free out_data_ptr with sonic_free_buffer(out_data_ptr, out_data_len, out_data_cap)
// - Free out_error with sonic_free_c_string(out_error)
int32_t sonic_transcode_mp3_to_aac(
    const uint8_t* input_ptr,
    size_t input_len,
    uint32_t preset,
    uint8_t** out_data_ptr,
    size_t* out_data_len,
    size_t* out_data_cap,
    char** out_error
);

// Generic transcode API supporting MP3/WAV/FLAC input and AAC/MP3/M4A output.
int32_t sonic_transcode_to_format(
    const uint8_t* input_ptr,
    size_t input_len,
    uint32_t preset,
    uint32_t output_format,
    uint8_t** out_data_ptr,
    size_t* out_data_len,
    size_t* out_data_cap,
    char** out_error
);

// Generic buffer transcode API with an explicit bitrate in kbps.
int32_t sonic_transcode_to_format_with_bitrate(
    const uint8_t* input_ptr,
    size_t input_len,
    uint32_t bitrate_kbps,
    uint32_t output_format,
    uint8_t** out_data_ptr,
    size_t* out_data_len,
    size_t* out_data_cap,
    char** out_error
);

// Recommended options-based buffer API. If options is NULL, Sonic uses default options.
int32_t sonic_transcode(
    const uint8_t* input_ptr,
    size_t input_len,
    const SonicTranscodeOptions* options,
    SonicBuffer* out_buffer,
    char** out_error
);

SonicTranscodeOptions sonic_default_transcode_options(void);
SonicBatchOptions sonic_default_batch_options(void);

// Compatibility helper: transcodes an MP3 file path to an AAC file path.
int32_t sonic_transcode_mp3_file_to_aac_file(
    const char* input_path,
    uint32_t preset,
    const char* output_path,
    char** out_error
);

// Generic file transcode API supporting MP3/WAV/FLAC input and AAC/MP3/M4A output.
int32_t sonic_transcode_file_to_format(
    const char* input_path,
    uint32_t preset,
    uint32_t output_format,
    const char* output_path,
    char** out_error
);

// Generic file transcode API with an explicit bitrate in kbps.
int32_t sonic_transcode_file_to_format_with_bitrate(
    const char* input_path,
    uint32_t bitrate_kbps,
    uint32_t output_format,
    const char* output_path,
    char** out_error
);

// Recommended options-based file API. If options is NULL, Sonic uses default options.
int32_t sonic_transcode_file(
    const char* input_path,
    const SonicTranscodeOptions* options,
    const char* output_path,
    char** out_error
);

// Transcodes all supported audio files under input_dir into output_dir.
// Preserves relative folder structure and writes files with the selected output extension.
int32_t sonic_transcode_directory(
    const char* input_dir,
    const char* output_dir,
    const SonicBatchOptions* options,
    SonicBatchResult* out_result,
    char** out_error
);

// Probes audio properties without transcoding.
int32_t sonic_probe_audio(
    const uint8_t* input_ptr,
    size_t input_len,
    SonicAudioInfo* out_info,
    char** out_error
);

SonicCapabilities sonic_get_capabilities(void);
void sonic_free_buffer(uint8_t* ptr, size_t len, size_t cap);
void sonic_free_output_buffer(SonicBuffer* buffer);
void sonic_free_c_string(char* ptr);
uint32_t sonic_ffi_abi_version(void);

#ifdef __cplusplus
}
#endif

#endif
