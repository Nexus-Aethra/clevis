use super::*;

const C_TEMPLATE: &str = r#"#include <windows.h>
#include <stdio.h>
#include <string.h>

static const char *ENTRY_ID = __ENTRY_ID__;
static const char *CONTROL_SOCKET = __CONTROL_SOCKET__;

int WINAPI WinMain(HINSTANCE instance, HINSTANCE previous, LPSTR command_line, int show) {
    (void)instance; (void)previous; (void)command_line; (void)show;
    char directory[MAX_PATH];
    DWORD length = GetModuleFileNameA(NULL, directory, MAX_PATH);
    if (length == 0 || length >= MAX_PATH) {
        MessageBoxA(NULL, "Cannot locate the Clevis entry launcher.", "Clevis", MB_OK | MB_ICONERROR);
        return 1;
    }
    char *slash = strrchr(directory, '\\');
    if (slash != NULL) *slash = '\0';
    char clevis[MAX_PATH];
    if (_snprintf_s(clevis, sizeof(clevis), _TRUNCATE, "%s\\clevis.exe", directory) < 0) {
        MessageBoxA(NULL, "The Clevis entry path is too long.", "Clevis", MB_OK | MB_ICONERROR);
        return 1;
    }
    if (GetFileAttributesA(clevis) == INVALID_FILE_ATTRIBUTES) {
        MessageBoxA(NULL,
            "A Windows-compatible clevis.exe was not found next to this launcher.\n\n"
            "This package installs the desktop entry and shortcut. The current Clevis host uses\n"
            "a Unix control socket, so a Windows host/client transport must be supplied separately.",
            "Clevis", MB_OK | MB_ICONINFORMATION);
        return 1;
    }
    size_t command_size = strlen(clevis) + strlen(ENTRY_ID) + strlen(CONTROL_SOCKET) + 64;
    char *command = (char *)HeapAlloc(GetProcessHeap(), 0, command_size);
    if (command == NULL) return 2;
    _snprintf_s(command, command_size, _TRUNCATE, "\"%s\" launch \"%s\" --socket \"%s\"", clevis, ENTRY_ID, CONTROL_SOCKET);
    STARTUPINFOA startup;
    PROCESS_INFORMATION process;
    ZeroMemory(&startup, sizeof(startup));
    startup.cb = sizeof(startup);
    ZeroMemory(&process, sizeof(process));
    if (!CreateProcessA(NULL, command, NULL, NULL, FALSE, 0, NULL, directory, &startup, &process)) {
        MessageBoxA(NULL, "Failed to start clevis.exe.", "Clevis", MB_OK | MB_ICONERROR);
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

pub(crate) fn build(
    prepared: &PreparedEntry,
    options: &PackageBuildOptions,
) -> Result<BuiltPackage, String> {
    require_command("makensis")?;
    require_command("x86_64-w64-mingw32-gcc")?;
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
            .replace("__ENTRY_ID__", &c_string(&prepared.entry.id))
            .replace("__CONTROL_SOCKET__", &c_string(&prepared.socket));
        let c_path = stage.join("launcher.c");
        write_file(&c_path, c_source.as_bytes(), false)?;
        let launcher = stage.join("clevis-launch.exe");
        run_command(
            Command::new("x86_64-w64-mingw32-gcc")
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
            Command::new("makensis")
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

fn c_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {}
            ch => out.push(ch),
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
        "{}\n{}\n\nThis NSIS installer lets you choose the install folder and creates Desktop and Start Menu shortcuts.\nIt also writes autostart.json into the install folder, copies it to\n%APPDATA%\\Clevis\\autostart\\{}.json and records HKCU\\Software\\Clevis\\Autostart\\{}.\nThe uninstaller removes the autostart record and registry value.\n\nRegistry entry: {}\nControl socket: {}\n\nWindows scope: this artifact contains the entry launcher, localized shortcut metadata and icon.\nThe current Clevis host control transport is Unix-socket based. The Windows host autostart reader\nis not implemented yet; the bundled autostart.json and registration are packaging placeholders.\nTo run the shortcut on Windows, supply a Windows-compatible clevis.exe next to clevis-launch.exe\n(or rebuild with --windows-clevis).\n",
        prepared.entry.title,
        prepared.entry.description,
        prepared.entry.id,
        prepared.entry.id,
        prepared.entry.id,
        prepared.socket
    )
}
