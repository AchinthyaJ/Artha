use std::ffi::{CStr, CString};
use std::os::raw::c_char;

#[no_mangle]
pub extern "C" fn hello(args_ptr: *const c_char) -> *mut c_char {
    let args_str = unsafe { CStr::from_ptr(args_ptr) }.to_string_lossy();
    
    let greeting = if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(&args_str) {
        if let Some(serde_json::Value::String(ref name)) = arr.first() {
            format!("Hello, {}!", name)
        } else {
            "Hello, guest!".to_string()
        }
    } else {
        "Hello, anonymous!".to_string()
    };

    let res = serde_json::to_string(&serde_json::Value::String(greeting)).unwrap_or_default();
    let c_res = CString::new(res).unwrap();
    c_res.into_raw()
}
