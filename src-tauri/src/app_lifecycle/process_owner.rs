use std::path::{Path, PathBuf};

#[cfg(not(target_os = "windows"))]
use tokio::process::{Child, Command};

#[derive(Clone, Copy)]
pub(crate) enum ManagedAppPipe {
    Null,
    Piped,
}

pub(crate) struct ManagedAppCommand {
    executable: PathBuf,
    args: Vec<String>,
    stdout: ManagedAppPipe,
    stderr: ManagedAppPipe,
    envs: Vec<(String, String)>,
}

impl ManagedAppCommand {
    pub(crate) fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            args: Vec::new(),
            stdout: ManagedAppPipe::Null,
            stderr: ManagedAppPipe::Null,
            envs: Vec::new(),
        }
    }

    pub(crate) fn args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    pub(crate) fn stdout(mut self, stdout: ManagedAppPipe) -> Self {
        self.stdout = stdout;
        self
    }

    pub(crate) fn stderr(mut self, stderr: ManagedAppPipe) -> Self {
        self.stderr = stderr;
        self
    }

    pub(crate) fn envs(mut self, envs: Vec<(String, String)>) -> Self {
        self.envs = envs;
        self
    }

    fn executable(&self) -> &Path {
        &self.executable
    }

    fn args_ref(&self) -> &[String] {
        &self.args
    }
}

pub(crate) struct ManagedAppChild {
    inner: platform::PlatformManagedAppChild,
}

impl ManagedAppChild {
    pub(crate) fn spawn(command: ManagedAppCommand) -> Result<Self, String> {
        platform::spawn(command).map(|inner| Self { inner })
    }

    pub(crate) fn id(&self) -> u32 {
        self.inner.id()
    }

    pub(crate) fn stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.inner.stdout()
    }

    pub(crate) fn stderr(&mut self) -> Option<tokio::process::ChildStdout> {
        self.inner.stderr()
    }

    pub(crate) fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, String> {
        self.inner.try_wait()
    }

    pub(crate) fn start_kill(&mut self) -> Result<(), String> {
        self.inner.start_kill()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{ManagedAppCommand, ManagedAppPipe};
    use std::ffi::OsStr;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::process::ExitStatus;

    use tokio::process::ChildStdout;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
        InitializeProcThreadAttributeList, ResumeThread, UpdateProcThreadAttribute,
        WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
        EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTF_USESTDHANDLES,
        STARTUPINFOEXW,
    };

    pub(super) struct PlatformManagedAppChild {
        pid: u32,
        process_handle: OwnedHandle,
        job_handle: OwnedHandle,
        stdout: Option<ChildStdout>,
        stderr: Option<ChildStdout>,
    }

    impl PlatformManagedAppChild {
        pub(super) fn id(&self) -> u32 {
            self.pid
        }

        pub(super) fn stdout(&mut self) -> Option<ChildStdout> {
            self.stdout.take()
        }

        pub(super) fn stderr(&mut self) -> Option<ChildStdout> {
            self.stderr.take()
        }

        pub(super) fn try_wait(&mut self) -> Result<Option<ExitStatus>, String> {
            let wait = unsafe { WaitForSingleObject(self.process_handle.raw(), 0) };
            if wait == WAIT_TIMEOUT {
                return Ok(None);
            }
            if wait != WAIT_OBJECT_0 {
                return Err(format!("等待应用进程失败: {wait:?}"));
            }

            let mut exit_code = 0;
            unsafe { GetExitCodeProcess(self.process_handle.raw(), &mut exit_code) }
                .map_err(|e| format!("读取应用退出码失败: {e}"))?;
            Ok(Some(exit_status_from_code(exit_code)))
        }

        pub(super) fn start_kill(&mut self) -> Result<(), String> {
            unsafe { TerminateJobObject(self.job_handle.raw(), 1) }
                .map_err(|e| format!("停止应用 Job 失败: {e}"))
        }
    }

    pub(super) fn spawn(command: ManagedAppCommand) -> Result<PlatformManagedAppChild, String> {
        let job_handle = create_host_owned_job()?;
        let stdin = open_nul_for_child(FILE_GENERIC_READ.0)?;
        let stdout = create_child_pipe(command.stdout)?;
        let stderr = create_child_pipe(command.stderr)?;

        let mut inheritable_handles =
            vec![stdin.raw(), stdout.child_handle(), stderr.child_handle()];
        let mut attributes = ProcThreadAttributes::new(2)?;
        let mut job_list = [job_handle.raw()];
        attributes.update(
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            job_list.as_mut_ptr().cast(),
            size_of::<HANDLE>(),
        )?;
        attributes.update(
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inheritable_handles.as_mut_ptr().cast(),
            inheritable_handles.len() * size_of::<HANDLE>(),
        )?;

        let mut startup_info: STARTUPINFOEXW = unsafe { zeroed() };
        startup_info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup_info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup_info.StartupInfo.hStdInput = stdin.raw();
        startup_info.StartupInfo.hStdOutput = stdout.child_handle();
        startup_info.StartupInfo.hStdError = stderr.child_handle();
        startup_info.lpAttributeList = attributes.as_mut_ptr();

        let mut process_info: PROCESS_INFORMATION = unsafe { zeroed() };
        let app_name = wide_null(command.executable().as_os_str());
        let mut command_line = command_line(command.executable(), command.args_ref())?;
        let current_dir = command
            .executable()
            .parent()
            .map(|dir| wide_null(dir.as_os_str()))
            .unwrap_or_else(|| wide_null(OsStr::new(".")));

        let env_block = build_environment_block(&command.envs);
        let env_ptr: *const std::ffi::c_void = match &env_block {
            Some(block) => block.as_ptr().cast(),
            None => std::ptr::null(),
        };

        unsafe {
            // 托管应用统一静默启动：宿主无控制台，创建控制台类子进程（如服务应用）
            // 时若缺 CREATE_NO_WINDOW，系统会自动为其分配控制台窗口；应用日志经
            // stdout/stderr 管道收集，不依赖控制台。
            CreateProcessW(
                PCWSTR(app_name.as_ptr()),
                Some(PWSTR(command_line.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_UNICODE_ENVIRONMENT
                    | CREATE_NO_WINDOW
                    | CREATE_SUSPENDED,
                Some(env_ptr),
                PCWSTR(current_dir.as_ptr()),
                (&startup_info.StartupInfo as *const _) as *const _,
                &mut process_info,
            )
        }
        .map_err(|e| format!("启动应用失败: {e}"))?;

        let process_handle = OwnedHandle::new(process_info.hProcess);
        let thread_handle = OwnedHandle::new(process_info.hThread);
        if unsafe { ResumeThread(thread_handle.raw()) } == u32::MAX {
            return Err("恢复应用主线程失败".to_string());
        }

        Ok(PlatformManagedAppChild {
            pid: process_info.dwProcessId,
            process_handle,
            job_handle,
            stdout: stdout.into_parent_stream()?,
            stderr: stderr.into_parent_stream()?,
        })
    }

    fn create_host_owned_job() -> Result<OwnedHandle, String> {
        let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .map(OwnedHandle::new)
            .map_err(|e| format!("创建应用 Job 失败: {e}"))?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // KILL_ON_JOB_CLOSE：宿主关闭 Job 句柄时终结 Job 内全部进程（防孤儿）。
        // BREAKAWAY_OK：开放子进程"破壁"脱离权，供应用内独立进程（如 Command Runner
        // 外部窗口的 detached 模式）主动创建脱离 Job 的进程，使这类进程具备独立生命周期。
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(|e| format!("配置应用 Job 失败: {e}"))?;
        Ok(job)
    }

    struct ProcThreadAttributes {
        buffer: Vec<u8>,
    }

    impl ProcThreadAttributes {
        fn new(count: u32) -> Result<Self, String> {
            let mut size = 0usize;
            let _ = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut size) };
            if size == 0 {
                return Err("计算应用启动属性大小失败".to_string());
            }

            let mut buffer = vec![0u8; size];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
            unsafe { InitializeProcThreadAttributeList(Some(list), count, None, &mut size) }
                .map_err(|e| format!("初始化应用启动属性失败: {e}"))?;
            Ok(Self { buffer })
        }

        fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            LPPROC_THREAD_ATTRIBUTE_LIST(self.buffer.as_mut_ptr().cast())
        }

        fn update(
            &mut self,
            attribute: usize,
            value: *const core::ffi::c_void,
            size: usize,
        ) -> Result<(), String> {
            unsafe {
                UpdateProcThreadAttribute(
                    self.as_mut_ptr(),
                    0,
                    attribute,
                    Some(value),
                    size,
                    None,
                    None,
                )
            }
            .map_err(|e| format!("配置应用启动属性失败: {e}"))
        }
    }

    impl Drop for ProcThreadAttributes {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.as_mut_ptr());
            }
        }
    }

    struct OwnedHandle {
        handle: HANDLE,
    }

    // Windows kernel handles are value-like references to kernel objects. This wrapper
    // uniquely owns the handle and only exposes thread-safe OS operations.
    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn new(handle: HANDLE) -> Self {
            Self { handle }
        }

        fn raw(&self) -> HANDLE {
            self.handle
        }

        fn take(&mut self) -> HANDLE {
            let handle = self.handle;
            self.handle = HANDLE::default();
            handle
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    enum ChildPipeOwner {
        Null {
            child_handle: OwnedHandle,
        },
        Piped {
            child_handle: OwnedHandle,
            parent_handle: OwnedHandle,
        },
    }

    impl ChildPipeOwner {
        fn child_handle(&self) -> HANDLE {
            match self {
                Self::Null { child_handle } | Self::Piped { child_handle, .. } => {
                    child_handle.raw()
                }
            }
        }

        fn into_parent_stream(self) -> Result<Option<ChildStdout>, String> {
            match self {
                Self::Piped {
                    mut parent_handle, ..
                } => unsafe {
                    let handle = parent_handle.take();
                    let owned = std::os::windows::io::OwnedHandle::from_raw_handle(handle.0);
                    let stdout = std::process::ChildStdout::from(owned);
                    ChildStdout::from_std(stdout)
                        .map(Some)
                        .map_err(|e| format!("接管应用输出管道失败: {e}"))
                },
                Self::Null { .. } => Ok(None),
            }
        }
    }

    fn create_child_pipe(pipe: ManagedAppPipe) -> Result<ChildPipeOwner, String> {
        match pipe {
            ManagedAppPipe::Null => open_nul_for_child(FILE_GENERIC_WRITE.0)
                .map(|child_handle| ChildPipeOwner::Null { child_handle }),
            ManagedAppPipe::Piped => create_child_pipe_handles(),
        }
    }

    fn create_child_pipe_handles() -> Result<ChildPipeOwner, String> {
        let mut read_handle = HANDLE::default();
        let mut write_handle = HANDLE::default();
        let security = inheritable_security_attributes();
        unsafe { CreatePipe(&mut read_handle, &mut write_handle, Some(&security), 0) }
            .map_err(|e| format!("创建应用输出管道失败: {e}"))?;

        let parent_handle = OwnedHandle::new(read_handle);
        let child_handle = OwnedHandle::new(write_handle);
        unsafe {
            SetHandleInformation(
                parent_handle.raw(),
                HANDLE_FLAG_INHERIT.0,
                HANDLE_FLAGS_NONE,
            )
        }
        .map_err(|e| format!("配置应用输出管道失败: {e}"))?;

        Ok(ChildPipeOwner::Piped {
            child_handle,
            parent_handle,
        })
    }

    fn open_nul_for_child(access: u32) -> Result<OwnedHandle, String> {
        let name = wide_null(OsStr::new("NUL"));
        let security = inheritable_security_attributes();
        unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                Some(&security),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map(OwnedHandle::new)
        .map_err(|e| format!("打开空设备失败: {e}"))
    }

    fn inheritable_security_attributes() -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        }
    }

    fn command_line(executable: &Path, args: &[String]) -> Result<Vec<u16>, String> {
        let exe = executable
            .to_str()
            .ok_or_else(|| "应用路径不是有效 Unicode".to_string())?;
        let mut parts = Vec::with_capacity(args.len() + 1);
        parts.push(quote_windows_arg(exe));
        for arg in args {
            parts.push(quote_windows_arg(arg));
        }
        let wide = wide_null(OsStr::new(&parts.join(" ")));
        if wide.len() <= 1 {
            return Err("应用启动命令为空".to_string());
        }
        Ok(wide)
    }

    fn quote_windows_arg(value: &str) -> String {
        if value.is_empty() {
            return "\"\"".to_string();
        }
        let needs_quotes = value.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\"'));
        if !needs_quotes {
            return value.to_string();
        }

        let mut quoted = String::from("\"");
        let mut backslashes = 0usize;
        for ch in value.chars() {
            match ch {
                '\\' => backslashes += 1,
                '\"' => {
                    quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                    quoted.push('\"');
                    backslashes = 0;
                }
                _ => {
                    quoted.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                    quoted.push(ch);
                }
            }
        }
        quoted.push_str(&"\\".repeat(backslashes * 2));
        quoted.push('\"');
        quoted
    }

    fn wide_null(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(Some(0)).collect()
    }

    fn is_stripped_child_env_key(key: &str) -> bool {
        key.eq_ignore_ascii_case(crate::launch_config::WEBVIEW2_USER_DATA_FOLDER_ENV)
            || key.eq_ignore_ascii_case(crate::service_platform::LEGACY_CAPABILITY_URL_ENV)
            || key.eq_ignore_ascii_case(crate::service_platform::LEGACY_CAPABILITY_TOKEN_ENV)
    }

    fn build_environment_block(extra_envs: &[(String, String)]) -> Option<Vec<u16>> {
        let parent_vars: Vec<(String, String)> = std::env::vars().collect();
        let has_stripped = parent_vars.iter().any(|(k, _)| is_stripped_child_env_key(k));
        if extra_envs.is_empty() && !has_stripped {
            return None;
        }
        // Windows 环境变量名大小写不敏感，且 CreateProcessW 要求按大小写不敏感排序。
        let mut vars: std::collections::BTreeMap<String, (String, String)> =
            std::collections::BTreeMap::new();
        for (k, v) in parent_vars {
            if is_stripped_child_env_key(&k) {
                continue;
            }
            vars.insert(k.to_ascii_lowercase(), (k, v));
        }
        for (k, v) in extra_envs {
            vars.insert(k.to_ascii_lowercase(), (k.clone(), v.clone()));
        }
        let mut block: Vec<u16> = Vec::new();
        for (_, (k, v)) in vars {
            let entry = format!("{k}={v}");
            block.extend(OsStr::new(&entry).encode_wide());
            block.push(0);
        }
        block.push(0);
        Some(block)
    }

    const HANDLE_FLAGS_NONE: windows::Win32::Foundation::HANDLE_FLAGS =
        windows::Win32::Foundation::HANDLE_FLAGS(0);

    fn exit_status_from_code(code: u32) -> ExitStatus {
        use std::os::windows::process::ExitStatusExt;

        ExitStatus::from_raw(code)
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::{Child, Command, ManagedAppCommand, ManagedAppPipe};

    pub(super) struct PlatformManagedAppChild {
        child: Child,
    }

    impl PlatformManagedAppChild {
        pub(super) fn id(&self) -> u32 {
            self.child.id().unwrap_or(0)
        }

        pub(super) fn stdout(&mut self) -> Option<tokio::process::ChildStdout> {
            self.child.stdout.take()
        }

        pub(super) fn stderr(&mut self) -> Option<tokio::process::ChildStdout> {
            self.child.stderr.take()
        }

        pub(super) fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, String> {
            self.child
                .try_wait()
                .map_err(|e| format!("等待应用进程失败: {e}"))
        }

        pub(super) fn start_kill(&mut self) -> Result<(), String> {
            self.child
                .start_kill()
                .map_err(|e| format!("停止应用失败: {e}"))
        }
    }

    pub(super) fn spawn(command: ManagedAppCommand) -> Result<PlatformManagedAppChild, String> {
        let mut cmd = Command::new(command.executable());
        cmd.args(command.args_ref());
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(pipe_to_stdio(command.stdout));
        cmd.stderr(pipe_to_stdio(command.stderr));
        cmd.env_remove(crate::launch_config::WEBVIEW2_USER_DATA_FOLDER_ENV);
        cmd.env_remove(crate::service_platform::LEGACY_CAPABILITY_URL_ENV);
        cmd.env_remove(crate::service_platform::LEGACY_CAPABILITY_TOKEN_ENV);
        for (k, v) in &command.envs {
            cmd.env(k, v);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd.spawn().map_err(|e| format!("启动应用失败: {e}"))?;
        Ok(PlatformManagedAppChild { child })
    }

    fn pipe_to_stdio(pipe: ManagedAppPipe) -> std::process::Stdio {
        match pipe {
            ManagedAppPipe::Null => std::process::Stdio::null(),
            ManagedAppPipe::Piped => std::process::Stdio::piped(),
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::{ManagedAppChild, ManagedAppCommand, ManagedAppPipe};

    #[test]
    fn pipes_child_stderr_output() {
        tauri::async_runtime::block_on(async {
            let command = ManagedAppCommand::new(r"C:\Windows\System32\cmd.exe")
                .args(vec!["/C".to_string(), "echo is ready 1>&2".to_string()])
                .stderr(ManagedAppPipe::Piped);
            let mut child = ManagedAppChild::spawn(command).expect("启动测试进程失败");
            let stderr = child.stderr().expect("stderr 管道应可用");

            let line = BufReader::new(stderr)
                .lines()
                .next_line()
                .await
                .expect("读取 stderr 失败")
                .expect("stderr 应有一行输出");
            assert!(line.contains("is ready"), "{line}");

            let _ = child.start_kill();
        });
    }

    #[test]
    fn strips_webview2_user_data_folder_from_managed_child_env() {
        let _guard = crate::launch_config::webview_env_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let env_key = crate::launch_config::WEBVIEW2_USER_DATA_FOLDER_ENV;
        let prev = std::env::var_os(env_key);
        std::env::set_var(env_key, r"C:\fw-test-poison-webview2");

        let cases: &[Vec<(String, String)>] = &[
            Vec::new(),
            vec![("FW_CHILD_PROBE".to_string(), "1".to_string())],
        ];
        for extra_envs in cases {
            tauri::async_runtime::block_on(async {
                let command = ManagedAppCommand::new(r"C:\Windows\System32\cmd.exe")
                    .args(vec![
                        "/C".to_string(),
                        "if defined WEBVIEW2_USER_DATA_FOLDER (echo LEAKED) else (echo CLEAN)"
                            .to_string(),
                    ])
                    .stdout(ManagedAppPipe::Piped)
                    .envs(extra_envs.clone());
                let mut child = ManagedAppChild::spawn(command).expect("启动测试进程失败");
                let stdout = child.stdout().expect("stdout 管道应可用");

                let line = BufReader::new(stdout)
                    .lines()
                    .next_line()
                    .await
                    .expect("读取 stdout 失败")
                    .expect("stdout 应有一行输出");
                assert_eq!(line.trim(), "CLEAN", "子应用不得继承 WEBVIEW2_USER_DATA_FOLDER");

                let _ = child.start_kill();
            });
        }

        if let Some(value) = prev {
            std::env::set_var(env_key, value);
        } else {
            std::env::remove_var(env_key);
        }
    }

    #[test]
    fn strips_legacy_capability_env_and_delivers_host_service_env() {
        let _guard = crate::launch_config::webview_env_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let legacy_url = crate::service_platform::LEGACY_CAPABILITY_URL_ENV;
        let legacy_tok = crate::service_platform::LEGACY_CAPABILITY_TOKEN_ENV;
        let prev_url = std::env::var_os(legacy_url);
        let prev_tok = std::env::var_os(legacy_tok);
        std::env::set_var(legacy_url, "http://127.0.0.1:9999");
        std::env::set_var(legacy_tok, "stale-legacy-token");

        tauri::async_runtime::block_on(async {
            let command = ManagedAppCommand::new(r"C:\Windows\System32\cmd.exe")
                .args(vec![
                    "/C".to_string(),
                    "echo %FW_HOST_CAPABILITY_URL%,%FW_HOST_CAPABILITY_TOKEN%,%FW_HOST_SERVICE_URL%,%FW_HOST_SERVICE_TOKEN%".to_string(),
                ])
                .stdout(ManagedAppPipe::Piped)
                .envs(vec![
                    (
                        crate::service_platform::HOST_SERVICE_URL_ENV.to_string(),
                        "http://127.0.0.1:45678".to_string(),
                    ),
                    (
                        crate::service_platform::HOST_SERVICE_TOKEN_ENV.to_string(),
                        "fw-host-service-unit-test".to_string(),
                    ),
                ]);
            let mut child = ManagedAppChild::spawn(command).expect("启动测试进程失败");
            let stdout = child.stdout().expect("stdout 管道应可用");
            let line = BufReader::new(stdout)
                .lines()
                .next_line()
                .await
                .expect("读取 stdout 失败")
                .expect("stdout 应有一行输出");
            assert_eq!(
                line.trim(),
                "%FW_HOST_CAPABILITY_URL%,%FW_HOST_CAPABILITY_TOKEN%,http://127.0.0.1:45678,fw-host-service-unit-test",
                "旧能力环境变量必须被剥离，新平台服务环境变量必须完整透传"
            );
            let _ = child.start_kill();
        });

        match prev_url {
            Some(v) => std::env::set_var(legacy_url, v),
            None => std::env::remove_var(legacy_url),
        }
        match prev_tok {
            Some(v) => std::env::set_var(legacy_tok, v),
            None => std::env::remove_var(legacy_tok),
        }
    }
}
