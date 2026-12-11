//! Host addresses of the `zyl-runtime` C-ABI surface, for ORC JIT absolute symbols.
//! (The driver links the runtime without its `crt-main` feature: the
//! JIT program supplies its own `zyl_main` entry in its dylib.)

#[cfg(windows)]
unsafe extern "C" {
    // Provided by libgcc already linked into this binary; JIT'd Windows
    // frames probe their stacks through it. MinGW's libgcc exports the
    // symbol with a leading underscore (`___chkstk_ms`).
    #[link_name = "___chkstk_ms"]
    fn chkstk_ms();
}

pub fn runtime_symbols() -> Vec<(&'static str, usize)> {
    let mut symbols = vec![
        ("zyl_alloc", zyl_runtime::zyl_alloc as *const () as usize),
        (
            "zyl_arena_alloc",
            zyl_runtime::zyl_arena_alloc as *const () as usize,
        ),
        (
            "zyl_arena_free",
            zyl_runtime::zyl_arena_free as *const () as usize,
        ),
        (
            "zyl_arena_new",
            zyl_runtime::zyl_arena_new as *const () as usize,
        ),
        (
            "zyl_atomic_cas_i64",
            zyl_runtime::zyl_atomic_cas_i64 as *const () as usize,
        ),
        (
            "zyl_atomic_fetch_add_i64",
            zyl_runtime::zyl_atomic_fetch_add_i64 as *const () as usize,
        ),
        (
            "zyl_atomic_load_i64",
            zyl_runtime::zyl_atomic_load_i64 as *const () as usize,
        ),
        (
            "zyl_atomic_store_i64",
            zyl_runtime::zyl_atomic_store_i64 as *const () as usize,
        ),
        (
            "zyl_bytes_cmp",
            zyl_runtime::zyl_bytes_cmp as *const () as usize,
        ),
        (
            "zyl_bytes_eq",
            zyl_runtime::zyl_bytes_eq as *const () as usize,
        ),
        (
            "zyl_channel_close",
            zyl_runtime::zyl_channel_close as *const () as usize,
        ),
        (
            "zyl_channel_new",
            zyl_runtime::zyl_channel_new as *const () as usize,
        ),
        (
            "zyl_channel_recv",
            zyl_runtime::zyl_channel_recv as *const () as usize,
        ),
        (
            "zyl_channel_release",
            zyl_runtime::zyl_channel_release as *const () as usize,
        ),
        (
            "zyl_channel_send",
            zyl_runtime::zyl_channel_send as *const () as usize,
        ),
        (
            "zyl_cstr_len",
            zyl_runtime::zyl_cstr_len as *const () as usize,
        ),
        (
            "zyl_eprint_int",
            zyl_runtime::zyl_eprint_int as *const () as usize,
        ),
        (
            "zyl_eprint_str",
            zyl_runtime::zyl_eprint_str as *const () as usize,
        ),
        ("zyl_flush", zyl_runtime::zyl_flush as *const () as usize),
        (
            "zyl_format_bool",
            zyl_runtime::zyl_format_bool as *const () as usize,
        ),
        (
            "zyl_format_char",
            zyl_runtime::zyl_format_char as *const () as usize,
        ),
        (
            "zyl_format_float",
            zyl_runtime::zyl_format_float as *const () as usize,
        ),
        (
            "zyl_format_int",
            zyl_runtime::zyl_format_int as *const () as usize,
        ),
        (
            "zyl_format_uint",
            zyl_runtime::zyl_format_uint as *const () as usize,
        ),
        ("zyl_free", zyl_runtime::zyl_free as *const () as usize),
        (
            "zyl_map_get",
            zyl_runtime::zyl_map_get as *const () as usize,
        ),
        (
            "zyl_map_insert",
            zyl_runtime::zyl_map_insert as *const () as usize,
        ),
        (
            "zyl_map_remove",
            zyl_runtime::zyl_map_remove as *const () as usize,
        ),
        ("zyl_memcpy", zyl_runtime::zyl_memcpy as *const () as usize),
        (
            "zyl_mutex_destroy",
            zyl_runtime::zyl_mutex_destroy as *const () as usize,
        ),
        (
            "zyl_mutex_lock",
            zyl_runtime::zyl_mutex_lock as *const () as usize,
        ),
        (
            "zyl_mutex_new",
            zyl_runtime::zyl_mutex_new as *const () as usize,
        ),
        (
            "zyl_mutex_unlock",
            zyl_runtime::zyl_mutex_unlock as *const () as usize,
        ),
        ("zyl_panic", zyl_runtime::zyl_panic as *const () as usize),
        (
            "zyl_panic_bounds",
            zyl_runtime::zyl_panic_bounds as *const () as usize,
        ),
        (
            "zyl_print_bool",
            zyl_runtime::zyl_print_bool as *const () as usize,
        ),
        (
            "zyl_print_char",
            zyl_runtime::zyl_print_char as *const () as usize,
        ),
        (
            "zyl_print_float",
            zyl_runtime::zyl_print_float as *const () as usize,
        ),
        (
            "zyl_print_int",
            zyl_runtime::zyl_print_int as *const () as usize,
        ),
        (
            "zyl_print_newline",
            zyl_runtime::zyl_print_newline as *const () as usize,
        ),
        (
            "zyl_print_str",
            zyl_runtime::zyl_print_str as *const () as usize,
        ),
        (
            "zyl_print_uint",
            zyl_runtime::zyl_print_uint as *const () as usize,
        ),
        (
            "zyl_read_bytes",
            zyl_runtime::zyl_read_bytes as *const () as usize,
        ),
        (
            "zyl_read_ints",
            zyl_runtime::zyl_read_ints as *const () as usize,
        ),
        (
            "zyl_read_line",
            zyl_runtime::zyl_read_line as *const () as usize,
        ),
        (
            "zyl_read_text",
            zyl_runtime::zyl_read_text as *const () as usize,
        ),
        (
            "zyl_rwlock_destroy",
            zyl_runtime::zyl_rwlock_destroy as *const () as usize,
        ),
        (
            "zyl_rwlock_new",
            zyl_runtime::zyl_rwlock_new as *const () as usize,
        ),
        (
            "zyl_rwlock_read_lock",
            zyl_runtime::zyl_rwlock_read_lock as *const () as usize,
        ),
        (
            "zyl_rwlock_read_unlock",
            zyl_runtime::zyl_rwlock_read_unlock as *const () as usize,
        ),
        (
            "zyl_rwlock_write_lock",
            zyl_runtime::zyl_rwlock_write_lock as *const () as usize,
        ),
        (
            "zyl_rwlock_write_unlock",
            zyl_runtime::zyl_rwlock_write_unlock as *const () as usize,
        ),
        (
            "zyl_str_chars",
            zyl_runtime::zyl_str_chars as *const () as usize,
        ),
        (
            "zyl_str_find",
            zyl_runtime::zyl_str_find as *const () as usize,
        ),
        (
            "zyl_str_from_bytes",
            zyl_runtime::zyl_str_from_bytes as *const () as usize,
        ),
        (
            "zyl_str_push_char",
            zyl_runtime::zyl_str_push_char as *const () as usize,
        ),
        (
            "zyl_str_push_str",
            zyl_runtime::zyl_str_push_str as *const () as usize,
        ),
        (
            "zyl_str_replace",
            zyl_runtime::zyl_str_replace as *const () as usize,
        ),
        (
            "zyl_str_split",
            zyl_runtime::zyl_str_split as *const () as usize,
        ),
        (
            "zyl_str_trim",
            zyl_runtime::zyl_str_trim as *const () as usize,
        ),
        (
            "zyl_thread_join",
            zyl_runtime::zyl_thread_join as *const () as usize,
        ),
        (
            "zyl_thread_spawn",
            zyl_runtime::zyl_thread_spawn as *const () as usize,
        ),
        (
            "zyl_vec_ensure",
            zyl_runtime::zyl_vec_ensure as *const () as usize,
        ),
        (
            "zyl_vec_free",
            zyl_runtime::zyl_vec_free as *const () as usize,
        ),
        (
            "zyl_vec_sort",
            zyl_runtime::zyl_vec_sort as *const () as usize,
        ),
        (
            "zyl_vec_sort_ctx",
            zyl_runtime::zyl_vec_sort_ctx as *const () as usize,
        ),
    ];
    #[cfg(windows)]
    symbols.push(("__chkstk_ms", chkstk_ms as *const () as usize));
    #[cfg(windows)]
    symbols.push(("___chkstk_ms", chkstk_ms as *const () as usize));
    symbols
}
