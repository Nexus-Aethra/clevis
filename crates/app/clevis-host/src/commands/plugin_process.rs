use clevis_abi::PLUGIN_PROCESS_ENTRY_SYMBOL;
use clevis_platform::library::NativeLibrary;
use std::ffi::CString;
use std::os::raw::c_char;
use std::path::Path;

/// Domain-neutral child-process entry: load one plugin library and call its
/// optional `clevis_plugin_process_entry` symbol without initializing any
/// kernel/profile/UI state. Plugins that need an isolated process (for example
/// worker groups) own their own spawning, sockets, tokens and supervision.
///
/// Returns the plugin process status code (`0` on success). The caller maps a
/// non-zero status directly to the host process exit code so plugin-specific
/// status codes are preserved. The `argv` passed to the plugin is
/// NULL-terminated (`argv[argc] == NULL`).
pub fn plugin_process(args: &[String]) -> Result<i32, String> {
    let Some(library_path) = args.first() else {
        return Err("usage: clevis-host plugin-process <plugin-library> [args...]".into());
    };
    let library = NativeLibrary::load_verified(Path::new(library_path), "")
        .map_err(|error| format!("load plugin process library {library_path}: {error}"))?;
    let entry: libloading::Symbol<clevis_abi::PluginProcessEntryFn> =
        unsafe { library.library().get(PLUGIN_PROCESS_ENTRY_SYMBOL) }.map_err(|error| {
            format!("plugin {library_path} does not export a plugin process entry: {error}")
        })?;
    let plugin_args = c_argv(&args[1..])?;
    let pointers = argv_pointers(&plugin_args);
    let status = unsafe { entry(plugin_args.len() as i32, pointers.as_ptr()) };
    Ok(status)
}

fn c_argv(args: &[String]) -> Result<Vec<CString>, String> {
    args.iter()
        .map(|arg| {
            CString::new(arg.as_str())
                .map_err(|_| format!("plugin process argument contains NUL: {arg}"))
        })
        .collect()
}

fn argv_pointers(args: &[CString]) -> Vec<*const c_char> {
    let mut pointers: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
    pointers.push(std::ptr::null());
    pointers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_library_argument_is_reported() {
        let error = plugin_process(&[]).unwrap_err();
        assert!(error.contains("usage: clevis-host plugin-process"));
    }

    #[test]
    fn argv_pointers_are_null_terminated() {
        let args = vec![CString::new("a").unwrap(), CString::new("b").unwrap()];
        let pointers = argv_pointers(&args);
        assert_eq!(pointers.len(), 3);
        assert!(!pointers[0].is_null());
        assert!(!pointers[1].is_null());
        assert!(pointers[2].is_null());
    }

    #[test]
    fn c_argv_rejects_nul_bytes_and_preserves_order() {
        assert!(c_argv(&["ok".into(), "bad\0arg".into()]).is_err());
        let args = c_argv(&["--socket".into(), "/tmp/b.sock".into()]).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0].to_str().unwrap(), "--socket");
        assert_eq!(args[1].to_str().unwrap(), "/tmp/b.sock");
    }
}
