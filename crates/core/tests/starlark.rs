use skedit_core::starlark::{BuildFile, format};

fn file(text: &str) -> BuildFile {
    BuildFile::parse(text).unwrap()
}

fn add(text: &str, attr: &str, value: &str) -> String {
    let mut f = file(text);
    f.add_to_list("x", attr, value).unwrap();
    f.text().to_string()
}

fn remove(text: &str, attr: &str, value: &str) -> String {
    let mut f = file(text);
    f.remove_from_list("x", attr, &|v| v == value).unwrap();
    f.text().to_string()
}

#[test]
fn adding_touches_only_the_list() {
    let before = "# hi\nweird(  name='x',   other = 1)\n\nlib(\n    name = \"x2\",\n)\n\nlib(\n    name = \"y\",\n    srcs = [\"a.c\"],   # keep me\n    odd   =   3,\n)\n";
    let mut f = file(before);
    f.add_to_list("y", "srcs", "b.c").unwrap();
    assert_eq!(f.text(), before.replace("[\"a.c\"]", "[\"a.c\", \"b.c\"]"));
}

#[test]
fn long_lists_break_one_per_line() {
    let before = "lib(\n    name = \"x\",\n    srcs = [\"src/one_long_name.c\", \"src/two_long_name.c\"],\n)\n";
    assert_eq!(
        add(before, "srcs", "src/zero_long_name.c"),
        "lib(\n    name = \"x\",\n    srcs = [\n        \"src/one_long_name.c\",\n        \"src/two_long_name.c\",\n        \"src/zero_long_name.c\",\n    ],\n)\n"
    );
}

#[test]
fn sorted_lists_stay_sorted_and_broken_lists_stay_broken() {
    let before = "lib(\n    name = \"x\",\n    srcs = [\n        \"a.c\",  # first\n        # about c\n        \"c.c\",\n    ],\n)\n";
    assert_eq!(
        add(before, "srcs", "b.c"),
        before.replace("        # about c\n", "        \"b.c\",\n        # about c\n")
    );
}

#[test]
fn missing_attributes_go_where_people_expect_them() {
    let before = "lib(\n    name = \"x\",\n    visibility = [\"PUBLIC\"],\n)\n";
    let mut f = file(before);
    f.add_to_list("x", "deps", ":y").unwrap();
    f.add_to_list("x", "srcs", "a.c").unwrap();
    assert_eq!(
        f.text(),
        "lib(\n    name = \"x\",\n    srcs = [\"a.c\"],\n    deps = [\":y\"],\n    visibility = [\"PUBLIC\"],\n)\n"
    );
}

#[test]
fn computed_values_are_added_beside_not_replaced() {
    let glob = "lib(\n    name = \"x\",\n    srcs = glob([\"src/*.c\"]),\n)\n";
    let added = add(glob, "srcs", "gen/a.c");
    assert_eq!(added, glob.replace("]),", "]) + [\"gen/a.c\"],"));
    assert_eq!(remove(&added, "srcs", "gen/a.c"), glob);

    let var = "S = [\"a.c\"]\n\nlib(\n    name = \"x\",\n    srcs = S,\n)\n";
    assert_eq!(add(var, "srcs", "b.c"), var.replace("srcs = S,", "srcs = S + [\"b.c\"],"));
    assert_eq!(remove(var, "srcs", "a.c"), var.replace("[\"a.c\"]", "[]"));
}

#[test]
fn dict_attributes_are_keyed_by_file_name() {
    let before = "lib(\n    name = \"x\",\n    hdrs = {\"a.h\": \"inc/a.h\"},\n)\n";
    let after = add(before, "hdrs", "inc/b.h");
    assert!(after.contains("{\"a.h\": \"inc/a.h\", \"b.h\": \"inc/b.h\"}"), "{after}");
    let mut f = file(&after);
    f.replace_in_list("x", "hdrs", &|v| (v == "inc/b.h").then(|| "inc/c.h".into())).unwrap();
    assert!(f.text().contains("\"c.h\": \"inc/c.h\""), "{}", f.text());
}

#[test]
fn values_see_through_plus_select_and_variables() {
    let f = file(
        "V = [\"v.c\"]\nlib(name = \"x\", srcs = V + [\"a.c\"] + select({\"//c:l\": [\"l.c\"], \"DEFAULT\": []}) + glob([\"*.c\"], exclude = [\"z.c\"]), n = f(1))\n",
    );
    let r = f.rule("x").unwrap();
    let v = r.values("srcs");
    assert_eq!(v.strings, ["v.c", "a.c", "l.c"]);
    assert_eq!(v.globs[0].exclude, ["z.c"]);
    assert!(!v.computed);
    assert!(r.values("n").computed);
    assert_eq!(r.line(), 2);
}

#[test]
fn globs_learn_to_skip_files() {
    let mut f = file("lib(\n    name = \"x\",\n    srcs = glob([\"*.c\"]),\n)\n");
    f.exclude_from_globs("x", "srcs", "a.c").unwrap();
    f.exclude_from_globs("x", "srcs", "b.c").unwrap();
    assert!(f.text().contains("glob([\"*.c\"], exclude = [\"a.c\", \"b.c\"])"), "{}", f.text());
}

#[test]
fn rules_come_and_go_cleanly() {
    let one = "# top\n\nlib(\n    name = \"a\",\n)\n";
    let mut f = file(one);
    f.append("# about b\nlib(\n    name = \"b\",\n)\n").unwrap();
    assert_eq!(f.text(), format!("{one}\n# about b\nlib(\n    name = \"b\",\n)\n"));
    assert!(f.remove_rule("b").unwrap());
    assert_eq!(f.text(), one);
    assert!(!f.remove_rule("b").unwrap());
}

#[test]
fn loads_are_merged() {
    let mut f = file("# license\n\nlib(name = \"a\")\n");
    f.ensure_load("//d:defs.bzl", "one").unwrap();
    f.ensure_load("//d:defs.bzl", "two").unwrap();
    f.ensure_load("//d:defs.bzl", "one").unwrap();
    f.ensure_load("//e:defs.bzl", "three").unwrap();
    assert_eq!(
        f.text(),
        "# license\n\nload(\"//d:defs.bzl\", \"one\", \"two\")\nload(\"//e:defs.bzl\", \"three\")\n\nlib(name = \"a\")\n"
    );
}

#[test]
fn format_cleans_up_without_losing_anything() {
    let messy = "load( '//a:b.bzl' , 'c' )\nlib(name=\"x\",srcs=[\"a\",\n\"b\"], # why\n deps=[ # odd\n \":y\"],\n # last\n)\nV=[\n1,2,]\ndef f(a):\n    # body\n    return [x for x in a]\n\n\n\n\nt = (1,)\n";
    let want = "load('//a:b.bzl', 'c')\n\nlib(\n    name = \"x\",\n    srcs = [\"a\", \"b\"],  # why\n    deps = [\n        # odd\n        \":y\",\n    ],\n    # last\n)\n\nV = [\n    1,\n    2,\n]\n\ndef f(a):\n    # body\n    return [x for x in a]\n\n\nt = (1,)\n";
    let got = format(messy).unwrap();
    assert_eq!(got, want.replace("\n\n\nt =", "\n\nt ="));
    assert_eq!(format(&got).unwrap(), got, "formatting twice changes nothing");
}

#[test]
fn format_leaves_unusual_code_alone() {
    for odd in [
        "x = 1 if a else 2\n",
        "a, b = 1, 2\n",
        "f(\"\"\"multi\n  line\"\"\")\n",
        "x = {k: v for k, v in d.items()}\n",
        "x = a.b(c)[0].d(e = not f)\n",
        "x = \"%s\" % y\n",
        "if a:\n    b()\nelse:\n    c()\n",
        "f(*args, **kwargs)\n",
        "x = (1 + 2)\n",
        "",
    ] {
        assert_eq!(format(odd).unwrap(), odd);
    }
}

#[test]
fn mistakes_are_reported_where_they_are() {
    let err = |t: &str| BuildFile::parse(t).unwrap_err().to_string();
    assert_eq!(
        err("lib(\n    name = \"x\"\n    srcs = [],\n)\n"),
        "3:5: expected `,` or `)`, found `srcs`"
    );
    assert_eq!(err("lib(\n    srcs = [\"a\",\n)\n"), "3:1: expected `]`, found `)`");
    assert_eq!(err("lib(name = \"x)\n"), "1:12: string is never closed");
    assert_eq!(err("lib(\n"), "1:4: `(` is never closed");
}
