//! Ubuntu：运行时 dlopen libsqlite3.so.0，保持与 Windows winsqlite3 相同的 C API 调用面。
//! SQLite 只打开解密后的只读缓存，不调用 sqlite3_key。

#![allow(non_snake_case)]

use std::ffi::{c_char, c_int, c_uchar, c_void};
use std::sync::OnceLock;

use super::sqlite::{Sqlite3, Sqlite3Stmt};
use crate::platform::linux::dl::DynamicLibrary;

type FOpenV2 =
    unsafe extern "C" fn(*const c_char, *mut *mut Sqlite3, c_int, *const c_char) -> c_int;
type FCloseV2 = unsafe extern "C" fn(*mut Sqlite3) -> c_int;
type FErrmsg = unsafe extern "C" fn(*mut Sqlite3) -> *const c_char;
type FBusyTimeout = unsafe extern "C" fn(*mut Sqlite3, c_int) -> c_int;
type FPrepareV2 = unsafe extern "C" fn(
    *mut Sqlite3,
    *const c_char,
    c_int,
    *mut *mut Sqlite3Stmt,
    *mut *const c_char,
) -> c_int;
type FStep = unsafe extern "C" fn(*mut Sqlite3Stmt) -> c_int;
type FFinalize = unsafe extern "C" fn(*mut Sqlite3Stmt) -> c_int;
type FReset = unsafe extern "C" fn(*mut Sqlite3Stmt) -> c_int;
type FColumnCount = unsafe extern "C" fn(*mut Sqlite3Stmt) -> c_int;
type FColumnName = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> *const c_char;
type FColumnType = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> c_int;
type FColumnInt64 = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> i64;
type FColumnDouble = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> f64;
type FColumnText = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> *const c_uchar;
type FColumnBytes = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> c_int;
type FColumnBlob = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> *const c_void;
type FBindInt64 = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int, i64) -> c_int;
type FBindDouble = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int, f64) -> c_int;
type FBindText =
    unsafe extern "C" fn(*mut Sqlite3Stmt, c_int, *const c_char, c_int, *const c_void) -> c_int;
type FBindBlob =
    unsafe extern "C" fn(*mut Sqlite3Stmt, c_int, *const c_void, c_int, *const c_void) -> c_int;
type FBindNull = unsafe extern "C" fn(*mut Sqlite3Stmt, c_int) -> c_int;
type FChanges = unsafe extern "C" fn(*mut Sqlite3) -> c_int;
type FExec = unsafe extern "C" fn(
    *mut Sqlite3,
    *const c_char,
    *const c_void,
    *mut c_void,
    *mut *mut c_char,
) -> c_int;

struct SqliteApi {
    // 必须比所有函数指针活得久：Drop 会 dlclose。
    _lib: DynamicLibrary,
    open_v2: FOpenV2,
    close_v2: FCloseV2,
    errmsg: FErrmsg,
    busy_timeout: FBusyTimeout,
    prepare_v2: FPrepareV2,
    step: FStep,
    finalize: FFinalize,
    reset: FReset,
    column_count: FColumnCount,
    column_name: FColumnName,
    column_type: FColumnType,
    column_int64: FColumnInt64,
    column_double: FColumnDouble,
    column_text: FColumnText,
    column_bytes: FColumnBytes,
    column_blob: FColumnBlob,
    bind_int64: FBindInt64,
    bind_double: FBindDouble,
    bind_text: FBindText,
    bind_blob: FBindBlob,
    bind_null: FBindNull,
    changes: FChanges,
    exec: FExec,
}

static API: OnceLock<Result<SqliteApi, String>> = OnceLock::new();
// 函数表与 dlopen 句柄在 OnceLock 中常驻，函数指针只读调用，可安全跨线程共享。
unsafe impl Send for SqliteApi {}
unsafe impl Sync for SqliteApi {}

fn load() -> Result<SqliteApi, String> {
    let lib = DynamicLibrary::open("libsqlite3.so.0")
        .map_err(|e| format!("{}（Ubuntu 可安装: sudo apt install libsqlite3-0）", e))?;
    fn symbol<T: Copy>(lib: &DynamicLibrary, name: &str) -> Result<T, String> {
        unsafe { lib.symbol::<T>(name) }
            .map_err(|e| format!("{}（Ubuntu 可安装: sudo apt install libsqlite3-0）", e))
    }
    Ok(SqliteApi {
        open_v2: symbol(&lib, "sqlite3_open_v2")?,
        close_v2: symbol(&lib, "sqlite3_close_v2")?,
        errmsg: symbol(&lib, "sqlite3_errmsg")?,
        busy_timeout: symbol(&lib, "sqlite3_busy_timeout")?,
        prepare_v2: symbol(&lib, "sqlite3_prepare_v2")?,
        step: symbol(&lib, "sqlite3_step")?,
        finalize: symbol(&lib, "sqlite3_finalize")?,
        reset: symbol(&lib, "sqlite3_reset")?,
        column_count: symbol(&lib, "sqlite3_column_count")?,
        column_name: symbol(&lib, "sqlite3_column_name")?,
        column_type: symbol(&lib, "sqlite3_column_type")?,
        column_int64: symbol(&lib, "sqlite3_column_int64")?,
        column_double: symbol(&lib, "sqlite3_column_double")?,
        column_text: symbol(&lib, "sqlite3_column_text")?,
        column_bytes: symbol(&lib, "sqlite3_column_bytes")?,
        column_blob: symbol(&lib, "sqlite3_column_blob")?,
        bind_int64: symbol(&lib, "sqlite3_bind_int64")?,
        bind_double: symbol(&lib, "sqlite3_bind_double")?,
        bind_text: symbol(&lib, "sqlite3_bind_text")?,
        bind_blob: symbol(&lib, "sqlite3_bind_blob")?,
        bind_null: symbol(&lib, "sqlite3_bind_null")?,
        changes: symbol(&lib, "sqlite3_changes")?,
        exec: symbol(&lib, "sqlite3_exec")?,
        _lib: lib,
    })
}

fn api() -> &'static SqliteApi {
    API.get_or_init(load)
        .as_ref()
        .expect("SQLite 应在打开数据库前通过 ensure_loaded 检查")
}

/// 在打开任何库之前调用：确保系统 libsqlite3 可用，并把缺库变成可执行的提示。
pub fn ensure_loaded() -> Result<(), String> {
    API.get_or_init(load)
        .as_ref()
        .map(|_| ())
        .map_err(|e| e.clone())
}

pub unsafe fn sqlite3_open_v2(
    filename: *const c_char,
    db: *mut *mut Sqlite3,
    flags: c_int,
    vfs: *const c_char,
) -> c_int {
    (api().open_v2)(filename, db, flags, vfs)
}
pub unsafe fn sqlite3_close_v2(db: *mut Sqlite3) -> c_int {
    (api().close_v2)(db)
}
pub unsafe fn sqlite3_errmsg(db: *mut Sqlite3) -> *const c_char {
    (api().errmsg)(db)
}
pub unsafe fn sqlite3_busy_timeout(db: *mut Sqlite3, ms: c_int) -> c_int {
    (api().busy_timeout)(db, ms)
}
pub unsafe fn sqlite3_prepare_v2(
    db: *mut Sqlite3,
    sql: *const c_char,
    bytes: c_int,
    stmt: *mut *mut Sqlite3Stmt,
    tail: *mut *const c_char,
) -> c_int {
    (api().prepare_v2)(db, sql, bytes, stmt, tail)
}
pub unsafe fn sqlite3_step(stmt: *mut Sqlite3Stmt) -> c_int {
    (api().step)(stmt)
}
pub unsafe fn sqlite3_finalize(stmt: *mut Sqlite3Stmt) -> c_int {
    (api().finalize)(stmt)
}
pub unsafe fn sqlite3_reset(stmt: *mut Sqlite3Stmt) -> c_int {
    (api().reset)(stmt)
}
pub unsafe fn sqlite3_column_count(stmt: *mut Sqlite3Stmt) -> c_int {
    (api().column_count)(stmt)
}
pub unsafe fn sqlite3_column_name(stmt: *mut Sqlite3Stmt, index: c_int) -> *const c_char {
    (api().column_name)(stmt, index)
}
pub unsafe fn sqlite3_column_type(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int {
    (api().column_type)(stmt, index)
}
pub unsafe fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, index: c_int) -> i64 {
    (api().column_int64)(stmt, index)
}
pub unsafe fn sqlite3_column_double(stmt: *mut Sqlite3Stmt, index: c_int) -> f64 {
    (api().column_double)(stmt, index)
}
pub unsafe fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, index: c_int) -> *const c_uchar {
    (api().column_text)(stmt, index)
}
pub unsafe fn sqlite3_column_bytes(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int {
    (api().column_bytes)(stmt, index)
}
pub unsafe fn sqlite3_column_blob(stmt: *mut Sqlite3Stmt, index: c_int) -> *const c_void {
    (api().column_blob)(stmt, index)
}
pub unsafe fn sqlite3_bind_int64(stmt: *mut Sqlite3Stmt, index: c_int, value: i64) -> c_int {
    (api().bind_int64)(stmt, index, value)
}
pub unsafe fn sqlite3_bind_double(stmt: *mut Sqlite3Stmt, index: c_int, value: f64) -> c_int {
    (api().bind_double)(stmt, index, value)
}
pub unsafe fn sqlite3_bind_text(
    stmt: *mut Sqlite3Stmt,
    index: c_int,
    value: *const c_char,
    bytes: c_int,
    destructor: *const c_void,
) -> c_int {
    (api().bind_text)(stmt, index, value, bytes, destructor)
}
pub unsafe fn sqlite3_bind_blob(
    stmt: *mut Sqlite3Stmt,
    index: c_int,
    value: *const c_void,
    bytes: c_int,
    destructor: *const c_void,
) -> c_int {
    (api().bind_blob)(stmt, index, value, bytes, destructor)
}
pub unsafe fn sqlite3_bind_null(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int {
    (api().bind_null)(stmt, index)
}
pub unsafe fn sqlite3_changes(db: *mut Sqlite3) -> c_int {
    (api().changes)(db)
}
pub unsafe fn sqlite3_exec(
    db: *mut Sqlite3,
    sql: *const c_char,
    callback: *const c_void,
    arg: *mut c_void,
    errmsg: *mut *mut c_char,
) -> c_int {
    (api().exec)(db, sql, callback, arg, errmsg)
}
