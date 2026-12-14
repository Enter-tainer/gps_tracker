#ifndef GPSL0_FFI_H
#define GPSL0_FFI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

uint8_t *gpsl0_decode(const uint8_t *bytes_ptr, uint32_t bytes_len);
uint8_t *gpsl0_inspect_header(const uint8_t *bytes_ptr, uint32_t bytes_len);
void gpsl0_free_result(uint8_t *ptr);

#ifdef __cplusplus
}
#endif

#endif
