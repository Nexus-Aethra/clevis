use clevis_abi::PLUGIN_PROCESS_ENTRY_SYMBOL;
use clevis_platform::library::NativeLibrary;
use std::ffi::CString;
use std::os::raw::c_char;
use std::path::Path;

/// Domain-neutral child-process entry: load one plugin library and call its
/// optional `clevis_plugin_process_entry` symbol without initializing any
/// kernel/profile/UI state. Plugins that need an isolated process (for example
/// worker groups) own their own spawning, sockets, tokens and supervision.
pub fn plugin_process(args: &[String]) -> Result<(), String> {
    let Some(library_path) = args.first() else {
        return Err("usage: clevis-host plugin-process <plugin-library> [args...]".into());
    };
    let library = NativeLibrary::load_verified(Path::new(library_path), "")
        .map_err(|error| format!("load plugin process library {library_path}: {error}"))?;
    let entry: libloading::Symbol<clevis_abi::PluginProcessEntryFn> =
        unsafe { library.library().get(PLUGIN_PROCESS_ENTRY_SYMBOL) }.map_err(|error| {
            format!("plugin {library_path} does not export a plugin process entry: {error}")
        })?;
    let plugin_args = args[1..]
        .iter()
        .map(|arg| {
            CString::new(arg.as_str())
                .map_err(|_| format!("plugin process argument contains NUL: {arg}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let pointers: Vec<*const c_char> = plugin_args.iter().map(|arg| arg.as_ptr()).collect();
    let status = unsafe { entry(plugin_args.len() as i32, pointers.as_ptr()) };
    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "plugin process {library_path} exited with status {status}"
        ))
    }
}
