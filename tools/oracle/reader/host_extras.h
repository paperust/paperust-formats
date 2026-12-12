// What the image converters use of ESP-IDF beyond the stand-ins of reader-test: included at the
// end of its esp_heap_caps.h, freertos/task.h and Logging.h by CMakeLists.txt.
#pragma once

#include <algorithm>
#include <cstdint>
#include <cstdlib>

#ifndef MALLOC_CAP_SPIRAM
#define MALLOC_CAP_SPIRAM 0x400
#endif
#ifndef MALLOC_CAP_INTERNAL
#define MALLOC_CAP_INTERNAL 0x800
#endif

inline void* heap_caps_malloc(size_t size, uint32_t) { return std::malloc(size); }
inline void* heap_caps_calloc(size_t count, size_t size, uint32_t) { return std::calloc(count, size); }
inline void* heap_caps_aligned_alloc(size_t alignment, size_t size, uint32_t) {
  void* ptr = nullptr;
  return posix_memalign(&ptr, std::max(alignment, sizeof(void*)), size) == 0 ? ptr : nullptr;
}
inline void heap_caps_free(void* ptr) { std::free(ptr); }

#ifndef LOG_WRN
#define LOG_WRN(tag, ...) ((void)(tag))
#endif

#ifndef portSTACK_GROWTH
#define portSTACK_GROWTH (-1)
#endif
// A stack with room to spare, as esp_cpu.h of the unit tests reports it.
inline unsigned char* pxTaskGetStackStart(void*) { return reinterpret_cast<unsigned char*>(0x10000); }
inline unsigned int uxTaskGetStackHighWaterMark(void*) { return 4096; }
inline const char* pcTaskGetName(void*) { return "oracle"; }
