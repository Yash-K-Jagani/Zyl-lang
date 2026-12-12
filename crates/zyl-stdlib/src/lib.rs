//! zyl-stdlib: the standard library's Zyl sources, embedded and
//! loaded as synthetic `std::*` modules by the driver.
//!
//! Modules written in Zyl may only use `unsafe` through the documented
//! doors (`std::io` wraps the C runtime; the compiler intrinsics
//! behind `string`/`Vec`/`Map` live in the compiler).

/// Embedded Zyl sources keyed by module path segments.
pub fn sources() -> Vec<(Vec<String>, &'static str)> {
    vec![
        (
            vec!["std".to_string(), "io".to_string()],
            include_str!("io.zyl"),
        ),
        (
            vec!["std".to_string(), "json".to_string()],
            include_str!("json.zyl"),
        ),
        (
            vec!["std".to_string(), "mem".to_string()],
            include_str!("mem.zyl"),
        ),
        (
            vec!["std".to_string(), "sync".to_string()],
            include_str!("sync.zyl"),
        ),
        (
            vec!["std".to_string(), "thread".to_string()],
            include_str!("thread.zyl"),
        ),
        (
            vec!["std".to_string(), "rc".to_string()],
            include_str!("rc.zyl"),
        ),
        (
            vec!["std".to_string(), "set".to_string()],
            include_str!("set.zyl"),
        ),
        (
            vec!["std".to_string(), "deque".to_string()],
            include_str!("deque.zyl"),
        ),
        (
            vec!["std".to_string(), "env".to_string()],
            include_str!("env.zyl"),
        ),
        (
            vec!["std".to_string(), "fs".to_string()],
            include_str!("fs.zyl"),
        ),
        (
            vec!["std".to_string(), "process".to_string()],
            include_str!("process.zyl"),
        ),
        (
            vec!["std".to_string(), "hash".to_string()],
            include_str!("hash.zyl"),
        ),
    ]
}
