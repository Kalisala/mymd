use std::path::Path;

/// Supported file extensions registered for Windows Explorer "Edit with MyMD" and "Open with".
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    // Markdown
    ".md",
    ".markdown",
    ".mdown",
    ".mkd",
    ".mdx",
    // Mermaid
    ".mmd",
    ".mermaid",
    // JSON
    ".json",
    ".geojson",
    // XML
    ".xml",
    ".xhtml",
    ".xsd",
    ".xsl",
    ".xslt",
    ".plist",
    ".csproj",
    ".xaml",
    ".rss",
    ".atom",
    // CSV / TSV
    ".csv",
    ".tsv",
    // Plain Text
    ".txt",
];

fn clean_exe_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    }
}

fn format_open_command(exe_path: &str) -> String {
    format!("\"{exe_path}\" \"%1\"")
}

fn format_icon_value(exe_path: &str) -> String {
    format!("\"{exe_path}\",0")
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use super::{SUPPORTED_EXTENSIONS, clean_exe_path, format_icon_value, format_open_command};

    type HKEY = isize;
    type LSTATUS = i32;

    const HKEY_CURRENT_USER: HKEY = 0x8000_0001_u32 as isize;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_OPTION_NON_VOLATILE: u32 = 0;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: LSTATUS = 0;
    const ERROR_FILE_NOT_FOUND: LSTATUS = 2;

    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;
    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegCreateKeyExW(
            hkey: HKEY,
            sub_key: *const u16,
            reserved: u32,
            class: *const u16,
            options: u32,
            sam_desired: u32,
            security_attributes: *const std::ffi::c_void,
            result: *mut HKEY,
            disposition: *mut u32,
        ) -> LSTATUS;

        fn RegOpenKeyExW(
            hkey: HKEY,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            result: *mut HKEY,
        ) -> LSTATUS;

        fn RegSetValueExW(
            hkey: HKEY,
            value_name: *const u16,
            reserved: u32,
            value_type: u32,
            data: *const u8,
            cb_data: u32,
        ) -> LSTATUS;

        fn RegDeleteTreeW(hkey: HKEY, sub_key: *const u16) -> LSTATUS;

        fn RegCloseKey(hkey: HKEY) -> LSTATUS;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(
            event_id: i32,
            flags: u32,
            item1: *const std::ffi::c_void,
            item2: *const std::ffi::c_void,
        );

        fn ShellExecuteW(
            hwnd: *const std::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn create_key(sub_key: &str) -> Result<HKEY, String> {
        let wide = to_wide_null(sub_key);
        let mut hkey: HKEY = 0;
        let mut disp: u32 = 0;
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                ptr::null(),
                &mut hkey,
                &mut disp,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(hkey)
        } else {
            Err(format!(
                "Failed to create registry key HKCU\\{sub_key} (Win32 error {status})"
            ))
        }
    }

    fn set_sz(hkey: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
        let name_wide = name.map(to_wide_null);
        let name_ptr = name_wide.as_ref().map_or(ptr::null(), |v| v.as_ptr());
        let val_wide = to_wide_null(value);
        let cb_data = (val_wide.len() * std::mem::size_of::<u16>()) as u32;
        let status = unsafe {
            RegSetValueExW(
                hkey,
                name_ptr,
                0,
                REG_SZ,
                val_wide.as_ptr() as *const u8,
                cb_data,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!(
                "Failed to set registry value {:?} (Win32 error {status})",
                name.unwrap_or("(Default)")
            ))
        }
    }

    fn key_exists(sub_key: &str) -> bool {
        let wide = to_wide_null(sub_key);
        let mut hkey: HKEY = 0;
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut hkey)
        };
        if status == ERROR_SUCCESS {
            unsafe {
                RegCloseKey(hkey);
            }
            true
        } else {
            false
        }
    }

    fn delete_tree(sub_key: &str) -> Result<(), String> {
        let wide = to_wide_null(sub_key);
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!(
                "Failed to delete registry key HKCU\\{sub_key} (Win32 error {status})"
            ))
        }
    }

    fn notify_shell_assoc_changed() {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, ptr::null(), ptr::null());
        }
    }

    pub fn is_registered() -> bool {
        key_exists(r"Software\Classes\Applications\mymd.exe\shell\open\command")
            && key_exists(r"Software\Classes\SystemFileAssociations\.md\shell\EditWithMyMD\command")
    }

    pub fn register_file_associations() -> Result<usize, String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Failed to locate current executable: {e}"))?;
        let exe_str = clean_exe_path(&exe);
        let open_cmd = format_open_command(&exe_str);
        let icon_val = format_icon_value(&exe_str);

        // 1. Register Applications\mymd.exe for "Open with" + SupportedTypes
        let app_key = create_key(r"Software\Classes\Applications\mymd.exe")?;
        let res = set_sz(app_key, Some("FriendlyAppName"), "MyMD");
        unsafe { RegCloseKey(app_key) };
        res?;

        let icon_key = create_key(r"Software\Classes\Applications\mymd.exe\DefaultIcon")?;
        let res = set_sz(icon_key, None, &icon_val);
        unsafe { RegCloseKey(icon_key) };
        res?;

        let cmd_key = create_key(r"Software\Classes\Applications\mymd.exe\shell\open\command")?;
        let res = set_sz(cmd_key, None, &open_cmd);
        unsafe { RegCloseKey(cmd_key) };
        res?;

        let sup_key = create_key(r"Software\Classes\Applications\mymd.exe\SupportedTypes")?;
        for ext in SUPPORTED_EXTENSIONS {
            let res = set_sz(sup_key, Some(ext), "");
            if res.is_err() {
                unsafe { RegCloseKey(sup_key) };
                return res.map(|()| 0);
            }
        }
        unsafe { RegCloseKey(sup_key) };

        // 2. Register "Edit with MyMD" per-extension in SystemFileAssociations
        for ext in SUPPORTED_EXTENSIONS {
            let menu_path = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\EditWithMyMD");
            let menu_key = create_key(&menu_path)?;
            let r1 = set_sz(menu_key, None, "Edit with MyMD");
            let r2 = set_sz(menu_key, Some("Icon"), &icon_val);
            unsafe { RegCloseKey(menu_key) };
            r1?;
            r2?;

            let cmd_path = format!(r"{menu_path}\command");
            let cmd_key = create_key(&cmd_path)?;
            let r3 = set_sz(cmd_key, None, &open_cmd);
            unsafe { RegCloseKey(cmd_key) };
            r3?;
        }

        notify_shell_assoc_changed();
        Ok(SUPPORTED_EXTENSIONS.len())
    }

    pub fn unregister_file_associations() -> Result<usize, String> {
        delete_tree(r"Software\Classes\Applications\mymd.exe")?;

        for ext in SUPPORTED_EXTENSIONS {
            let menu_path = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\EditWithMyMD");
            delete_tree(&menu_path)?;
        }

        notify_shell_assoc_changed();
        Ok(SUPPORTED_EXTENSIONS.len())
    }

    pub fn open_external_url(url: &str) -> Result<(), String> {
        let op = to_wide_null("open");
        let target = to_wide_null(url);
        let result = unsafe {
            ShellExecuteW(
                ptr::null(),
                op.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result > 32 {
            Ok(())
        } else {
            Err(format!(
                "ShellExecuteW failed to open URL (code {result})"
            ))
        }
    }
}

#[cfg(not(windows))]
mod non_win {
    pub fn is_registered() -> bool {
        false
    }

    pub fn register_file_associations() -> Result<usize, String> {
        Err("Explorer file associations are only supported on Windows.".to_owned())
    }

    pub fn unregister_file_associations() -> Result<usize, String> {
        Err("Explorer file associations are only supported on Windows.".to_owned())
    }

    pub fn open_external_url(url: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        let cmd = "open";
        #[cfg(not(target_os = "macos"))]
        let cmd = "xdg-open";

        std::process::Command::new(cmd)
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch {cmd}: {e}"))
    }
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Invalid external URL target.".to_owned());
    }
    #[cfg(windows)]
    {
        win::open_external_url(trimmed)
    }
    #[cfg(not(windows))]
    {
        non_win::open_external_url(trimmed)
    }
}

pub fn is_registered() -> bool {
    #[cfg(windows)]
    {
        win::is_registered()
    }
    #[cfg(not(windows))]
    {
        non_win::is_registered()
    }
}

pub fn register_file_associations() -> Result<usize, String> {
    #[cfg(windows)]
    {
        win::register_file_associations()
    }
    #[cfg(not(windows))]
    {
        non_win::register_file_associations()
    }
}

pub fn unregister_file_associations() -> Result<usize, String> {
    #[cfg(windows)]
    {
        win::unregister_file_associations()
    }
    #[cfg(not(windows))]
    {
        non_win::unregister_file_associations()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn supported_extensions_are_unique_lowercase_and_dot_prefixed() {
        let mut seen = HashSet::new();
        for ext in SUPPORTED_EXTENSIONS {
            assert!(ext.starts_with('.'), "missing leading dot: {ext}");
            assert_eq!(*ext, ext.to_ascii_lowercase(), "not lowercase: {ext}");
            assert!(seen.insert(*ext), "duplicate extension: {ext}");
        }
        for required in [".md", ".json", ".xml", ".csv", ".tsv", ".txt"] {
            assert!(seen.contains(required), "missing required ext {required}");
        }
    }

    #[test]
    fn formatting_helpers_strip_verbatim_and_quote_paths() {
        let cleaned = clean_exe_path(Path::new(r"\\?\C:\Program Files\MyMD\mymd.exe"));
        assert_eq!(cleaned, r"C:\Program Files\MyMD\mymd.exe");
        assert_eq!(
            format_open_command(&cleaned),
            "\"C:\\Program Files\\MyMD\\mymd.exe\" \"%1\""
        );
        assert_eq!(
            format_icon_value(&cleaned),
            "\"C:\\Program Files\\MyMD\\mymd.exe\",0"
        );
    }

    #[test]
    fn open_external_url_rejects_empty_and_nul_targets() {
        assert!(open_external_url("").is_err());
        assert!(open_external_url("   ").is_err());
        assert!(open_external_url("https://example.com/\0bad").is_err());
    }
}
