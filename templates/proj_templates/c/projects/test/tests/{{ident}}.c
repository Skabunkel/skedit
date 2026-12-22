#include <stdio.h>

#define CHECK(x)                                            \
  if (!(x)) {                                               \
    fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #x); \
    return 1;                                               \
  }

int main(void) {
  CHECK(1 + 1 == 2);
  return 0;
}
