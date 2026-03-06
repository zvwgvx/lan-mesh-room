// Launcher tàng hình - SỬ DỤNG Virtual Desktop riêng biệt
// Bandicam/recorder chạy trên Desktop chính không thể nhìn thấy Desktop ảo này
#![windows_subsystem = "windows"]

#[cfg(target_os = "windows")]
mod stealth {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CreateDesktopW, OpenInputDesktop, SwitchDesktop, CloseDesktop,
        DESKTOP_CREATEWINDOW, DESKTOP_SWITCHDESKTOP,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, WaitForSingleObject, INFINITE, PROCESS_INFORMATION, STARTUPINFOW,
    };

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let exe = "lan-mesh-room.exe";
        let cmdline = if args.is_empty() {
            exe.to_string()
        } else {
            format!("{} {}", exe, args.join(" "))
        };

        unsafe {
            // 1. Lưu Desktop hiện tại để switch về sau
            let original = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);

            // 2. Tạo Desktop ảo tách biệt (Bandicam sẽ không nhìn thấy)
            let stealth_desk = CreateDesktopW(
                wide("LanMeshStealth").as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DESKTOP_CREATEWINDOW | DESKTOP_SWITCHDESKTOP,
                std::ptr::null() as *const SECURITY_ATTRIBUTES,
            );

            if stealth_desk == 0 {
                // Fallback nếu không tạo được desktop ảo
                let _ = std::process::Command::new("lan-mesh-room.exe")
                    .args(&args)
                    .spawn();
                return;
            }

            // 3. Gắn tên desktop vào STARTUPINFO cho process cần spawn
            let mut desktop_name = wide("LanMeshStealth");
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            si.lpDesktop = desktop_name.as_mut_ptr();

            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let mut cmd_wide = wide(&cmdline);

            // 4. Switch toàn bộ màn hình sang Desktop ảo
            SwitchDesktop(stealth_desk);

            // 5. Spawn app chat TRÊN Desktop ảo
            let ok = CreateProcessW(
                std::ptr::null(),
                cmd_wide.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            );

            if ok == 0 {
                // Spawn thất bại - quay về desktop chính
                SwitchDesktop(original);
                CloseDesktop(stealth_desk);
                if original != 0 { CloseDesktop(original); }
                return;
            }

            // 6. Đợi app đóng lại
            WaitForSingleObject(pi.hProcess, INFINITE);

            // 7. Cleanup: về desktop chính, giải phóng handle
            SwitchDesktop(original);
            CloseDesktop(stealth_desk);
            if original != 0 { CloseDesktop(original); }
        }
    }
}

fn main() {
    #[cfg(target_os = "windows")]
    stealth::run();

    #[cfg(not(target_os = "windows"))]
    eprintln!("This launcher only supports Windows.");
}
