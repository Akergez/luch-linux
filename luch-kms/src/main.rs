//! luch-kms: see src/kms.c. Kept as a separate, minimal binary so only it needs CAP_SYS_ADMIN.
//!
//! `luch-kms --serve SOCKET [--uid N]` runs it as a small root service instead (for a sandboxed luchd, e.g. in
//! Flatpak, where file capabilities do not work): each connection to SOCKET sends one line of options
//! (`--size WxH --fps N --kbps N --codec h264|hevc|av1|raw-nv12 [--encode cpu]`), then gets the same stream and control a
//! child would (packets out, `k` in, end of connection quits). The socket belongs to `--uid` and is mode 0600.
use std::ffi::{c_char, c_int, c_ulong, CString, OsStr, OsString};
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{fchown, OpenOptionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

extern "C" {
    fn luch_kms_main(argc: c_int, argv: *const *const c_char) -> c_int;
    fn getauxval(kind: c_ulong) -> c_ulong;
    fn clearenv() -> c_int;
}

/// The kernel's mark on a program that runs with more rights than whoever started it: file capabilities, set-uid.
const AT_SECURE: c_ulong = 23;

/// Whether a variable is one of luch-kms's own settings.
fn own(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"LUCH_")
}

/// With privileges (`setcap`), nothing of the caller's environment stays but luch-kms's own settings: the graphics
/// libraries it loads take paths of code from there, and not all of them hold back in such a process.
fn drop_foreign_environment() {
    // SAFETY: reads a value the kernel gave this process.
    if unsafe { getauxval(AT_SECURE) } == 0 {
        return;
    }
    let kept = privileged_environment(std::env::vars_os().collect());
    // SAFETY: first thing in main, so nothing else is reading the environment.
    unsafe { clearenv() };
    for (name, value) in kept {
        std::env::set_var(name, value);
    }
}

/// The environment luch-kms runs in with privileges, of the caller's `vars`: its own settings, and the shader caches
/// off whatever the caller said. Without HOME in the environment Mesa still finds the caller's, and would load shaders
/// cached there.
fn privileged_environment(vars: Vec<(OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let mut kept: Vec<(OsString, OsString)> = vars.into_iter().filter(|(n, _)| own(n)).collect();
    kept.push(("MESA_SHADER_CACHE_DISABLE".into(), "true".into()));
    // NVIDIA's driver keeps its own cache, also found without HOME.
    kept.push(("__GL_SHADER_DISK_CACHE".into(), "0".into()));
    kept
}

/// One option line from a client: only the options the grabber takes, with plain values.
fn options(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut it = line.split_whitespace();
    while let Some(k) = it.next() {
        let v = it.next()?;
        let ok = match k {
            "--size" => v
                .split_once('x')
                .is_some_and(|(w, h)| w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok()),
            "--fps" | "--kbps" | "--keepalive-ms" | "--max-fps" => v.parse::<u32>().is_ok(),
            "--codec" => ["h264", "hevc", "av1", "raw-nv12"].contains(&v),
            // H.264 on the CPU at once: luchd's last rung, after the GPU's encoders refused.
            "--encode" => ["va", "cpu"].contains(&v),
            "--profile" => ["constrained_baseline", "main", "high"].contains(&v),
            _ => false,
        };
        if !ok {
            return None;
        }
        out.push(k.to_string());
        out.push(v.to_string());
    }
    Some(out)
}

/// The serving socket at `path`: mode 0600, `uid`'s, in a directory made `uid`'s. Root runs this in a directory that
/// user owns (`$XDG_RUNTIME_DIR`), so no link there may be followed: the directory is opened once, not through a link,
/// and the socket is made inside it as that user, leaving no owner or mode to change by name.
fn listen(path: &Path, uid: Option<u32>) -> std::io::Result<UnixListener> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    if uid.is_some() {
        fchown(&dir, uid, None)?;
    }
    let socket = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name);
    as_user(uid, || {
        // A link there goes, not what it points at.
        let _ = std::fs::remove_file(&socket);
        // Born 0600.
        // SAFETY: sets this process's file mode mask and puts it back; nothing else creates files meanwhile.
        let mask = unsafe { libc::umask(0o177) };
        let listener = UnixListener::bind(&socket);
        // SAFETY: as above.
        unsafe { libc::umask(mask) };
        listener
    })
}

/// `make` with the file system seeing this thread as `uid`: what it creates is theirs, and it can do no more there
/// than they could.
fn as_user<T>(uid: Option<u32>, make: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let Some(uid) = uid else { return make() };
    // SAFETY: changes only this thread's file system identity, put back below. It reports no failure: asking for an
    // impossible one (-1) afterwards tells which is in force.
    let before = unsafe { libc::setfsuid(uid) } as u32;
    let made = if unsafe { libc::setfsuid(u32::MAX) } as u32 == uid {
        make()
    } else {
        Err(std::io::ErrorKind::PermissionDenied.into())
    };
    // SAFETY: as above.
    unsafe { libc::setfsuid(before) };
    made
}

fn serve(path: &str, uid: Option<u32>) -> std::io::Result<()> {
    let listener = listen(Path::new(path), uid)?;
    eprintln!("luch-kms: serving {path}");
    let exe = std::env::current_exe()?;
    for conn in listener.incoming() {
        let Ok(mut conn) = conn else { continue };
        // The first line, read byte by byte so nothing of the stream is swallowed.
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        while line.len() < 256
            && conn.read(&mut b).map(|n| n == 1).unwrap_or(false)
            && b[0] != b'\n'
        {
            line.push(b[0]);
        }
        let Some(args) = options(&String::from_utf8_lossy(&line)) else {
            eprintln!("luch-kms: refused options");
            continue;
        };
        let Ok(input) = conn.try_clone() else {
            continue;
        };
        // One child per client and the loop goes on: two receivers can be shown to at once, and a session that is still
        // running (a phone left on) must not keep the next one waiting with a black picture.
        if let Ok(mut child) = Command::new(&exe)
            .args(args)
            .stdin(Stdio::from(OwnedFd::from(input)))
            .stdout(Stdio::from(OwnedFd::from(conn)))
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
    Ok(())
}

const USAGE: &str = "\
luch-kms: the screen straight from KMS, encoded on the GPU or CPU, for luchd (it starts it; nothing to run by hand)

usage: luch-kms [--size WxH] [--fps N] [--kbps N] [--codec h264|hevc|av1|raw-nv12] [--encode va|cpu]
                [--profile NAME] [--keepalive-ms N] [--max-fps N] [--bench]
                                    packets on stdout, `k` on stdin for a key frame, EOF quits;
                                    raw-nv12: uncompressed BT.709 limited-range Y then interleaved UV,
                                    even dimensions, no row padding, one key packet per frame;
                                    --bench: no packets, timing on stderr;
                                    an encoder that refuses exits with status 3,
                                    its last words starting \"encoder refused: \"
       luch-kms --serve SOCKET [--uid N]
                                    the same for a sandboxed luchd, one client a connection (as root)
       luch-kms --version | --help";

/// What luch-kms' command line asks for.
#[derive(Debug, PartialEq)]
enum Run {
    /// The grabber, with its options as given.
    Grab,
    Serve(String, Option<u32>),
    Print(String),
    Wrong(String),
}

fn command(args: &[String]) -> Run {
    match args {
        [a] if a == "--version" || a == "-V" => {
            return Run::Print(format!("luch-kms {}", env!("CARGO_PKG_VERSION")))
        }
        [a] if a == "--help" || a == "-h" => return Run::Print(USAGE.into()),
        _ => {}
    }
    if args.first().is_some_and(|a| a == "--serve") {
        return match args {
            [_, path] if !path.starts_with('-') => Run::Serve(path.clone(), None),
            [_, path, uid, n] if !path.starts_with('-') && uid == "--uid" => match n.parse() {
                Ok(n) => Run::Serve(path.clone(), Some(n)),
                Err(_) => Run::Wrong(format!("--uid takes a number, not {n}\n\n{USAGE}")),
            },
            _ => Run::Wrong(USAGE.into()),
        };
    }
    // The grabber's options, checked as a client's are; --bench anywhere among them.
    let line: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--bench")
        .collect();
    match options(&line.join(" ")) {
        Some(_)
            if line
                .iter()
                .all(|a| !a.is_empty() && !a.contains(char::is_whitespace)) =>
        {
            Run::Grab
        }
        _ => Run::Wrong(format!("luch-kms takes no {}\n\n{USAGE}", args.join(" "))),
    }
}

fn main() {
    drop_foreign_environment(); // before any library gets to read it
    let args: Vec<String> = std::env::args().collect();
    match command(&args[1..]) {
        Run::Grab => {}
        Run::Serve(path, uid) => {
            if serve(&path, uid).is_err() {
                eprintln!("luch-kms: cannot serve {path}");
                std::process::exit(1);
            }
            return;
        }
        Run::Print(s) => {
            // Quietly when stdout is closed (`luch-kms --help | head -1`): no panic.
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "{s}");
            return;
        }
        Run::Wrong(s) => {
            eprintln!("{s}");
            std::process::exit(2);
        }
    }
    let args: Vec<CString> = args.into_iter().map(|a| CString::new(a).unwrap()).collect();
    let ptrs: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
    // SAFETY: argv-style array of valid C strings that outlives the call.
    std::process::exit(unsafe { luch_kms_main(ptrs.len() as c_int, ptrs.as_ptr()) });
}

#[cfg(test)]
mod tests {
    use super::{command, listen, options, own, privileged_environment, Run, USAGE};
    use std::ffi::OsString;

    fn run(a: &[&str]) -> Run {
        command(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn only_the_grabbers_own_options_start_it() {
        assert_eq!(run(&[]), Run::Grab);
        assert_eq!(
            run(&[
                "--size",
                "1920x1080",
                "--fps",
                "60",
                "--kbps",
                "20000",
                "--codec",
                "av1"
            ]),
            Run::Grab
        );
        assert_eq!(run(&["--bench", "--size", "1280x720"]), Run::Grab);
        assert_eq!(
            run(&["--version"]),
            Run::Print(format!("luch-kms {}", env!("CARGO_PKG_VERSION")))
        );
        assert_eq!(run(&["-h"]), Run::Print(USAGE.into()));
        assert_eq!(
            run(&["--serve", "/run/luch/kms"]),
            Run::Serve("/run/luch/kms".into(), None)
        );
        assert_eq!(
            run(&["--serve", "/run/luch/kms", "--uid", "1000"]),
            Run::Serve("/run/luch/kms".into(), Some(1000))
        );
        for wrong in [
            &["--verbose"][..],
            &["--size"],
            &["--codec", "vp9"],
            &["--size", "1920x1080", "--version"],
            &["--serve"],
            &["--serve", "/run/luch/kms", "--uid", "me"],
            &["--size", "1920x1080 --fps"],
        ] {
            assert!(matches!(run(wrong), Run::Wrong(_)), "{wrong:?}");
        }
    }

    #[test]
    fn with_privileges_only_its_own_variables_are_kept() {
        for name in ["LUCH_KMS_CARD", "LUCH_ASPECT"] {
            assert!(own(name.as_ref()), "{name}");
        }
        for name in [
            "PATH",
            "__EGL_VENDOR_LIBRARY_DIRS",
            "LIBGL_DRIVERS_PATH",
            "MY_LUCH_",
            "luch_x",
        ] {
            assert!(!own(name.as_ref()), "{name}");
        }
    }

    #[test]
    fn the_serving_socket_is_made_through_no_link() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
        use std::os::unix::net::UnixStream;
        let root = std::env::temp_dir().join(format!("luch-kms-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        let me = std::fs::metadata("/proc/self").unwrap().uid();
        let mode = |p: &str| {
            let meta = std::fs::symlink_metadata(root.join(p)).unwrap();
            meta.permissions().mode() & 0o777
        };
        let socket = root.join("luch/kms.sock");

        // A link where the directory should be: refused, and nothing made behind it.
        symlink(root.join("elsewhere"), root.join("luch")).unwrap();
        assert!(listen(&socket, Some(me)).is_err());
        assert!(!root.join("elsewhere/kms.sock").exists());

        // A link where the socket should be: replaced, its target left as it was.
        std::fs::remove_file(root.join("luch")).unwrap();
        std::fs::create_dir(root.join("luch")).unwrap();
        std::fs::write(root.join("other"), "x").unwrap();
        std::fs::set_permissions(root.join("other"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        symlink(root.join("other"), &socket).unwrap();
        let _listener = listen(&socket, Some(me)).unwrap();
        assert_eq!(std::fs::symlink_metadata(&socket).unwrap().uid(), me);
        if me != 0 {
            assert!(
                listen(&socket, Some(me.wrapping_add(1))).is_err(),
                "only root may make one for someone else"
            );
        }
        let _listener = listen(&socket, Some(me)).unwrap();
        assert_eq!(mode("other"), 0o644);
        assert_eq!(std::fs::read(root.join("other")).unwrap(), b"x");
        assert_eq!(mode("luch/kms.sock"), 0o600);
        UnixStream::connect(&socket).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_client_names_a_supported_codec() {
        for codec in ["h264", "hevc", "av1", "raw-nv12"] {
            let line = format!("--size 1920x1080 --fps 60 --kbps 20000 --codec {codec}");
            assert_eq!(options(&line).unwrap().last().unwrap(), codec);
        }
        assert_eq!(
            run(&["--codec", "raw-nv12", "--size", "854x480", "--fps", "24"]),
            Run::Grab
        );
        assert!(options("--codec vp9").is_none());
        // A Miracast sink's session: a promised profile, and a frame every 16 ms on a still screen.
        assert!(options(
            "--codec h264 --profile constrained_baseline --keepalive-ms 16 --max-fps 60"
        )
        .is_some());
        assert!(options("--max-fps fast").is_none());
        assert!(options("--profile main10").is_none());
        assert!(options("--keepalive-ms soon").is_none());
        assert!(
            options("--codec av1 --card /dev/dri/card0").is_none(),
            "only the grabber's options"
        );
        assert!(options("--size big").is_none());
    }

    /// luchd's last rung of the fast mode: H.264 on the CPU, asked for (an encoder on the GPU that opened and then
    /// refused its first frames).
    #[test]
    fn a_client_may_ask_for_the_cpu() {
        for way in ["va", "cpu"] {
            let line = format!("--codec h264 --encode {way}");
            assert_eq!(options(&line).unwrap().last().unwrap(), way);
        }
        assert!(options("--encode gpu").is_none());
        assert_eq!(run(&["--codec", "h264", "--encode", "cpu"]), Run::Grab);
    }

    extern "C" {
        fn luch_kms_encoder_refusal(
            render: *const std::ffi::c_char,
            codec: *const std::ffi::c_char,
            cpu: std::ffi::c_int,
            why: *mut std::ffi::c_char,
            n: usize,
        ) -> std::ffi::c_int;
    }

    /// Whether luch-kms' encoder opens on `render` (as it does for a show, at a small size), and its words if not.
    fn refusal(render: &str, codec: &str, cpu: bool) -> Option<String> {
        let (render, codec) = (
            std::ffi::CString::new(render).unwrap(),
            std::ffi::CString::new(codec).unwrap(),
        );
        let mut why = [0 as std::ffi::c_char; 256];
        // SAFETY: valid C strings and a buffer of its length; the C side NUL-terminates it.
        let r = unsafe {
            luch_kms_encoder_refusal(
                render.as_ptr(),
                codec.as_ptr(),
                cpu as std::ffi::c_int,
                why.as_mut_ptr(),
                why.len(),
            )
        };
        // SAFETY: NUL-terminated by the C side (zeroed before).
        (r != 0).then(|| {
            unsafe { std::ffi::CStr::from_ptr(why.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
    }

    /// AV1 and HEVC have no fallback in luch-kms: without their VA-API encoder it refuses, in words that say so (and
    /// that luchd tells from a screen that is off or a missing permission). H.264 goes to the CPU instead.
    #[test]
    fn an_encoder_that_will_not_open_is_a_refusal() {
        let nowhere = "/nonexistent/renderD199";
        for codec in ["av1_vaapi", "hevc_vaapi"] {
            let why = refusal(nowhere, codec, false).expect("refused");
            assert!(why.contains(codec) || why.contains("vaapi"), "{why}");
        }
        // This FFmpeg's software H.264 (CI's has libx264): no refusal, with or without the CPU asked for.
        let has_sw = refusal(nowhere, "h264_vaapi", true).is_none();
        if has_sw {
            assert_eq!(refusal(nowhere, "h264_vaapi", false), None);
        } else {
            assert!(refusal(nowhere, "h264_vaapi", false).is_some());
        }
    }

    extern "C" {
        fn luch_kms_frag_source(uv: std::ffi::c_int, n: std::ffi::c_int) -> *mut std::ffi::c_char;
        fn luch_kms_shaders_refusal(
            n: std::ffi::c_int,
            why: *mut std::ffi::c_char,
            len: usize,
        ) -> std::ffi::c_int;
        fn luch_kms_broke(
            dry: *mut std::ffi::c_int,
            got: std::ffi::c_int,
            given: std::ffi::c_long,
            fail_after: std::ffi::c_long,
        ) -> *const std::ffi::c_char;
        fn luch_kms_pace(
            p: *mut Pace,
            now: i64,
            changed: std::ffi::c_int,
            force: std::ffi::c_int,
        ) -> std::ffi::c_int;
        fn luch_kms_paced(p: *mut Pace, taken: i64, sent: i64);
    }

    /// kms.c's LuchPace.
    #[repr(C)]
    #[derive(Default)]
    struct Pace {
        keepalive_us: i64,
        slot_us: i64,
        due_us: i64,
        last_out: i64,
    }

    /// Pictures in a second of the grab loop as luchd runs it (`--keepalive-ms`, `--max-fps`, 0 for none): a poll
    /// every `tick_us`, a picture taking `busy_us` to convert and encode, the screen flipping every `flip_us` (0:
    /// still). Returns the pictures in the second second and how much of it the loop spent idle (0..1).
    fn paced(
        keepalive_ms: i64,
        max_fps: i64,
        busy_us: i64,
        flip_us: i64,
        tick_us: i64,
    ) -> (usize, f64) {
        let mut p = Pace {
            keepalive_us: keepalive_ms * 1000,
            slot_us: if max_fps > 0 { 1_000_000 / max_fps } else { 0 },
            ..Default::default()
        };
        let (mut t, mut frames, mut last_flip, mut busy) = (0i64, 0, -1i64, 0i64);
        while t < 2_000_000 {
            let flip = if flip_us > 0 { t / flip_us } else { 0 };
            let changed = flip != last_flip;
            // SAFETY: a valid pointer to a #[repr(C)] copy of the C struct.
            if unsafe { luch_kms_pace(&mut p, t, changed as _, 0) } != 0 {
                last_flip = flip;
                let taken = t;
                t += busy_us;
                unsafe { luch_kms_paced(&mut p, taken, t) };
                if taken >= 1_000_000 {
                    frames += 1;
                    busy += busy_us;
                }
            }
            t += tick_us;
        }
        (frames, 1.0 - busy as f64 / 1e6)
    }

    fn paced_fps(keepalive_ms: i64, max_fps: i64, busy_us: i64, flip_us: i64) -> usize {
        // A tick a bit over 1 ms, as poll's 1 ms timeout is: not in step with the frame slots.
        paced(keepalive_ms, max_fps, busy_us, flip_us, 1_070).0
    }

    /// A still screen at 1080p, seen live: 4.6 ms a picture made it 48 a second (the repeat was timed from the end of
    /// the encode, 16 + 4.6 + the poll's tick). The repeat is timed from the picture's capture, a slot's quarter early
    /// as a flip is: the mode's rate, as on a moving screen, at 60, 50 and 30 a second; and never above `--max-fps` on
    /// a 144 Hz screen.
    #[test]
    fn a_still_screen_gets_the_full_rate_however_long_a_picture_takes() {
        for busy in [300, 4_600, 9_000, 13_000, 15_000] {
            let fps = paced_fps(16, 60, busy, 0);
            assert!((59..=61).contains(&fps), "{busy} µs a picture: {fps} fps");
        }
        // Between the keepalive (16 ms) and the slot (16.7 ms): as fast as the loop goes, no cliff.
        let fps = paced_fps(16, 60, 16_300, 0);
        assert!((55..=61).contains(&fps), "16.3 ms a picture: {fps}");
        let fps = paced_fps(20, 50, 18_000, 0);
        assert!(
            (49..=51).contains(&fps),
            "a 50 fps mode, 18 ms a picture: {fps}"
        );
        let fps = paced_fps(33, 30, 31_000, 0);
        assert!(
            (29..=31).contains(&fps),
            "a 30 fps mode, 31 ms a picture: {fps}"
        );
        let fps = paced_fps(20, 50, 4_600, 0);
        assert!((49..=51).contains(&fps), "a 50 fps mode: {fps}");
        let fps = paced_fps(33, 30, 4_600, 0);
        assert!((29..=31).contains(&fps), "a 30 fps mode: {fps}");
        let fps = paced_fps(16, 60, 4_600, 6_944);
        assert!((59..=61).contains(&fps), "a 144 Hz screen: {fps}");
        let fps = paced_fps(16, 60, 4_600, 16_667);
        assert!((59..=61).contains(&fps), "a 60 Hz screen: {fps}");
    }

    /// A Luch receiver's still screen (no `--max-fps`, a repeat at half the rate): about 30 a second when a picture
    /// is quick; when one takes longer than the repeat's time (the CPU at a big size), the loop still rests between
    /// them instead of encoding back to back.
    #[test]
    fn a_slow_picture_on_a_still_screen_leaves_the_loop_time_to_rest() {
        let (fps, _) = paced(33, 0, 2_000, 0, 1_070);
        assert!((28..=31).contains(&fps), "{fps}");
        let (fps, idle) = paced(33, 0, 45_000, 0, 1_070);
        assert!(idle > 0.2, "{fps} a second, {:.0}% idle", idle * 100.0);
    }

    /// The layer counts luch-kms tries, as programs() does: six, then three, then one.
    const LAYER_TRIES: [i32; 3] = [6, 3, 1];

    /// The fragment shader luch-kms builds for `n` layers (Y, or UV with `uv`).
    fn frag_source(uv: bool, n: i32) -> String {
        // SAFETY: returns a malloc'ed NUL-terminated string (or exits on no memory), freed here.
        unsafe {
            let p = luch_kms_frag_source(uv as std::ffi::c_int, n);
            let s = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            libc::free(p.cast());
            s
        }
    }

    /// NVIDIA's GLSL compiler takes no sampler as a function's parameter (LUCH-3N: "error C1102: incompatible type
    /// for parameter #2"), though GLSL ES allows it: every layer's texture is read where its sampler is named, so a
    /// sampler's type is never written between a function's parentheses.
    #[test]
    fn no_shader_function_takes_a_sampler() {
        for n in LAYER_TRIES {
            for uv in [false, true] {
                let src = frag_source(uv, n);
                let mut depth = 0i32;
                for (at, ch) in src.char_indices() {
                    match ch {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ if depth > 0 && src[at..].starts_with("sampler") => {
                            let line = src[..at].matches('\n').count() + 1;
                            panic!("{n} layer(s), uv {uv}: a sampler in parentheses on line {line}:\n{src}");
                        }
                        _ => {}
                    }
                }
                for i in 0..n {
                    assert!(
                        src.contains(&format!("texture(l{i},")),
                        "{n} layer(s): l{i} is not read\n{src}"
                    );
                }
            }
        }
    }

    /// Every program luch-kms may ask a driver for builds, here on Mesa's software GL (llvmpipe, EGL surfaceless).
    /// Without a GLES 3 context to build them in (no Mesa), there is nothing to check.
    #[test]
    fn the_shaders_build() {
        for n in LAYER_TRIES {
            let mut why = [0 as std::ffi::c_char; 2048];
            // SAFETY: a buffer of its length; the C side NUL-terminates it.
            let r = unsafe { luch_kms_shaders_refusal(n, why.as_mut_ptr(), why.len()) };
            // SAFETY: NUL-terminated by the C side.
            let why = unsafe { std::ffi::CStr::from_ptr(why.as_ptr()) }.to_string_lossy();
            if r < 0 {
                // CI has Mesa (LUCH_KMS_GL_REQUIRED=1): a missing context there is a failure, not a skip.
                assert!(
                    std::env::var_os("LUCH_KMS_GL_REQUIRED").is_none(),
                    "no EGL/GLES 3 context, and CI asks for one"
                );
                eprintln!("no EGL/GLES 3 context here: the shaders are not built");
                return;
            }
            assert_eq!(r, 0, "{n} layer(s): {why}");
            eprintln!("{n} layer(s): the shaders build on {why}");
        }
    }

    /// What one picture given to the encoder came to: None while the show goes on, else why its encoder broke.
    fn broke(dry: &mut i32, got: bool, given: i64, fail_after: i64) -> Option<String> {
        // SAFETY: a valid pointer; the C side returns NULL or a static string.
        let w = unsafe { luch_kms_broke(dry, got as std::ffi::c_int, given as _, fail_after as _) };
        (!w.is_null()).then(|| {
            unsafe { std::ffi::CStr::from_ptr(w) }
                .to_string_lossy()
                .into_owned()
        })
    }

    /// An encoder that took pictures and gave none for a long while has stopped (a GPU that reset, a driver gone
    /// wrong): luch-kms ends as for a refusal, and luchd goes on with the next rung of its ladder. A packet out in
    /// between starts the count again. LUCH_ENCODER=fail-after:N breaks it on purpose, for a test of that.
    #[test]
    fn an_encoder_that_gives_no_pictures_broke_mid_show() {
        let mut dry = 0;
        for given in 1..120 {
            assert_eq!(broke(&mut dry, false, given, 0), None);
        }
        assert_eq!(broke(&mut dry, true, 120, 0), None);
        for given in 121..240 {
            assert_eq!(broke(&mut dry, false, given, 0), None);
        }
        assert_eq!(
            broke(&mut dry, false, 240, 0).as_deref(),
            Some("no picture out of the encoder for 120 pictures in")
        );
        let mut dry = 0;
        assert_eq!(broke(&mut dry, true, 299, 300), None);
        assert_eq!(
            broke(&mut dry, true, 300, 300).as_deref(),
            Some("LUCH_ENCODER=fail-after: broken on purpose")
        );
    }

    extern "C" {
        fn luch_kms_import_attrs(
            fd: std::ffi::c_int,
            fourcc: u32,
            w: std::ffi::c_int,
            h: std::ffi::c_int,
            modifier: u64,
            nplanes: std::ffi::c_int,
            offsets: *const u32,
            pitches: *const u32,
            out: *mut isize,
            cap: std::ffi::c_int,
        ) -> std::ffi::c_int;
        fn luch_kms_fb_modifier(flags: u32, modifier: u64) -> u64;
    }

    /// DRM_FORMAT_MOD_INVALID: no modifier.
    const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
    /// DRM_MODE_FB_MODIFIERS: the framebuffer was made with a modifier.
    const FB_MODIFIERS: u32 = 2;
    /// EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, _HI_EXT.
    const MODIFIER_LO: isize = 0x3443;
    const MODIFIER_HI: isize = 0x3444;

    /// The attribute keys (every other entry, up to EGL_NONE) egl_import gives for a one-plane buffer.
    fn import_keys(modifier: u64) -> Vec<isize> {
        let mut out = [0isize; 64];
        // SAFETY: one plane's offset and pitch, and a buffer of 64 attributes.
        let n = unsafe {
            luch_kms_import_attrs(
                3,
                0x3432_5258,
                1920,
                1080,
                modifier,
                1,
                &0,
                &7680,
                out.as_mut_ptr(),
                64,
            )
        };
        out[..n as usize].iter().step_by(2).copied().collect()
    }

    /// A framebuffer made without a modifier (no DRM_MODE_FB_MODIFIERS: X11 drivers, an older compositor) reads back
    /// with modifier 0, which is LINEAR: told so, EGL would read a tiled buffer as rows and scramble the picture.
    /// It is imported with no modifier at all, as the driver laid it out (Sunshine's kmsgrab does the same).
    #[test]
    fn a_framebuffer_without_a_modifier_is_imported_with_none() {
        // SAFETY: plain values.
        let (implicit, tiled) = unsafe {
            (
                luch_kms_fb_modifier(0, 0),
                luch_kms_fb_modifier(FB_MODIFIERS, 0x0300_0000_0060_6015),
            )
        };
        assert_eq!(implicit, MOD_INVALID);
        assert_eq!(
            tiled, 0x0300_0000_0060_6015,
            "NVIDIA's block-linear modifier as given"
        );
        // SAFETY: a plain value.
        assert_eq!(
            unsafe { luch_kms_fb_modifier(FB_MODIFIERS, 0) },
            0,
            "LINEAR when said so"
        );
        let keys = import_keys(MOD_INVALID);
        assert!(
            !keys.contains(&MODIFIER_LO) && !keys.contains(&MODIFIER_HI),
            "{keys:x?}"
        );
        let keys = import_keys(0x0300_0000_0060_6015);
        assert!(
            keys.contains(&MODIFIER_LO) && keys.contains(&MODIFIER_HI),
            "{keys:x?}"
        );
        assert_eq!(*keys.last().unwrap(), 0x3038, "EGL_NONE last");
    }

    extern "C" {
        fn luch_kms_read_format(
            channels: std::ffi::c_int,
            impl_format: std::ffi::c_int,
            impl_type: std::ffi::c_int,
            bpp: *mut std::ffi::c_int,
        ) -> std::ffi::c_int;
        fn luch_kms_modifier_verdict(
            modifier: u64,
            listed: *const u64,
            n: std::ffi::c_int,
        ) -> std::ffi::c_int;
        fn luch_kms_no_screen_words(
            nvidia: std::ffi::c_int,
            modeset: *const std::ffi::c_char,
            nvidia_connected: std::ffi::c_int,
            other_connected: std::ffi::c_int,
            out: *mut std::ffi::c_char,
            n: usize,
        );
        fn luch_kms_has_encoder(name: *const std::ffi::c_char) -> std::ffi::c_int;
        fn luch_kms_firmware_fb(driver: *const std::ffi::c_char) -> std::ffi::c_int;
        fn luch_kms_encoder_refusal_as(
            render: *const std::ffi::c_char,
            codec: *const std::ffi::c_char,
            cpu: std::ffi::c_int,
            nvidia: std::ffi::c_int,
            why: *mut std::ffi::c_char,
            n: usize,
        ) -> std::ffi::c_int;
        fn luch_kms_unread_gives_up(
            ticks: *const i64,
            on_screen: *const std::ffi::c_int,
            shown: *const std::ffi::c_int,
            n: std::ffi::c_int,
        ) -> std::ffi::c_int;
    }

    const GL_RED: i32 = 0x1903;
    const GL_RG: i32 = 0x8227;
    const GL_RGBA: i32 = 0x1908;
    const GL_BGRA: i32 = 0x80E1;
    const GL_UNSIGNED_BYTE: i32 = 0x1401;
    const GL_FLOAT: i32 = 0x1406;

    fn read_format(channels: i32, format: i32, kind: i32) -> (i32, i32) {
        let mut bpp = 0;
        // SAFETY: plain values and an int to write.
        let f = unsafe { luch_kms_read_format(channels, format, kind, &mut bpp) };
        (f, bpp)
    }

    /// GLES 3 promises glReadPixels only RGBA bytes, and one more pair the driver names: the Y (R8) and UV (RG8)
    /// planes are read as GL_RED and GL_RG where it names those (Mesa does), else as RGBA, four bytes a pixel, never
    /// in a pair it refuses (GL_INVALID_OPERATION: an empty, green picture for the CPU's or NVENC's encoder).
    #[test]
    fn planes_are_read_back_in_a_pair_the_driver_takes() {
        assert_eq!(read_format(1, GL_RED, GL_UNSIGNED_BYTE), (GL_RED, 1));
        assert_eq!(read_format(2, GL_RG, GL_UNSIGNED_BYTE), (GL_RG, 2));
        assert_eq!(read_format(1, GL_RGBA, GL_UNSIGNED_BYTE), (GL_RGBA, 4));
        assert_eq!(read_format(2, GL_RED, GL_UNSIGNED_BYTE), (GL_RGBA, 4));
        assert_eq!(read_format(1, GL_BGRA, GL_UNSIGNED_BYTE), (GL_RGBA, 4));
        assert_eq!(read_format(1, GL_RED, GL_FLOAT), (GL_RGBA, 4));
        assert_eq!(
            read_format(2, 0, 0),
            (GL_RGBA, 4),
            "a driver that names nothing"
        );
    }

    /// Why EGL would not take a scanout buffer, as the driver's list of modifiers for its format tells it
    /// (eglQueryDmaBufModifiersEXT): the words luch-kms ends with instead of showing nothing (NVIDIA's block-linear
    /// modifiers are not Mesa's, and a buffer from one GPU may be offered to another's EGL).
    #[test]
    fn a_buffer_egl_refuses_is_told_by_its_modifier() {
        let listed = [0u64, 0x0300_0000_0060_6015];
        let verdict = |m: u64, l: &[u64]| {
            // SAFETY: a slice and its length.
            unsafe { luch_kms_modifier_verdict(m, l.as_ptr(), l.len() as std::ffi::c_int) }
        };
        assert_eq!(verdict(0x0300_0000_0060_6015, &listed), 0, "listed");
        assert_eq!(verdict(0x0300_0000_0060_6014, &listed), 1, "not listed");
        assert_eq!(verdict(0, &[]), 2, "the driver lists none");
        assert_eq!(verdict(MOD_INVALID, &listed), 3, "no modifier");
    }

    /// What luch-kms says when no plane shows a picture: of NVIDIA's card (`nvidia`), its modesetting switch, whether it
    /// has a display connected, and whether another GPU's card has one.
    fn no_screen_words(nvidia: bool, modeset: &str, nvidia_on: bool, other_on: bool) -> String {
        let m = std::ffi::CString::new(modeset).unwrap();
        let mut out = [0 as std::ffi::c_char; 512];
        // SAFETY: a C string and a buffer of its length; the C side NUL-terminates it.
        unsafe {
            luch_kms_no_screen_words(
                nvidia as std::ffi::c_int,
                m.as_ptr(),
                nvidia_on as std::ffi::c_int,
                other_on as std::ffi::c_int,
                out.as_mut_ptr(),
                out.len(),
            );
            std::ffi::CStr::from_ptr(out.as_ptr())
        }
        .to_string_lossy()
        .into_owned()
    }

    const OFF: &str = "the screen is off or asleep: no display shows a picture now";

    /// NVIDIA's driver without kernel modesetting (nvidia-drm.modeset=0, the default before driver 560) has no
    /// planes to read: that is said, with the way out, and not taken for a screen that is off (which luchd keeps
    /// quiet about as nobody's failure). On a laptop with Intel's or AMD's GPU too (Optimus), whose display is on the
    /// other GPU, a sleeping screen is still a screen that is off.
    #[test]
    fn nvidia_without_modesetting_is_not_a_screen_that_is_off() {
        let nv = no_screen_words(true, "N", false, false);
        assert!(!nv.contains("the screen is off"), "{nv}");
        assert!(nv.contains("nvidia-drm.modeset=1"), "{nv}");
        assert_eq!(
            no_screen_words(true, "N", false, true),
            OFF,
            "Optimus, Intel's screen asleep"
        );
        assert_eq!(no_screen_words(true, "0", true, true), OFF);
        for modeset in ["Y", "1", ""] {
            assert_eq!(
                no_screen_words(true, modeset, false, false),
                OFF,
                "{modeset}"
            );
        }
        assert_eq!(no_screen_words(false, "", false, true), OFF);
        assert_eq!(no_screen_words(false, "N", false, false), OFF);
    }

    /// NVIDIA's own X driver draws the screen without KMS even with modesetting on: its card has a display connected
    /// and no plane shows anything, which is what a screen that is off looks like too. The words say both, so luchd,
    /// which knows whether the session is X11, can tell; with another GPU's display connected it is a screen off.
    #[test]
    fn nvidia_with_a_display_and_no_plane_names_its_x_driver() {
        let words = no_screen_words(true, "Y", true, false);
        assert!(words.starts_with(OFF), "{words}");
        assert!(words.contains("NVIDIA") && words.contains("X11"), "{words}");
        assert_eq!(no_screen_words(true, "Y", true, true), OFF);
    }

    /// luch-kms gives up when the screen shows buffers of which none imports for more than 3 s, over at least 30
    /// tries; a screen that goes off in between (no buffer to import) starts the count again.
    #[test]
    fn unread_buffers_end_the_show_only_when_they_go_on_failing() {
        let gives_up = |ticks: &[(i64, i32, i32)]| {
            let t: Vec<i64> = ticks.iter().map(|x| x.0).collect();
            let on: Vec<i32> = ticks.iter().map(|x| x.1).collect();
            let shown: Vec<i32> = ticks.iter().map(|x| x.2).collect();
            // SAFETY: three arrays of the same length.
            unsafe {
                luch_kms_unread_gives_up(t.as_ptr(), on.as_ptr(), shown.as_ptr(), t.len() as i32)
            }
        };
        let failing = |from: i64, to: i64| (from..to).step_by(10_000).map(|t| (t, 1, 0));
        let all: Vec<_> = failing(0, 3_200_000).collect();
        assert!(gives_up(&all) >= 0, "320 failures over 3.2 s");
        // Two failures 4 s apart with the screen off between them: not 3 s of failing.
        assert_eq!(
            gives_up(&[(0, 1, 0), (2_000_000, 0, 0), (4_000_000, 1, 0)]),
            -1
        );
        let mut gap: Vec<_> = failing(0, 2_000_000).collect();
        gap.push((2_000_000, 0, 0));
        gap.extend(failing(2_010_000, 4_500_000));
        assert_eq!(gives_up(&gap), -1, "off between two runs of 2 s and 2.5 s");
        let mut ok: Vec<_> = failing(0, 2_000_000).collect();
        ok.push((2_000_000, 1, 1));
        ok.extend(failing(2_010_000, 4_500_000));
        assert_eq!(gives_up(&ok), -1, "one picture shown between them");
        assert_eq!(
            gives_up(&[(0, 1, 0), (3_500_000, 1, 0)]),
            -1,
            "two tries are not 30"
        );
    }

    /// luch-kms' refusal of `codec` with the screen on NVIDIA's GPU or not; None when an encoder opened (NVENC on a
    /// computer with NVIDIA's driver).
    fn refusal_as(codec: &str, nvidia: bool) -> Option<String> {
        let (render, codec) = (
            std::ffi::CString::new("/nonexistent/renderD199").unwrap(),
            std::ffi::CString::new(codec).unwrap(),
        );
        let mut why = [0 as std::ffi::c_char; 512];
        // SAFETY: C strings and a buffer of its length; the C side NUL-terminates it.
        let r = unsafe {
            luch_kms_encoder_refusal_as(
                render.as_ptr(),
                codec.as_ptr(),
                0,
                nvidia as std::ffi::c_int,
                why.as_mut_ptr(),
                why.len(),
            )
        };
        // SAFETY: NUL-terminated by the C side.
        (r != 0).then(|| {
            unsafe { std::ffi::CStr::from_ptr(why.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
    }

    /// NVENC after VA-API on NVIDIA's display GPU only (NVIDIA's VA-API driver decodes only): HEVC is refused after
    /// NVENC was tried too, in words naming both. Where the screen is another GPU's (Intel's or AMD's, an Optimus
    /// laptop's), NVENC is not tried: it would wake the NVIDIA GPU and read the picture back from the other one.
    #[test]
    fn nvenc_is_tried_after_vaapi() {
        let name = std::ffi::CString::new("hevc_nvenc").unwrap();
        // SAFETY: a C string.
        let has = unsafe { luch_kms_has_encoder(name.as_ptr()) } != 0;
        // On a computer whose NVENC opens HEVC there is no refusal: NVENC was tried, which is the point.
        match refusal_as("hevc_vaapi", true) {
            None => assert!(has, "an encoder opened without hevc_nvenc in this FFmpeg"),
            Some(why) => {
                assert!(why.contains("vaapi"), "{why}");
                if has {
                    assert!(why.contains("hevc_nvenc"), "{why}");
                } else {
                    eprintln!("this FFmpeg has no hevc_nvenc: only VA-API is tried");
                }
            }
        }
        // No VA-API at a render node that is not there, and no NVENC off NVIDIA: refused on any computer.
        let elsewhere = refusal_as("hevc_vaapi", false).expect("HEVC has no CPU fallback");
        assert!(!elsewhere.contains("nvenc"), "{elsewhere}");
    }

    /// A firmware framebuffer's card (simpledrm and its kin: the boot console, left as a card of its own where NVIDIA's
    /// driver runs without modesetting) is no GPU's: it neither shows the screen luch-kms reads nor counts as another
    /// GPU's display when no plane shows anything.
    #[test]
    fn a_firmware_framebuffer_is_no_gpu() {
        let fw = |d: &str| {
            let d = std::ffi::CString::new(d).unwrap();
            // SAFETY: a C string.
            unsafe { luch_kms_firmware_fb(d.as_ptr()) != 0 }
        };
        for d in ["simpledrm", "efidrm", "vesadrm", "ofdrm"] {
            assert!(fw(d), "{d}");
        }
        for d in [
            "nvidia-drm",
            "i915",
            "xe",
            "amdgpu",
            "nouveau",
            "vc4",
            "virtio_gpu",
            "simpledrmx",
            "",
        ] {
            assert!(!fw(d), "{d}");
        }
    }

    /// With privileges nothing of the caller's environment stays but luch-kms' own settings, and no driver loads
    /// shaders cached by the caller: Mesa's cache and NVIDIA's are off whatever the caller set.
    #[test]
    fn with_privileges_no_shader_cache_is_read() {
        let caller = [
            ("PATH", "/usr/bin"),
            ("LUCH_KMS_CARD", "/dev/dri/card1"),
            ("__GL_SHADER_DISK_CACHE", "1"),
            ("__GL_SHADER_DISK_CACHE_PATH", "/home/me/.nv"),
            ("MESA_SHADER_CACHE_DISABLE", "false"),
        ]
        .map(|(n, v)| (OsString::from(n), OsString::from(v)));
        let env = privileged_environment(caller.to_vec());
        let get = |n: &str| {
            env.iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.to_str().unwrap())
        };
        assert_eq!(get("LUCH_KMS_CARD"), Some("/dev/dri/card1"));
        assert_eq!(get("__GL_SHADER_DISK_CACHE"), Some("0"));
        assert_eq!(get("MESA_SHADER_CACHE_DISABLE"), Some("true"));
        assert_eq!(get("PATH"), None);
        assert_eq!(get("__GL_SHADER_DISK_CACHE_PATH"), None);
    }
}
