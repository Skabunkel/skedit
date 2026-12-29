#include <stdio.h> // why
// <- preproc
//       ^^^^^^^^^ string
//                 ^^^^^^ comment
#define MAX(a) ((a) + 1)
// <- preproc
//      ^^^ function
static size_t count(const char *s, my_t n) {
// <- keyword
//     ^^^^^^ type
//            ^^^^^ function
//                                 ^^^^ type
  printf("%5.2f\n", 1.5e-3f); char q = '"'; int x = 0xFFu;
//        ^^^^^ property
//             ^^ escape
//                  ^^^^^^^ number
//                                     ^^^ string
//                                                  ^^^^^ number
