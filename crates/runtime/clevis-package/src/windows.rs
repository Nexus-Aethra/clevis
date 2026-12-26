use super::*;

const C_TEMPLATE: &str = r#"#include <windows.h>
#include <stdio.h>
#include <wchar.h>

static const wchar_t *ENTRY_ID = __ENTRY_ID__;
static const wchar_t *CONTROL_SOCKET = __CONTROL_SOCKET__;
static const wchar_t *CLEVIS_EXE = L"clevis.exe";

int WINAPI WinMain(HINSTANCE instance, HINSTANCE previous, LPSTR command_line, int show) {
    (void)instance; (void)previous; (void)command_line; (void)show;
    wchar_t directory[MAX_PATH];
    DWORD length = GetModuleFileNameW(NULL, directory, MAX_PATH);
    if (length == 0 || length >= MAX_PATH) {
        MessageBoxW(NULL, L"Cannot locate the Clevis entry launcher.", L"Clevis", MB_OK | MB_ICONERROR);
        return 1;
    }
    wchar_t *slash = wcsrchr(directory, L'\\');
    if (slash != NULL) *slash = L'\0';
    wchar_t clevis[MAX_PATH];
    if (_snwprintf_s(clevis, MAX_PATH, _TRUNCATE, L"%ls\\%ls", directory, CLEVIS_EXE) < 0) {
        MessageBoxW(NULL, L"The Clevis entry path is too long.", L"Clevis", MB_OK | MB_ICONERROR);
        return 1;
    }
    if (GetFileAttributesW(clevis) == INVALID_FILE_ATTRIBUTES) {
        MessageBoxW(NULL,
            L"A Windows-compatible clevis.exe was not found next to this launcher.\n\n"
            L"Rebuild the package with --windows-clevis <path> or place clevis.exe next to\n"
            L"clevis-launch.exe, then start the entry again.",
            L"Clevis", MB_OK | MB_ICONINFORMATION);
        return 1;
    }
    size_t command_size = wcslen(clevis) + wcslen(ENTRY_ID) + wcslen(CONTROL_SOCKET) + 64;
    wchar_t *command = (wchar_t *)HeapAlloc(GetProcessHeap(), 0, command_size * sizeof(wchar_t));
    if (command == NULL) return 2;
    if (_snwprintf_s(command, command_size, _TRUNCATE,
            L"\"%ls\" launch \"%ls\" --socket \"%ls\"", clevis, ENTRY_ID, CONTROL_SOCKET) < 0) {
        MessageBoxW(NULL, L"The Clevis launch command is too long.", L"Clevis", MB_OK | MB_ICONERROR);
        HeapFree(GetProcessHeap(), 0, command);
        return 2;
    }
    STARTUPINFOW startup;
    PROCESS_INFORMATION process;
    ZeroMemory(&startup, sizeof(startup));
    startup.cb = sizeof(startup);
    ZeroMemory(&process, sizeof(process));
    if (!CreateProcessW(NULL, command, NULL, NULL, FALSE, 0, NULL, directory, &startup, &process)) {
        MessageBoxW(NULL, L"Failed to start clevis.exe.", L"Clevis", MB_OK | MB_ICONERROR);
        HeapFree(GetProcessHeap(), 0, command);
        return 2;
    }
    WaitForSingleObject(process.hProcess, INFINITE);
    DWORD exit_code = 1;
    GetExitCodeProcess(process.hProcess, &exit_code);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    HeapFree(GetProcessHeap(), 0, command);
    return (int)exit_code;
}
"#;

const NSIS_TEMPLATE: &str = r#"Unicode true
!include "MUI2.nsh"

Name "$APP_NAME"
OutFile "@OUT_FILE@"
InstallDir "$LOCALAPPDATA\Clevis Entries\@SLUG@"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
Var APP_NAME

LangString APP_NAME_EN "English" "@TITLE_EN@"
LangString APP_NAME_ZH "SimpChinese" "@TITLE_ZH@"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
    StrCmp $LANGUAGE ${LANG_SIMPCHINESE} zh en
en:
    StrCpy $APP_NAME "${APP_NAME_EN}"
    Goto done
zh:
    StrCpy $APP_NAME "${APP_NAME_ZH}"
done:
FunctionEnd

Section "Install"
    SetOutPath "$INSTDIR"
    File "clevis-launch.exe"
    File "icon.ico"
    File "entry.json"
    File "autostart.json"
    File "README.txt"
    __OPTIONAL_CLEVIS_EXE__
    CreateDirectory "$APPDATA\Clevis\autostart"
    SetOutPath "$APPDATA\Clevis\autostart"
    File /oname=@ENTRY_ID@.json "autostart.json"
    SetOutPath "$INSTDIR"
    WriteRegStr HKCU "Software\Clevis\Autostart" "@ENTRY_ID@" "$INSTDIR\clevis-launch.exe"
    WriteUninstaller "$INSTDIR\uninstall.exe"
    CreateDirectory "$SMPROGRAMS\Clevis Entries"
    CreateShortCut "$SMPROGRAMS\Clevis Entries\$APP_NAME.lnk" "$INSTDIR\clevis-launch.exe" "" "$INSTDIR\icon.ico" 0
    CreateShortCut "$DESKTOP\$APP_NAME.lnk" "$INSTDIR\clevis-launch.exe" "" "$INSTDIR\icon.ico" 0
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_NAME@" "DisplayName" "$APP_NAME"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_NAME@" "DisplayVersion" "@VERSION@"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_NAME@" "Publisher" "@VENDOR@"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_NAME@" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
SectionEnd

Section "Uninstall"
    Delete "$DESKTOP\$APP_NAME.lnk"
    Delete "$SMPROGRAMS\Clevis Entries\$APP_NAME.lnk"
    Delete "$INSTDIR\clevis-launch.exe"
    Delete "$INSTDIR\clevis.exe"
    Delete "$INSTDIR\icon.ico"
    Delete "$INSTDIR\entry.json"
    Delete "$INSTDIR\autostart.json"
    Delete "$INSTDIR\README.txt"
    Delete "$INSTDIR\uninstall.exe"
    Delete "$APPDATA\Clevis\autostart\@ENTRY_ID@.json"
    RMDir "$APPDATA\Clevis\autostart"
    DeleteRegValue HKCU "Software\Clevis\Autostart" "@ENTRY_ID@"
    RMDir "$INSTDIR"
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\@PACKAGE_NAME@"
SectionEnd
"#;

fn resolve_windows_tool(
    env_key: &str,
    candidates: &[&str],
    label: &str,
) -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var(env_key) {
        let value = value.trim();
        if !value.is_empty() {
            let path = PathBuf::from(value);
            if path.is_file() {
                return Ok(path);
            }
            return Err(format!(
                "{label} from {env_key} not found: {}",
                path.display()
            ));
        }
    }
    for candidate in candidates {
        if let Some(path) = clevis_platform::paths::find_program(candidate) {
            return Ok(path);
        }
    }
    Err(format!(
        "required tool not found: {label} (tried {}; set {env_key})",
        candidates.join(", ")
    ))
}

pub(crate) fn build(
    prepared: &PreparedEntry,
    options: &PackageBuildOptions,
) -> Result<BuiltPackage, String> {
    let makensis = resolve_windows_tool("CLEVIS_MAKENSIS", &["makensis"], "makensis")?;
    let gcc = resolve_windows_tool(
        "CLEVIS_MINGW_GCC",
        &["x86_64-w64-mingw32-gcc", "x86_64-w64-mingw32-clang", "gcc"],
        "MinGW-w64 C compiler",
    )?;
    let stage = options.out_dir.join(format!(
        ".clevis-windows-{}-{}",
        prepared.slug,
        std::process::id()
    ));
    if stage.exists() {
        fs::remove_dir_all(&stage)
            .map_err(|error| format!("clean {}: {error}", stage.display()))?;
    }
    let result = (|| {
        fs::create_dir_all(&stage)
            .map_err(|error| format!("create {}: {error}", stage.display()))?;
        let c_source = C_TEMPLATE
            .replace("__ENTRY_ID__", &c_wide_string(&prepared.entry.id))
            .replace("__CONTROL_SOCKET__", &c_wide_string(&prepared.socket));
        let c_path = stage.join("launcher.c");
        write_file(&c_path, c_source.as_bytes(), false)?;
        let launcher = stage.join("clevis-launch.exe");
        run_command(
            Command::new(&gcc)
                .arg("-O2")
                .arg("-s")
                .arg("-mwindows")
                .arg(&c_path)
                .arg("-o")
                .arg(&launcher),
            "mingw launcher build",
        )?;
        write_file(
            stage.join("icon.ico"),
            &png_to_ico(&prepared.icon_png)?,
            false,
        )?;
        write_file(
            stage.join("entry.json"),
            &desktop::entry_json(&prepared.entry)?,
            false,
        )?;
        write_file(
            stage.join("autostart.json"),
            &autostart_json(prepared, "windows-installer")?,
            false,
        )?;
        write_file(
            stage.join("README.txt"),
            windows_readme(prepared).as_bytes(),
            false,
        )?;
        let optional_clevis = if let Some(path) = &options.windows_clevis_binary {
            if !path.is_file() {
                return Err(format!(
                    "Windows clevis binary not found: {}",
                    path.display()
                ));
            }
            fs::copy(path, stage.join("clevis.exe"))
                .map_err(|error| format!("copy Windows clevis: {error}"))?;
            "File \"clevis.exe\""
        } else {
            "; No Windows-compatible clevis.exe supplied; launcher explains the requirement at runtime."
        };
        let output = options.out_dir.join(format!(
            "{}-{}-setup.exe",
            prepared.package_name, prepared.version
        ));
        let nsis = nsis_script(prepared, &output, optional_clevis);
        let script = stage.join("installer.nsi");
        write_file(&script, nsis.as_bytes(), false)?;
        run_command(
            Command::new(&makensis)
                .current_dir(&stage)
                .arg("-V2")
                .arg(&script),
            "NSIS installer build",
        )?;
        let bytes =
            fs::read(&output).map_err(|error| format!("read Windows installer: {error}"))?;
        if bytes.len() < 2 || &bytes[..2] != b"MZ" {
            return Err("NSIS output is not a Windows executable".to_string());
        }
        finish_package(PackageFormat::Windows, output, prepared)
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

pub(crate) fn nsis_script(
    prepared: &PreparedEntry,
    output: &Path,
    optional_clevis: &str,
) -> String {
    let title_zh = prepared.entry.text_for_locale("zh-CN").0.to_string();
    NSIS_TEMPLATE
        .replace("@OUT_FILE@", &nsis_string(&output.to_string_lossy()))
        .replace("@SLUG@", &nsis_string(&prepared.slug))
        .replace("@TITLE_EN@", &nsis_string(&prepared.entry.title))
        .replace("@TITLE_ZH@", &nsis_string(&title_zh))
        .replace("@PACKAGE_NAME@", &nsis_string(&prepared.package_name))
        .replace("@VERSION@", &nsis_string(&prepared.version))
        .replace("@VENDOR@", &nsis_string(&prepared.vendor))
        .replace("@ENTRY_ID@", &nsis_string(&prepared.entry.id))
        .replace("__OPTIONAL_CLEVIS_EXE__", optional_clevis)
}

/// Encode a Rust string as a C wide string literal using UTF-16 code units.
/// Keeping the source ASCII avoids MinGW source-charset differences.
fn c_wide_string(value: &str) -> String {
    let mut out = String::from("L\"");
    for unit in value.encode_utf16() {
        match unit {
            0x5c => out.push_str("\\\\"),
            0x22 => out.push_str("\\\""),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x20..=0x7e => out.push(unit as u8 as char),
            _ => out.push_str(&format!("\\u{unit:04X}")),
        }
    }
    out.push('"');
    out
}

fn nsis_string(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '$' => out.push_str("$$"),
            '"' => out.push_str("$\\\""),
            '\r' | '\n' | '\t' => out.push(' '),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

fn windows_readme(prepared: &PreparedEntry) -> String {
    format!(
        "{}\n{}\n\nThis NSIS installer lets you choose the install folder and creates Desktop and Start Menu shortcuts.\nIt also writes autostart.json into the install folder, copies it to\n%APPDATA%\\Clevis\\autostart\\{}.json and records HKCU\\Software\\Clevis\\Autostart\\{}.\nThe uninstaller removes the autostart record and registry value.\n\nRegistry entry: {}\nControl endpoint: {}\n\nWindows scope: the launcher starts `clevis.exe launch <entry> --socket <endpoint>` and waits for it.\nOn Windows the host control endpoint uses a loopback TCP port recorded next to <endpoint>.port\n(a private named-pipe transport is planned). Supply a Windows build of clevis.exe next to\nclevis-launch.exe, or rebuild the package with --windows-clevis <path>.\n",
        prepared.entry.title,
        prepared.entry.description,
        prepared.entry.id,
        prepared.entry.id,
        prepared.entry.id,
        prepared.socket
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_strings_encode_non_ascii_as_utf16() {
        assert_eq!(c_wide_string("C:\\Users\\a"), "L\"C:\\\\Users\\\\a\"");
        assert_eq!(c_wide_string("中"), "L\"\\u4E2D\"");
        assert_eq!(c_wide_string("😀"), "L\"\\uD83D\\uDE00\"");
    }
}
