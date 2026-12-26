use super::AgiBuffer;
use agilang_database_agidb::MemorySession;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::{c_char, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};

static SESSIONS: Lazy<Mutex<HashMap<i64, MemorySession>>> = Lazy::new(Default::default);

/// # Safety
/// Both strings must be valid terminated inputs. The optional output must be
/// writable and released with agi_buffer_free. Returns a positive open handle,
/// zero for success, one for missing keys, or -1 for an error.
#[no_mangle]
pub unsafe extern "C" fn agi_memory_call(
    op: i64,
    handle: i64,
    key: *const c_char,
    value: *const c_char,
    output: *mut AgiBuffer,
) -> i64 {
    if key.is_null() || value.is_null() {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let key = unsafe { CStr::from_ptr(key) }.to_str().ok()?;
        let value = unsafe { CStr::from_ptr(value) }.to_str().ok()?;
        let mut sessions = SESSIONS.lock();
        if op == 0 {
            let db = MemorySession::open(key).ok()?;
            let id = super::next_compute_handle() as i64;
            sessions.insert(id, db);
            return Some(id);
        }
        if op == 8 {
            sessions.remove(&handle)?;
            return Some(0);
        }
        let db = sessions.get_mut(&handle)?;
        match db.apply(op, key, value).ok()? {
            Some(text) if !output.is_null() => {
                let mut bytes = text.into_bytes();
                bytes.push(0);
                unsafe { *output = AgiBuffer::from_vec(bytes) };
                Some(0)
            }
            None if op == 2 => Some(1),
            _ => Some(0),
        }
    }))
    .ok()
    .flatten()
    .unwrap_or(-1)
}
