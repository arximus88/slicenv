//! Один Slicenv на користувача й набір каталогів.
//!
//! Другий запуск передає роботу наявному процесові й завершується. Канал лише локальний: Unix-сокет
//! 0600 у `XDG_RUNTIME_DIR` або іменований канал Windows з доступом поточного користувача й без
//! мережі. Ім’я містить хеш каталогів налаштувань і даних, тож запуски з іншим HOME чи XDG (тести)
//! один одного не чіпають.
//!
//! Відповідь дає потік інтерфейсу: завислий чи мертвий попередник не блокує запуску, новий процес
//! за [`REPLY_TIMEOUT`] відкривається сам.
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

/// Скільки чекати, доки наявне вікно візьме роботу: воно може саме відкривати важкий файл.
const REPLY_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_MESSAGE: u32 = 64 * 1024;
const ACCEPTED: u8 = 1;

/// Чого хоче новий запуск. Секретів тут немає.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Launch {
    /// Перший файл або тека з аргументів, байти абсолютного шляху.
    open: Option<Vec<u8>>,
    /// Решта аргументів окремо: Slicenv до 0.2, який ще працює, прочитає хоч перший.
    more: Vec<Vec<u8>>,
    /// Автозапуск: вікна не відкривати.
    pub background: bool,
    /// Де показати вікно: фон міг стартувати до графічної сесії.
    pub display: Display,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub wayland: Option<String>,
    pub x11: Option<String>,
    pub runtime_dir: Option<String>,
    /// `XDG_CURRENT_DESKTOP` сесії, з якої просять вікно.
    pub desktop: Option<String>,
    /// Дозвіл Wayland узяти фокус; одноразовий.
    pub activation: Option<String>,
}

impl Display {
    pub fn detect() -> Self {
        let read = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self {
            wayland: read("WAYLAND_DISPLAY"),
            x11: read("DISPLAY"),
            runtime_dir: read("XDG_RUNTIME_DIR"),
            desktop: read("XDG_CURRENT_DESKTOP"),
            activation: read("XDG_ACTIVATION_TOKEN"),
        }
    }
}

impl Launch {
    pub fn new(open: impl IntoIterator<Item = PathBuf>, background: bool) -> Self {
        let mut all = open.into_iter().map(|p| to_bytes(&std::path::absolute(&p).unwrap_or(p)));
        Self { open: all.next(), more: all.collect(), background, display: Display::detect() }
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.open.iter().chain(&self.more).map(|p| from_bytes(p)).collect()
    }
}

#[cfg(unix)]
fn to_bytes(path: &Path) -> Vec<u8> {
    std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec()
}
#[cfg(unix)]
fn from_bytes(bytes: &[u8]) -> PathBuf {
    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes).into()
}
#[cfg(not(unix))]
fn to_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}
#[cfg(not(unix))]
fn from_bytes(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).into_owned().into()
}

/// Запит іншого запуску. Поки [`Request::accept`] не покликано, той запуск чекає.
pub struct Request {
    pub launch: Launch,
    reply: std::sync::mpsc::Sender<()>,
}

impl Request {
    pub fn accept(self) -> Launch {
        let _ = self.reply.send(());
        self.launch
    }
}

pub type Requests = async_channel::Receiver<Request>;

pub enum Claim {
    /// Цей процес — головний. Без каналу (`None`) застосунок працює, але інші запуски його не бачать.
    First(Option<Requests>),
    /// Роботу взяв наявний процес.
    Forwarded,
}

/// Стає головним процесом або передає `launch` наявному.
pub fn claim(launch: &Launch) -> Claim {
    let dirs = [paths::config_dir(), paths::data_dir()];
    claim_named(&name(&dirs), launch, REPLY_TIMEOUT)
}

fn name(dirs: &[PathBuf]) -> String {
    let mut hash = Sha256::new();
    for dir in dirs {
        hash.update(to_bytes(dir));
        hash.update([0]);
    }
    hash.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn write_message(stream: &mut impl Write, launch: &Launch) -> std::io::Result<()> {
    let body = serde_json::to_vec(launch)?;
    stream.write_all(&(body.len() as u32).to_le_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn read_message(stream: &mut impl Read) -> std::io::Result<Launch> {
    let mut len = [0; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > MAX_MESSAGE {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; len as usize];
    stream.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

/// Обслуговує одного клієнта; помилка чи тиша закривають лише його.
fn serve(mut stream: impl Read + Write, requests: &async_channel::Sender<Request>) {
    let Ok(launch) = read_message(&mut stream) else { return };
    let (reply, accepted) = std::sync::mpsc::channel();
    if requests.send_blocking(Request { launch, reply }).is_ok() && accepted.recv().is_ok() {
        let _ = stream.write_all(&[ACCEPTED]);
        let _ = stream.flush();
    }
}

#[cfg(unix)]
use unix::claim_named;
#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        fs::File,
        os::{
            fd::AsRawFd as _,
            unix::{
                fs::{DirBuilderExt as _, OpenOptionsExt as _},
                net::{UnixListener, UnixStream},
            },
        },
        time::Instant,
    };

    /// Тека для сокета, доступна лише користувачеві.
    fn directory() -> Option<PathBuf> {
        let read = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        if let Some(runtime) = read("XDG_RUNTIME_DIR") {
            // У Flatpak між запусками спільна лише ця підтека.
            return Some(match std::env::var_os("FLATPAK_ID") {
                Some(id) => runtime.join("app").join(id),
                None => runtime,
            })
            .filter(|d| d.is_dir());
        }
        let dir = paths::cache_dir().join("run");
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
        Some(dir)
    }

    pub fn claim_named(name: &str, launch: &Launch, timeout: Duration) -> Claim {
        match directory() {
            Some(dir) => claim_in(&dir, name, launch, timeout),
            None => Claim::First(None),
        }
    }

    pub(super) fn claim_in(dir: &Path, name: &str, launch: &Launch, timeout: Duration) -> Claim {
        let socket = dir.join(format!("slicenv-{name}.sock"));
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(dir.join(format!("slicenv-{name}.lock")));
        let Ok(lock) = lock else { return Claim::First(None) };
        let deadline = Instant::now() + timeout;
        loop {
            // Замок живе, доки живий процес, тож після аварії він вільний, а старий сокет — сміття.
            if lock.try_lock().is_ok() {
                return Claim::First(listen(&socket, Some(lock)));
            }
            match send(&socket, launch, deadline) {
                Ok(()) => return Claim::Forwarded,
                // Попередник саме стартує або саме завершується.
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Err(err) => {
                    eprintln!("[instance] the running Slicenv does not answer ({err}); starting a new one");
                    return Claim::First(listen(&socket, None));
                }
            }
        }
    }

    fn send(socket: &Path, launch: &Launch, deadline: Instant) -> std::io::Result<()> {
        let mut stream = UnixStream::connect(socket)?;
        if !same_user(&stream) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let left = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
        stream.set_write_timeout(Some(left))?;
        stream.set_read_timeout(Some(left))?;
        write_message(&mut stream, launch)?;
        let mut reply = [0];
        stream.read_exact(&mut reply)?;
        if reply[0] == ACCEPTED { Ok(()) } else { Err(std::io::ErrorKind::InvalidData.into()) }
    }

    fn listen(socket: &Path, lock: Option<File>) -> Option<Requests> {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket)
            .and_then(|l| paths::fs_mode::set_mode(socket, 0o600).map(|()| l))
            .map_err(|err| eprintln!("[instance] {err}"))
            .ok()?;
        let (tx, rx) = async_channel::bounded(16);
        std::thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                let _lock = lock;
                for stream in listener.incoming() {
                    let Ok(stream) = stream else {
                        // Напр. вичерпано дескриптори: не крутити процесор.
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    };
                    if !same_user(&stream) || stream.set_read_timeout(Some(Duration::from_secs(2))).is_err() {
                        continue;
                    }
                    let tx = tx.clone();
                    let _ = std::thread::Builder::new().name("instance-client".into()).spawn(move || serve(stream, &tx));
                }
            })
            .ok()?;
        Some(rx)
    }

    /// Права теки вже не пускають чужих; це другий рубіж.
    #[cfg(target_os = "linux")]
    fn same_user(stream: &UnixStream) -> bool {
        let mut peer = libc::ucred { pid: 0, uid: u32::MAX, gid: 0 };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: вказівники дійсні на час виклику, `len` — розмір `peer`.
        let code = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut peer).cast(),
                &mut len,
            )
        };
        // SAFETY: `geteuid` не має передумов.
        code == 0 && peer.uid == unsafe { libc::geteuid() }
    }
    #[cfg(not(target_os = "linux"))]
    fn same_user(stream: &UnixStream) -> bool {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: вказівники дійсні на час виклику.
        unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid() }
    }
}

#[cfg(windows)]
use pipe::claim_named;
#[cfg(windows)]
mod pipe {
    use super::*;
    use std::{
        fs::File,
        os::windows::{
            fs::OpenOptionsExt as _,
            io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
        },
        time::Instant,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION},
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
                PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
            },
            Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// SID власника процесу рядком: з нього ж робиться дозвіл на канал.
    fn user_sid(process: HANDLE) -> Option<String> {
        let mut token = std::ptr::null_mut();
        // SAFETY: `token` дійсний на час виклику; буфер вирівняно під TOKEN_USER, його розмір
        // передано; рядок SID звільняється після копіювання.
        unsafe {
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut buffer = [0u64; 32];
            let mut len = 0;
            let size = size_of_val(&buffer) as u32;
            let ok = GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), size, &mut len);
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                return None;
            }
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Some(sid)
        }
    }

    fn current_sid() -> Option<String> {
        // SAFETY: псевдодескриптор поточного процесу закривати не треба.
        user_sid(unsafe { GetCurrentProcess() })
    }

    /// Екземпляр каналу лише для цього користувача, без доступу з мережі.
    fn create(name: &str, sid: &str, first: bool) -> Option<File> {
        let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: рядки завершено нулем, дескриптор живе до `LocalFree` після створення каналу.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            ) == 0
            {
                return None;
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 },
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                &attributes,
            );
            LocalFree(descriptor);
            (handle != INVALID_HANDLE_VALUE).then(|| File::from_raw_handle(handle))
        }
    }

    pub fn claim_named(name: &str, launch: &Launch, timeout: Duration) -> Claim {
        let name = format!(r"\\.\pipe\slicenv-{name}");
        let Some(sid) = current_sid() else { return Claim::First(None) };
        let deadline = Instant::now() + timeout;
        loop {
            // Перший екземпляр може створити лише один процес: це й замок.
            if let Some(pipe) = create(&name, &sid, true) {
                return Claim::First(listen(name, sid, pipe));
            }
            match send(&name, &sid, launch, deadline) {
                Ok(()) => return Claim::Forwarded,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Err(err) => {
                    eprintln!("[instance] the running Slicenv does not answer ({err}); starting a new one");
                    let pipe = create(&name, &sid, false);
                    return Claim::First(pipe.and_then(|pipe| listen(name, sid, pipe)));
                }
            }
        }
    }

    fn send(name: &str, sid: &str, launch: &Launch, deadline: Instant) -> std::io::Result<()> {
        // Чужий сервер з таким ім’ям не зможе діяти від нашого імені.
        let mut pipe =
            File::options().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(name)?;
        let mut pid = 0;
        // SAFETY: дескриптор каналу й `pid` дійсні; дескриптор процесу закриває OwnedHandle.
        let server = unsafe {
            GetNamedPipeServerProcessId(pipe.as_raw_handle().cast(), &mut pid);
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
        };
        if server.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `server` щойно відкрито, більше ним ніхто не володіє.
        let server = unsafe { OwnedHandle::from_raw_handle(server.cast()) };
        if user_sid(server.as_raw_handle().cast()).as_deref() != Some(sid) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        // Цей процес щойно запустила людина, тож право підняти вікно в нього є: передаємо його.
        // SAFETY: без передумов.
        unsafe { AllowSetForegroundWindow(pid) };
        let launch = launch.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        // Канал без тайм-аутів: чекає окремий потік, який зникне разом із процесом.
        std::thread::spawn(move || {
            let mut reply = [0];
            let result = write_message(&mut pipe, &launch).and_then(|()| pipe.read_exact(&mut reply));
            let _ = tx.send(result.map(|()| reply[0] == ACCEPTED));
        });
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(true)) => Ok(()),
            Ok(Err(err)) => Err(err),
            _ => Err(std::io::ErrorKind::TimedOut.into()),
        }
    }

    fn listen(name: String, sid: String, first: File) -> Option<Requests> {
        let (tx, rx) = async_channel::bounded(16);
        std::thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                let mut next = Some(first);
                loop {
                    let Some(pipe) = next.take().or_else(|| create(&name, &sid, false)) else {
                        std::thread::sleep(Duration::from_secs(1));
                        continue;
                    };
                    // SAFETY: дескриптор живий; без OVERLAPPED виклик чекає клієнта.
                    let connected = unsafe {
                        ConnectNamedPipe(pipe.as_raw_handle().cast(), std::ptr::null_mut()) != 0
                            || GetLastError() == ERROR_PIPE_CONNECTED
                    };
                    // Наступний екземпляр — до обслуговування: канал не зникає ні на мить.
                    next = create(&name, &sid, false);
                    if !connected {
                        continue;
                    }
                    let tx = tx.clone();
                    let _ = std::thread::Builder::new().name("instance-client".into()).spawn(move || {
                        serve(&pipe, &tx);
                        // SAFETY: дескриптор живий до кінця замикання.
                        unsafe {
                            FlushFileBuffers(pipe.as_raw_handle().cast());
                            DisconnectNamedPipe(pipe.as_raw_handle().cast());
                        }
                    });
                }
            })
            .ok()?;
        Some(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn claim(dir: &Path, name: &str, launch: &Launch, ms: u64) -> Claim {
        unix::claim_in(dir, name, launch, Duration::from_millis(ms))
    }
    #[cfg(windows)]
    fn claim(dir: &Path, name: &str, launch: &Launch, ms: u64) -> Claim {
        // Канали Windows спільні для машини: ім’я тесту — з його тимчасової теки.
        let unique = super::name(&[dir.join(name)]);
        claim_named(&unique, launch, Duration::from_millis(ms))
    }

    fn first(claim: Claim) -> Requests {
        match claim {
            Claim::First(Some(requests)) => requests,
            Claim::First(None) => panic!("канал не створено"),
            Claim::Forwarded => panic!("немає кому передавати"),
        }
    }

    #[test]
    fn the_second_start_hands_its_file_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let requests = first(claim(dir.path(), "a", &Launch::default(), 2000));
        let ui = std::thread::spawn(move || requests.recv_blocking().unwrap().accept());
        let file = dir.path().join("Тіло 1.3mf");
        let files = vec![file, dir.path().join("друга.stl")];
        let launch = Launch::new(files.clone(), false);
        assert!(matches!(claim(dir.path(), "a", &launch, 5000), Claim::Forwarded));
        assert_eq!(ui.join().unwrap().paths(), files);
    }

    #[test]
    fn other_directories_are_another_instance() {
        let dir = tempfile::tempdir().unwrap();
        let one = first(claim(dir.path(), "one", &Launch::default(), 500));
        let two = first(claim(dir.path(), "two", &Launch::default(), 500));
        assert!(one.is_empty() && two.is_empty());
        let names = ["/a", "/b"].map(|p| name(&[p.into(), "/d".into()]));
        assert_ne!(names[0], names[1]);
    }

    /// Процес живий, але потік інтерфейсу мовчить.
    #[test]
    fn a_hung_instance_does_not_block_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let _hung = first(claim(dir.path(), "a", &Launch::default(), 500));
        let started = std::time::Instant::now();
        let _requests = first(claim(dir.path(), "a", &Launch::default(), 400));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_dead_socket_is_replaced_and_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("slicenv-a.sock");
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        let _requests = first(claim(dir.path(), "a", &Launch::default(), 500));
        assert_eq!(std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn oversized_and_broken_messages_are_refused() {
        assert!(read_message(&mut &(MAX_MESSAGE + 1).to_le_bytes()[..]).is_err());
        assert!(read_message(&mut &[2, 0, 0, 0, b'{', b'x'][..]).is_err());
        let launch = Launch { background: true, ..Launch::default() };
        let mut buffer = Vec::new();
        write_message(&mut buffer, &launch).unwrap();
        assert_eq!(read_message(&mut &buffer[..]).unwrap(), launch);
    }
}
