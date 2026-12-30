#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
uint64_t sl_grant(void);
void sl_end(uint64_t id);
bool sl_input(uint64_t id, const uint8_t *ptr, size_t len, bool moving);

#ifdef SWIFTLINK_X264
#include <x264.h>
// The versioned x264_encoder_open macro is not imported into Swift.
static inline x264_t *sl_encoder(x264_param_t *p) { return x264_encoder_open(p); }
#endif
