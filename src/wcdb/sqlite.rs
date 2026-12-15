//! 极薄的 SQLite 封装：Windows 调用系统 `winsqlite3.dll`，Ubuntu 运行时 dlopen `libsqlite3.so.0`。
//!
//! 只读：只用 `SQLITE_OPEN_READONLY` 打开解密后的缓存副本，绝不碰微信原库。

#![allow(non_snake_case)]

use std::ffi::{c_char, c_int, c_void, CString};
#[cfg(windows)]
use std::ffi::c_uchar;
use std::path::Path;
use std::ptr;

pub type Sqlite3 = c_void;
pub type Sqlite3Stmt = c_void;

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;

const SQLITE_INTEGER: c_int = 1;
const SQLITE_FLOAT: c_int = 2;
const SQLITE_TEXT: c_int = 3;
const SQLITE_BLOB: c_int = 4;

/// `SQLITE_TRANSIENT`：让 SQLite 自己复制绑定字符串。
const SQLITE_TRANSIENT: *const c_void = -1isize as *const c_void;

#[cfg(target_os = "linux")]
use super::sqlite_linux::*;

#[cfg(windows)]
#[cfg_attr(windows, link(name = "winsqlite3"))]
extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        db: *mut *mut Sqlite3,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut Sqlite3) -> c_int;
    fn sqlite3_errmsg(db: *mut Sqlite3) -> *const c_char;
    fn sqlite3_busy_timeout(db: *mut Sqlite3, ms: c_int) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut Sqlite3,
        sql: *const c_char,
        bytes: c_int,
        stmt: *mut *mut Sqlite3Stmt,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_finalize(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_reset(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_column_count(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_column_name(stmt: *mut Sqlite3Stmt, index: c_int) -> *const c_char;
    fn sqlite3_column_type(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, index: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut Sqlite3Stmt, index: c_int) -> f64;
    fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, index: c_int) -> *const c_uchar;
    fn sqlite3_column_bytes(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int;
    fn sqlite3_column_blob(stmt: *mut Sqlite3Stmt, index: c_int) -> *const c_void;
    fn sqlite3_bind_int64(stmt: *mut Sqlite3Stmt, index: c_int, value: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut Sqlite3Stmt, index: c_int, value: f64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut Sqlite3Stmt,
        index: c_int,
        value: *const c_char,
        bytes: c_int,
        destructor: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_blob(
        stmt: *mut Sqlite3Stmt,
        index: c_int,
        value: *const c_void,
        bytes: c_int,
        destructor: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_null(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int;
    fn sqlite3_changes(db: *mut Sqlite3) -> c_int;
    fn sqlite3_exec(
        db: *mut Sqlite3,
        sql: *const c_char,
        callback: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(value) => Some(*value),
            Value::Float(value) => Some(*value as i64),
            Value::Text(text) => text.trim().parse::<i64>().ok(),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Blob(bytes) => Some(bytes),
            Value::Text(text) => Some(text.as_bytes()),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct RowSet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

impl RowSet {
    pub fn get(&self, row: usize, column: &str) -> Option<&Value> {
        let index = self.columns.iter().position(|name| name == column)?;
        self.rows.get(row)?.get(index)
    }

    pub fn index_of(&self, column: &str) -> Option<usize> {
        self.columns.iter().position(|name| name == column)
    }
}

pub struct Db {
    handle: *mut Sqlite3,
}

unsafe impl Send for Db {}

fn cstring(text: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| format!("SQL 或路径包含 NUL 字符: {}", text))
}

impl Db {
    /// 只读打开（文件必须存在）。
    pub fn open_readonly(path: &Path) -> Result<Db, String> {
        #[cfg(target_os = "linux")]
        super::sqlite_linux::ensure_loaded()?;
        let text = path.to_string_lossy().to_string();
        let name = cstring(&text)?;
        let mut handle: *mut Sqlite3 = ptr::null_mut();
        let rc = unsafe {
            sqlite3_open_v2(
                name.as_ptr(),
                &mut handle,
                SQLITE_OPEN_READONLY,
                ptr::null(),
            )
        };
        if rc != SQLITE_OK || handle.is_null() {
            let message = if handle.is_null() {
                format!("sqlite3_open_v2 返回 {}", rc)
            } else {
                let text = unsafe { errmsg(handle) };
                unsafe { sqlite3_close_v2(handle) };
                text
            };
            return Err(format!("打开 {} 失败: {}", path.display(), message));
        }
        unsafe {
            sqlite3_busy_timeout(handle, 5_000);
        }
        Ok(Db { handle })
    }

    pub fn errmsg(&self) -> String {
        unsafe { errmsg(self.handle) }
    }

    fn prepare(&self, sql: &str) -> Result<Statement<'_>, String> {
        let text = cstring(sql)?;
        let mut stmt: *mut Sqlite3Stmt = ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(self.handle, text.as_ptr(), -1, &mut stmt, ptr::null_mut())
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(format!("{}（SQL: {}）", self.errmsg(), sql));
        }
        Ok(Statement {
            handle: stmt,
            _db: self,
        })
    }

    /// 执行查询并取回全部行。
    pub fn query(&self, sql: &str, params: &[Value]) -> Result<RowSet, String> {
        let mut statement = self.prepare(sql)?;
        statement.bind_all(params)?;
        let columns: Vec<String> = (0..statement.column_count())
            .map(|index| statement.column_name(index))
            .collect();
        let mut rows = Vec::new();
        while statement.step()? {
            let mut row = Vec::with_capacity(columns.len());
            for index in 0..columns.len() as c_int {
                row.push(statement.column_value(index));
            }
            rows.push(row);
        }
        Ok(RowSet { columns, rows })
    }

    /// 执行一条不返回结果的语句，返回受影响行数。
    pub fn exec(&self, sql: &str) -> Result<i32, String> {
        let text = cstring(sql)?;
        let rc = unsafe {
            sqlite3_exec(
                self.handle,
                text.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK {
            return Err(format!("{}（SQL: {}）", self.errmsg(), sql));
        }
        Ok(unsafe { sqlite3_changes(self.handle) })
    }

    /// 便捷：单值查询（第一行第一列）。
    pub fn scalar(&self, sql: &str, params: &[Value]) -> Result<Option<Value>, String> {
        let set = self.query(sql, params)?;
        Ok(set.rows.first().and_then(|row| row.first().cloned()))
    }
}

unsafe fn errmsg(db: *mut Sqlite3) -> String {
    let pointer = sqlite3_errmsg(db);
    if pointer.is_null() {
        return "未知 SQLite 错误".to_string();
    }
    std::ffi::CStr::from_ptr(pointer).to_string_lossy().to_string()
}

impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close_v2(self.handle);
        }
    }
}

struct Statement<'a> {
    handle: *mut Sqlite3Stmt,
    _db: &'a Db,
}

impl<'a> Statement<'a> {
    fn bind_all(&mut self, params: &[Value]) -> Result<(), String> {
        for (offset, value) in params.iter().enumerate() {
            let index = (offset + 1) as c_int;
            let rc = unsafe {
                match value {
                    Value::Null => sqlite3_bind_null(self.handle, index),
                    Value::Int(number) => sqlite3_bind_int64(self.handle, index, *number),
                    Value::Float(number) => sqlite3_bind_double(self.handle, index, *number),
                    Value::Text(text) => sqlite3_bind_text(
                        self.handle,
                        index,
                        text.as_ptr().cast::<c_char>(),
                        text.len() as c_int,
                        SQLITE_TRANSIENT,
                    ),
                    Value::Blob(bytes) => sqlite3_bind_blob(
                        self.handle,
                        index,
                        bytes.as_ptr().cast::<c_void>(),
                        bytes.len() as c_int,
                        SQLITE_TRANSIENT,
                    ),
                }
            };
            if rc != SQLITE_OK {
                return Err(format!("绑定第 {} 个参数失败 (rc={})", index, rc));
            }
        }
        Ok(())
    }

    fn step(&mut self) -> Result<bool, String> {
        match unsafe { sqlite3_step(self.handle) } {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            rc => Err(format!("sqlite3_step 返回 {}", rc)),
        }
    }

    fn column_count(&self) -> c_int {
        unsafe { sqlite3_column_count(self.handle) }
    }

    fn column_name(&self, index: c_int) -> String {
        let pointer = unsafe { sqlite3_column_name(self.handle, index) };
        if pointer.is_null() {
            return String::new();
        }
        unsafe { std::ffi::CStr::from_ptr(pointer) }
            .to_string_lossy()
            .to_string()
    }

    fn column_value(&self, index: c_int) -> Value {
        let kind = unsafe { sqlite3_column_type(self.handle, index) };
        match kind {
            SQLITE_INTEGER => Value::Int(unsafe { sqlite3_column_int64(self.handle, index) }),
            SQLITE_FLOAT => Value::Float(unsafe { sqlite3_column_double(self.handle, index) }),
            SQLITE_TEXT => {
                let pointer = unsafe { sqlite3_column_text(self.handle, index) };
                let length = unsafe { sqlite3_column_bytes(self.handle, index) };
                if pointer.is_null() || length <= 0 {
                    return Value::Text(String::new());
                }
                let slice = unsafe { std::slice::from_raw_parts(pointer, length as usize) };
                Value::Text(String::from_utf8_lossy(slice).to_string())
            }
            SQLITE_BLOB => {
                let pointer = unsafe { sqlite3_column_blob(self.handle, index) };
                let length = unsafe { sqlite3_column_bytes(self.handle, index) };
                if pointer.is_null() || length <= 0 {
                    return Value::Blob(Vec::new());
                }
                let slice = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), length as usize) };
                Value::Blob(slice.to_vec())
            }
            _ => Value::Null,
        }
    }
}

impl<'a> Drop for Statement<'a> {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn opens_system_sqlite_and_queries() {
        let dir = std::env::temp_dir().join("wechat-automation-sqlite-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("empty.db");
        // 空文件是合法的 SQLite 空库；只读打开后 `SELECT 1+1` 不需要任何磁盘结构。
        std::fs::File::create(&path)
            .and_then(|mut file| file.write_all(b""))
            .expect("创建空库文件");
        let db = Db::open_readonly(&path).expect("只读打开空库");
        let value = db.scalar("SELECT 1 + 1", &[]).expect("查询");
        assert_eq!(value, Some(Value::Int(2)));
    }

    #[test]
    fn missing_file_is_error() {
        let path = std::env::temp_dir().join("wechat-automation-not-exists-xyz.db");
        let _ = std::fs::remove_file(&path);
        assert!(Db::open_readonly(&path).is_err());
    }
}
