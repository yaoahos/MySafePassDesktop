#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mysafepass::commands::{self, AppState};
use mysafepass::runtime;
use tauri::Manager;

/// 单实例：同一用户会话只允许一个进程。
///
/// 两个实例同时打开同一个库文件时，各自持有内存副本，后写的那个会把先写的改动覆盖掉
/// （即使落盘是原子的，也只是「谁最后保存谁赢」，用户看到的是数据凭空回退）。
///
/// 命名为 `Local\` 前缀：只在当前登录会话内唯一，多用户/远程会话各自独立，
/// 不会因为另一个用户开着就拒绝登录。创建失败时放行；已有互斥量但找不到窗口时同样放行
/// ——宁可多开，也不能打不开。
#[cfg(windows)]
fn claim_single_instance() {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND};
    use windows_sys::Win32::System::Threading::{AttachThreadInput, CreateMutexW, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, FindWindowW, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
        SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW,
    };

    /// 把已存在实例的窗口拉到前台。
    ///
    /// 以前只调一次 `SetForegroundWindow`：Windows 的前台锁经常拒绝一个刚启动的
    /// 进程去抢前台（尤其是上一次点击把另一个窗口带到前面后），于是用户点图标
    /// 看起来「没反应」——窗口其实还在后面。这里先还原/显示，再按需要把当前前台
    /// 窗口的输入队列临时挂到本线程上重试一次，基本能稳定置前。
    unsafe fn activate(hwnd: HWND) {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        BringWindowToTop(hwnd);
        // 先无条件置顶/显示一次：某些情况下 ShowWindow 被系统忽略，SetWindowPos
        // 能强制让窗口回到 Z 序最前并可见。
        SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        if SetForegroundWindow(hwnd) != 0 {
            return;
        }
        let foreground = GetForegroundWindow();
        if !foreground.is_null() {
            let fg_thread = GetWindowThreadProcessId(foreground, std::ptr::null_mut());
            let me = GetCurrentThreadId();
            if fg_thread != 0 && fg_thread != me {
                AttachThreadInput(me, fg_thread, 1);
                SetForegroundWindow(hwnd);
                AttachThreadInput(me, fg_thread, 0);
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let name = wide("Local\\com.yaoahos.mysafepass.desktop.instance");
    // 句柄故意不关闭：进程存活期间一直持有，进程退出时由系统回收。
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return;
    }
    if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        return;
    }

    // 已有实例：把它叫到前台再退出，避免用户点图标没反应。
    //
    // 先重试几次再判定：另一个实例可能刚起来，窗口还没建好，这一瞬间找不到窗口
    // 并不代表没有实例。
    let title = wide("MySafePass");
    let mut hwnd = std::ptr::null_mut();
    for _ in 0..20 {
        hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if !hwnd.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if hwnd.is_null() {
        // 互斥量在、窗口却怎么都找不到：持有者多半是残留进程（强杀后没退干净，
        // 或者卡在启动早期）。此时退出会让用户点图标毫无反应，比多开一个实例更糟。
        // 放行本次启动，不再等待。
        return;
    }
    unsafe {
        activate(hwnd);
    }
    std::process::exit(0);
}

#[cfg(not(windows))]
fn claim_single_instance() {}

/// 启动期 panic 在窗口子系统里原本只写进看不见的 stderr，用户看到的就是
/// 「双击图标没反应」。这里弹一个对话框，至少把失败原因亮出来。
#[cfg(windows)]
fn install_panic_dialog() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    std::panic::set_hook(Box::new(|info| {
        let text = wide(&format!("MySafePass 启动失败：\n{info}"));
        let title = wide("MySafePass");
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }));
}

#[cfg(not(windows))]
fn install_panic_dialog() {}

fn main() {
    install_panic_dialog();
    claim_single_instance();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // 数据根目录：<安装目录>/data（便携语义；不可写时用当前 app_data_dir）
            //   vaults/<id>.spv   保险库（v1 容器，magic "SPV1"）
            //   backups/          备份
            //   settings.json      主题/HIBP key/WebDAV 配置
            //   window.json        上次窗口位置与尺寸
            // 只使用当前应用的数据根目录：不扫描、不迁移其它目录。
            let app_data_dir = app.path().app_data_dir().expect("获取应用数据目录失败");
            let dir = runtime::data_root(&app_data_dir);
            let state = AppState::new(&dir).expect("初始化数据目录失败");
            app.manage(state);
            runtime::attach_window_state(app.handle(), dir.join("window.json"));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_vaults,
            commands::create_vault,
            commands::open_vault,
            commands::close_vault,
            commands::current_vault,
            commands::delete_vault,
            commands::rename_vault,
            commands::update_vault,
            commands::put_item,
            commands::delete_item,
            commands::delete_field_history,
            commands::change_master_password,
            commands::import_vault_bytes,
            commands::import_vault_json,
            commands::generate_password,
            commands::generate_passphrase,
            commands::evaluate_strength,
            commands::security_report,
            commands::security_report_full,
            commands::export_csv,
            commands::export_xml,
            commands::export_vault_json,
            commands::export_vault_spv,
            commands::import_csv,
            commands::import_xml,
            commands::backup_create,
            commands::backup_list,
            commands::backup_restore,
            commands::backup_delete,
            commands::get_settings,
            commands::set_settings,
            commands::webdav_test_connection,
            commands::webdav_sync,
            commands::webdav_pull,
            commands::webdav_restore_to_cloud,
            commands::webdav_pull_if_changed,
            commands::webdav_list_cloud,
            commands::webdav_get_vault,
            commands::webdav_delete_cloud,
            commands::cloud_key,
            commands::import_json_items,
            commands::app_version,
            commands::check_update,
            commands::update_download_and_install,
            commands::save_export,
            commands::pick_any_file,
            commands::capture_screen_png,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MySafePass");
}
