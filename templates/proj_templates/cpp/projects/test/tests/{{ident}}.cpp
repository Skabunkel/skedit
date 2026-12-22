#include <iostream>

#define CHECK(x)                                                 \
  if (!(x)) {                                                    \
    std::cerr << __FILE__ << ":" << __LINE__ << ": " #x << "\n"; \
    return 1;                                                    \
  }

int main() {
  CHECK(1 + 1 == 2);
}
