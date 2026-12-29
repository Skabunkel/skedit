use std::fmt; // why
// <- keyword
//  ^^^ text
//       ^^^ text
//            ^^^^^^ comment
#[derive(Clone, Debug)]
// <- preproc
//       ^^^^^ preproc
pub struct Point<'a> { name: &'a str }
//         ^^^^^ type
//               ^^ constant
//                               ^^^ type
/* one /* two */ still */ const MAX: u32 = 0xff_u32;
// <- comment
//                 ^^^^^ comment
//                              ^^^ constant
//                                         ^^^^^^^^ number
fn r#type(c: char) -> bool { c == '\'' || c == '"' }
// ^^^^^^ function
//                                ^^^^ string
//                                             ^^^ string
let s = r#"a "quoted" \n one"#; let t = b"\x00{}";
//      ^^^^^^^^^^^^^^^^^^^^^^ string
//                              ^^^ keyword
//                                        ^^^^ escape
let u = "a {name:>5} {{x}} \u{1F600}
//         ^^^^^^^^^ property
//                   ^^^^^ string
//                         ^^^^^^^^^ escape
    more"; println!("{}", a != b); Some(1..2); f::<u8>(1.5e-3);
//  ^^^^ string
//         ^^^^^^^^ macro
//                                 ^^^^ type
//                                      ^ number
//                                       ^^ punct
//                                             ^ function
//                                                     ^^^^^^ number
