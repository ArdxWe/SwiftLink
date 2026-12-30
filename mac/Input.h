#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
uint64_t sl_grant(void);
void sl_end(uint64_t id);
bool sl_input(uint64_t id, const uint8_t *ptr, size_t len, bool moving);
