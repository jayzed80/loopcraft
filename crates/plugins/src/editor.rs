//! The windows plugin editors show in. On Windows each editor is embedded in a window of ours,
//! owned by the app's window so that it stays in front of it; on macOS it is embedded in the
//! content view of a window of ours. On Linux and FreeBSD a VST3 or CLAP editor is embedded in an
//! X11 window of ours (under XWayland too), kept in front of the app's window when that is an X11
//! one; elsewhere an editor shows in a window of its own when the plugin can make one. The files
//! and timers an X11 editor runs on (a VST3 run loop's, a CLAP plugin's `clap.posix-fd-support`
//! and `clap.timer-support`) are [`watch`]ed and [`schedule`]d here, and run on the main thread by
//! [`crate::idle`].

use std::ffi::{CStr, c_void};

pub const API: &CStr = if cfg!(windows) {
    clap_sys::ext::gui::CLAP_WINDOW_API_WIN32
} else if cfg!(target_os = "macos") {
    clap_sys::ext::gui::CLAP_WINDOW_API_COCOA
} else {
    clap_sys::ext::gui::CLAP_WINDOW_API_X11
};

/// Whether CLAP editors are embedded in windows of ours here.
pub const EMBEDS: bool = WINDOWS || cfg!(target_os = "macos");

/// What a file an editor's run loop watches has for it ([`readable`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// Nothing yet.
    Nothing,
    /// Something to read.
    Data,
    /// The other end closed it, or it is no longer open: its handler is told once, then the file
    /// is no longer watched (it would stay "readable" for ever).
    Ended,
}

impl Ready {
    /// What a polled file has: its end (hung up, failed, or no longer open) before its data.
    pub fn polled(ended: bool, data: bool) -> Ready {
        if ended {
            Ready::Ended
        } else if data {
            Ready::Data
        } else {
            Ready::Nothing
        }
    }
}

/// Whether VST3 editors are embedded in windows of ours here (VST3 bundles do not load on macOS).
pub const WINDOWS: bool = cfg!(any(windows, all(unix, not(target_os = "macos"))));

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, IDC_ARROW, LoadCursorW,
        RegisterClassW, SW_HIDE, SW_SHOWNORMAL, SWP_NOMOVE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CLOSE,
        WNDCLASSW, WS_CAPTION, WS_EX_TOOLWINDOW, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME,
    };

    /// The app's own window, which editor windows belong to.
    pub static OWNER: AtomicIsize = AtomicIsize::new(0);

    const CLASS: &[u16] = &[b'L' as u16, b'C' as u16, b'P' as u16, b'l' as u16, b'u' as u16, b'g' as u16, 0];

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if message == WM_CLOSE {
            // Hidden now and taken down on the next idle, after the plugin's editor in it.
            // SAFETY: the window's user data is its `closed` flag, alive as long as the window.
            unsafe {
                let closed = GetWindowLongPtrW(window, GWLP_USERDATA) as *const AtomicBool;
                if let Some(closed) = closed.as_ref() {
                    closed.store(true, Ordering::Release);
                }
                ShowWindow(window, SW_HIDE);
            }
            crate::wake();
            return 0;
        }
        // SAFETY: what Windows hands every window procedure.
        unsafe { DefWindowProcW(window, message, w, l) }
    }

    pub struct Window {
        hwnd: HWND,
        closed: Box<AtomicBool>,
        style: u32,
    }

    impl Window {
        pub fn open(title: &str, width: u32, height: u32, resizable: bool) -> Result<Window, String> {
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | if resizable { WS_THICKFRAME } else { 0 };
            let closed = Box::new(AtomicBool::new(false));
            // SAFETY: plain Win32 calls with arguments that outlive them; the class is registered
            // once (a second registration fails harmlessly).
            unsafe {
                let instance = GetModuleHandleW(std::ptr::null());
                let class = WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: instance,
                    lpszClassName: CLASS.as_ptr(),
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                    hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
                    ..std::mem::zeroed()
                };
                RegisterClassW(&class);
                let (w, h) = outer(style, width, height);
                let title = wide(title);
                let owner = OWNER.load(Ordering::Acquire) as HWND;
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    CLASS.as_ptr(),
                    title.as_ptr(),
                    style,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    w,
                    h,
                    owner,
                    std::ptr::null_mut(),
                    instance,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return Err("Windows would not make a window for the editor".into());
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *closed) as isize);
                Ok(Window { hwnd, closed, style })
            }
        }

        pub fn handle(&self) -> *mut c_void {
            self.hwnd
        }

        pub fn show(&self) {
            // SAFETY: our own window.
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNORMAL);
                SetForegroundWindow(self.hwnd);
            }
        }

        pub fn raise(&self) {
            self.show();
        }

        /// The editor in it is now `width` × `height`.
        pub fn resize(&mut self, width: u32, height: u32) {
            let (w, h) = outer(self.style, width, height);
            // SAFETY: our own window.
            unsafe { SetWindowPos(self.hwnd, std::ptr::null_mut(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER) };
        }

        pub fn closed(&self) -> bool {
            self.closed.load(Ordering::Acquire)
        }

        /// shortcut: a drag of this window's edges is not passed on to the editor yet.
        pub fn user_size(&self) -> Option<(u32, u32)> {
            None
        }

        pub fn revert(&mut self) {}
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: our own window, taken down once; its user data goes with `closed` after it.
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(self.hwnd);
            }
        }
    }

    /// The window's size for an editor of `width` × `height` in it.
    fn outer(style: u32, width: u32, height: u32) -> (i32, i32) {
        let mut rect = RECT { left: 0, top: 0, right: width.min(16384) as i32, bottom: height.min(16384) as i32 };
        // SAFETY: a plain calculation on our own rectangle.
        unsafe { AdjustWindowRectEx(&mut rect, style, 0, WS_EX_TOOLWINDOW) };
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    /// Makes the window `handle` the size that holds an editor of `width` × `height`.
    pub fn resize_handle(handle: *mut c_void, width: u32, height: u32) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongW};
        // SAFETY: a query and a resize of one of our own windows.
        unsafe {
            let style = GetWindowLongW(handle, GWL_STYLE) as u32;
            let (w, h) = outer(style, width, height);
            SetWindowPos(handle, std::ptr::null_mut(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER);
        }
    }

    /// The scale the app's window is shown at (1 at 96 DPI).
    pub fn scale() -> f64 {
        let owner = OWNER.load(Ordering::Acquire) as HWND;
        // SAFETY: a query on the app's window, or 0 for none.
        let dpi = if owner.is_null() { 0 } else { unsafe { GetDpiForWindow(owner) } };
        if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
    }
}

#[cfg(windows)]
pub use win32::{Window, resize_handle, scale};

/// Names the app's window, which editor windows belong to (a Win32 `HWND`, an X11 window id;
/// nothing elsewhere).
pub fn set_owner(window: *mut c_void) {
    #[cfg(windows)]
    win32::OWNER.store(window as isize, std::sync::atomic::Ordering::Release);
    #[cfg(all(unix, not(target_os = "macos")))]
    x11::OWNER.store(u32::try_from(window as usize).unwrap_or(0), std::sync::atomic::Ordering::Release);
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    let _ = window;
}

#[cfg(all(unix, not(target_os = "macos")))]
mod x11 {
    //! One connection to the X11 display for every editor window, opened with the first. A thread
    //! of its own reads what the display sends: a window the user closed is hidden at once and
    //! taken down on the next idle, and the interface is woken for it. It also watches what
    //! editors asked their run loop to watch ([`watch`], [`schedule`]) and wakes the interface
    //! only when one of those files has something to read or a timer is due, so that
    //! [`crate::idle`] runs the loop on the main thread, as VST3 and CLAP ask. An editor that sits still
    //! costs the interface no frames. The thread starts with the display, or before it when a CLAP
    //! plugin registers a file or a timer with no editor window of ours open ([`serve`]), and goes
    //! on watching the run loops if the display stops answering.
    //!
    //! The thread is also the XEmbed embedder: a window an editor makes in ours (or moves into
    //! it) is told it is embedded (`XEMBED_EMBEDDED_NOTIFY`, which VSTGUI waits for before it
    //! shows itself) and mapped while its `_XEMBED_INFO` asks for it, for as long as it stays in
    //! ours. It is told when our window gains and loses the keyboard, is given the focus it asks
    //! for (`XEMBED_REQUEST_FOCUS`), and is then sent the keys our window gets. A window the user
    //! resizes is noted ([`Window::user_size`]) for the main thread to tell the editor.

    use std::error::Error;
    use std::ffi::{c_int, c_void};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock, PoisonError};
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, KeyPressEvent,
        NotifyDetail, NotifyMode, PropMode, Property, StackMode, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    /// The app's own window, which editor windows are kept in front of (0: none, or not X11).
    pub static OWNER: AtomicU32 = AtomicU32::new(0);

    /// The files editors' run loops watch (one entry per handler or registration).
    static WATCHED: Mutex<Vec<c_int>> = Mutex::new(Vec::new());

    /// When the next run-loop timer is due, if one is set.
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);

    /// The interface was woken for the run loop and has not idled since: no second wake for the
    /// same readable file, which stays readable until the main thread's handler reads it.
    static PENDING: AtomicBool = AtomicBool::new(false);

    /// How long the display is read for at most between two looks at the run loop's timers.
    const TICK: Duration = Duration::from_millis(15);

    /// How long a wake may go unanswered before the interface is woken again.
    const UNANSWERED: Duration = Duration::from_millis(100);

    struct Display {
        conn: RustConnection,
        root: u32,
        black: u32,
        protocols: u32,
        delete: u32,
        name: u32,
        utf8: u32,
        xembed: u32,
        xembed_info: u32,
    }

    /// An editor window open: its id, whether its size is fixed, the size the editor in it has,
    /// the size the window has, the size the user resized it to while the editor is yet to be
    /// told, and when the window was last asked to be the editor's size, and how many times. Then
    /// the windows embedded in it, the one of them that has the focus (asked for it last), and
    /// whether the window has the keyboard.
    struct Open {
        id: u32,
        fixed: bool,
        size: (u32, u32),
        actual: (u32, u32),
        resized: Option<(u32, u32)>,
        asked: Option<(Instant, u32)>,
        children: Vec<u32>,
        focused: Option<u32>,
        active: bool,
    }

    impl Open {
        fn new(id: u32, fixed: bool, size: (u32, u32)) -> Open {
            Open { id, fixed, size, actual: size, resized: None, asked: None, children: Vec::new(), focused: None, active: false }
        }
    }

    /// How long a window manager is given to make a window the size it was asked before it is
    /// asked again, and how many times it is asked. KWin, for one, lets a window's own resize
    /// go while the user drags its border, and the window would stay the size the user left it,
    /// with the editor smaller than it.
    const ASK_AGAIN: Duration = Duration::from_millis(250);
    const ASKS: u32 = 8;

    /// The editor windows open, and the ones the user closed.
    struct Windows {
        open: Vec<Open>,
        closed: Vec<u32>,
    }

    impl Windows {
        fn get(&mut self, id: u32) -> Option<&mut Open> {
            self.open.iter_mut().find(|o| o.id == id)
        }

        /// Whether `id` is one of our editor windows.
        fn ours(&self, id: u32) -> bool {
            self.open.iter().any(|o| o.id == id)
        }

        /// The window `id` is now `size`: whether that is news for its editor (the user resized
        /// it to a size the editor does not have). A window manager that refuses a size reports
        /// the one the window already had: no news, and the window stays asked for.
        fn configured(&mut self, id: u32, size: (u32, u32)) -> bool {
            let Some(open) = self.get(id) else { return false };
            let changed = open.actual != size;
            open.actual = size;
            if open.actual == open.size {
                open.resized = None;
                open.asked = None;
                return false;
            }
            if open.fixed || !changed {
                return false;
            }
            open.resized = Some(size);
            open.asked = None;
            true
        }

        /// The editor in the window `id` is now `size`: whether the window is to be asked to be
        /// that size, and if so whether it is a fixed one. One the user can resize is not asked when it has that size
        /// already, nor when the user has resized it again since: the editor is told that first.
        fn sized(&mut self, id: u32, size: (u32, u32), now: Instant) -> Option<bool> {
            let open = self.get(id)?;
            open.size = size;
            if !open.fixed && (open.resized.is_some() || (open.actual == size && open.asked.is_none())) {
                return None;
            }
            open.asked = Some((now, 0));
            Some(open.fixed)
        }

        /// The window `child` is now in ours, `id`: whether ours has the keyboard.
        fn embedded(&mut self, id: u32, child: u32) -> bool {
            let Some(open) = self.get(id) else { return false };
            if !open.children.contains(&child) {
                open.children.push(child);
            }
            open.active
        }

        /// The window `child` is no longer in ours, `id`.
        fn left(&mut self, id: u32, child: u32) {
            let Some(open) = self.get(id) else { return };
            open.children.retain(|c| *c != child);
            open.focused = open.focused.filter(|c| *c != child);
        }

        /// Whether the window `child` is in one of ours.
        fn embeds(&self, child: u32) -> bool {
            self.open.iter().any(|o| o.children.contains(&child))
        }

        /// The window `id` has the keyboard or no longer has: the windows in it to tell, none
        /// when that is no news.
        fn activated(&mut self, id: u32, active: bool) -> Vec<u32> {
            match self.get(id) {
                Some(open) if open.active != active => {
                    open.active = active;
                    open.children.clone()
                }
                _ => Vec::new(),
            }
        }

        /// The windows that are still not the size of their editor, long enough after they were
        /// asked, to be asked again; each with that size.
        fn ask_again(&mut self, now: Instant) -> Vec<(u32, (u32, u32))> {
            let mut again = Vec::new();
            for open in &mut self.open {
                let Some((at, asks)) = open.asked else { continue };
                if open.actual == open.size || asks >= ASKS {
                    open.asked = None;
                } else if now.duration_since(at) >= ASK_AGAIN {
                    open.asked = Some((now, asks + 1));
                    again.push((open.id, open.size));
                }
            }
            again
        }
    }

    /// Whether a focus event of our window says that it, with the windows in it, gained or lost
    /// the keyboard: not one for a grab (a menu, the window manager's keys), not a move between
    /// our window and one in it, and not one that only follows the pointer.
    fn moves_keyboard(mode: NotifyMode, detail: NotifyDetail) -> bool {
        let grab = mode == NotifyMode::GRAB || mode == NotifyMode::UNGRAB;
        !grab && [NotifyDetail::ANCESTOR, NotifyDetail::VIRTUAL, NotifyDetail::NONLINEAR, NotifyDetail::NONLINEAR_VIRTUAL].contains(&detail)
    }

    /// The XEmbed messages' opcodes, the details of `XEMBED_FOCUS_IN` (the focus stays where the
    /// client had it, or goes to its first or last control), and `XEMBED_MAPPED`, the flag in
    /// `_XEMBED_INFO` that asks to be shown.
    const EMBEDDED_NOTIFY: u32 = 0;
    const WINDOW_ACTIVATE: u32 = 1;
    const WINDOW_DEACTIVATE: u32 = 2;
    const REQUEST_FOCUS: u32 = 3;
    const FOCUS_IN: u32 = 4;
    const FOCUS_OUT: u32 = 5;
    const FOCUS_NEXT: u32 = 6;
    const FOCUS_PREV: u32 = 7;
    const FOCUS_CURRENT: u32 = 0;
    const FOCUS_FIRST: u32 = 1;
    const FOCUS_LAST: u32 = 2;
    const XEMBED_MAPPED: u32 = 1;

    static WINDOWS: Mutex<Windows> = Mutex::new(Windows { open: Vec::new(), closed: Vec::new() });
    static DISPLAY: OnceLock<Option<Display>> = OnceLock::new();
    /// Whether the thread that reads the display and watches the run loops ([`read`]) runs.
    static READER: OnceLock<bool> = OnceLock::new();
    /// The display stopped answering: the thread no longer reads it, and goes on watching the run
    /// loops.
    static LOST: AtomicBool = AtomicBool::new(false);

    fn windows() -> std::sync::MutexGuard<'static, Windows> {
        WINDOWS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn display() -> Result<&'static Display, String> {
        let display = DISPLAY.get_or_init(|| match connect() {
            Ok(display) => {
                serve();
                Some(display)
            }
            Err(e) => {
                log::warn!("plugin editors have no X11 display: {e}");
                None
            }
        });
        display.as_ref().ok_or_else(|| "there is no X11 display to show the editor on (is XWayland running?)".to_string())
    }

    fn connect() -> Result<Display, Box<dyn Error>> {
        // The pure-Rust connection: it is safe to share between the threads that use it.
        let (conn, screen) = RustConnection::connect(None)?;
        let (root, black) = conn.setup().roots.get(screen).map(|s| (s.root, s.black_pixel)).ok_or("the X11 display has no such screen")?;
        let atom = |name: &[u8]| -> Result<u32, Box<dyn Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        let (protocols, delete, name, utf8) = (atom(b"WM_PROTOCOLS")?, atom(b"WM_DELETE_WINDOW")?, atom(b"_NET_WM_NAME")?, atom(b"UTF8_STRING")?);
        let (xembed, xembed_info) = (atom(b"_XEMBED")?, atom(b"_XEMBED_INFO")?);
        Ok(Display { conn, root, black, protocols, delete, name, utf8, xembed, xembed_info })
    }

    /// Sends the embedded window `child` an XEmbed message.
    fn tell(display: &Display, child: u32, time: u32, opcode: u32, detail: u32, data: u32) {
        let message = ClientMessageEvent::new(32, child, display.xembed, [time, opcode, detail, data, 0]);
        let _ = display.conn.send_event(false, child, EventMask::NO_EVENT, message);
    }

    /// The editor made the window `child` in ours, `parent`, or moved it there: it is told it is
    /// embedded, its `_XEMBED_INFO` is watched, and it is shown if that asks for it.
    fn embed(display: &Display, parent: u32, child: u32) {
        let active = windows().embedded(parent, child);
        let _ = display.conn.change_window_attributes(child, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE));
        tell(display, child, x11rb::CURRENT_TIME, EMBEDDED_NOTIFY, 0, parent);
        if active {
            tell(display, child, x11rb::CURRENT_TIME, WINDOW_ACTIVATE, 0, 0);
        }
        map_as_asked(display, child);
    }

    /// The flags in the embedded window `child`'s `_XEMBED_INFO`, if it has one.
    fn xembed_flags(display: &Display, child: u32) -> Option<u32> {
        let reply = display.conn.get_property(false, child, display.xembed_info, display.xembed_info, 0, 2).ok()?.reply().ok()?;
        reply.value32()?.nth(1)
    }

    /// Shows or hides the embedded window `child` as its `_XEMBED_INFO` asks; a window without
    /// one shows itself, and is left alone.
    fn map_as_asked(display: &Display, child: u32) {
        match xembed_flags(display, child) {
            Some(flags) if flags & XEMBED_MAPPED != 0 => {
                let _ = display.conn.map_window(child);
            }
            Some(_) => {
                let _ = display.conn.unmap_window(child);
            }
            None => {}
        }
    }

    /// An XEmbed message (its time and opcode) from a window embedded in ours, `id`. One that
    /// asks for the focus is given it. One whose Tab went past its last or first control gets
    /// the focus back at the other end: there is nothing else in our window to go to.
    fn asked(display: &Display, id: u32, time: u32, opcode: u32) {
        match opcode {
            REQUEST_FOCUS => {
                // The message does not say who sent it: the last window made that speaks XEmbed.
                let children = windows().get(id).map(|o| o.children.clone()).unwrap_or_default();
                let Some(child) = children.into_iter().rev().find(|c| xembed_flags(display, *c).is_some()) else { return };
                let before = windows().get(id).and_then(|o| o.focused.replace(child));
                if let Some(before) = before.filter(|b| *b != child) {
                    tell(display, before, time, FOCUS_OUT, 0, 0);
                }
                tell(display, child, time, FOCUS_IN, FOCUS_CURRENT, 0);
            }
            FOCUS_NEXT | FOCUS_PREV => {
                if let Some(child) = focused(id) {
                    tell(display, child, time, FOCUS_IN, if opcode == FOCUS_NEXT { FOCUS_FIRST } else { FOCUS_LAST }, 0);
                }
            }
            _ => {}
        }
    }

    /// Our window `id` has the keyboard, or no longer has: the windows in it are told. Whether
    /// there was one to tell.
    fn activate(display: &Display, id: u32, active: bool) -> bool {
        let told = windows().activated(id, active);
        for child in &told {
            tell(display, *child, x11rb::CURRENT_TIME, if active { WINDOW_ACTIVATE } else { WINDOW_DEACTIVATE }, 0, 0);
        }
        !told.is_empty()
    }

    /// The window embedded in ours, `id`, that has the focus.
    fn focused(id: u32) -> Option<u32> {
        windows().get(id).and_then(|o| o.focused)
    }

    /// Starts the thread that reads the display and wakes the interface for the run loops'
    /// files and timers ([`read`]), if it is not running yet; whether it runs. A plugin's files
    /// and timers are only taken while it does: the interface sleeps between frames, and nothing
    /// else would wake it for them, with no editor window of ours open (a floating editor, or a
    /// plugin that registers before showing one).
    pub fn serve() -> bool {
        *READER.get_or_init(|| match std::thread::Builder::new().name("plugin editors".into()).spawn(read) {
            Ok(_) => true,
            Err(e) => {
                log::warn!("plugin editor windows and run loops are not watched: {e}");
                false
            }
        })
    }

    /// The thread that reads the display, while there is one, and watches the run loops (see the
    /// module's docs).
    fn read() {
        let mut woken = Instant::now();
        loop {
            // Waits for a watched file, or a tick; not for a file already reported, while the main
            // thread has yet to read it.
            let pending = waiting(PENDING.load(Ordering::Acquire), woken.elapsed());
            let fds = if pending { Vec::new() } else { WATCHED.lock().unwrap_or_else(PoisonError::into_inner).clone() };
            let readable = wait(&fds, TICK);
            let (closed, resized) = match DISPLAY.get().and_then(Option::as_ref).filter(|_| !LOST.load(Ordering::Acquire)) {
                Some(display) => read_display(display).unwrap_or_else(|e| {
                    log::warn!("the X11 display stopped answering: {e}");
                    LOST.store(true, Ordering::Release);
                    (false, false)
                }),
                None => (false, false),
            };
            let due = NEXT.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|next| next <= Instant::now());
            let run = !pending && (readable || due);
            if run {
                PENDING.store(true, Ordering::Release);
                woken = Instant::now();
            }
            if closed || resized || run {
                crate::wake();
            }
        }
    }

    /// Handles what the display sent since the last look: whether a window of ours was closed,
    /// and whether one was resized.
    fn read_display(display: &Display) -> Result<(bool, bool), x11rb::errors::ConnectionError> {
        let (mut closed, mut resized, mut sent) = (false, false, false);
        loop {
            match display.conn.poll_for_event() {
                Ok(Some(Event::ClientMessage(event))) if event.type_ == display.protocols && event.data.as_data32()[0] == display.delete => {
                    let _ = display.conn.unmap_window(event.window);
                    windows().closed.push(event.window);
                    closed = true;
                }
                Ok(Some(Event::ClientMessage(event))) if event.type_ == display.xembed && event.format == 32 => {
                    let [time, opcode, ..] = event.data.as_data32();
                    asked(display, event.window, time, opcode);
                    sent = true;
                }
                Ok(Some(Event::FocusIn(event))) if moves_keyboard(event.mode, event.detail) => {
                    sent |= activate(display, event.event, true);
                }
                Ok(Some(Event::FocusOut(event))) if moves_keyboard(event.mode, event.detail) => {
                    sent |= activate(display, event.event, false);
                }
                // Our window has the keyboard, not the one in it that has the focus.
                Ok(Some(Event::KeyPress(event) | Event::KeyRelease(event))) => {
                    if let Some(child) = focused(event.event) {
                        let _ = display.conn.send_event(false, child, EventMask::NO_EVENT, KeyPressEvent { event: child, ..event });
                        sent = true;
                    }
                }
                Ok(Some(Event::CreateNotify(event))) if windows().ours(event.parent) => {
                    embed(display, event.parent, event.window);
                    sent = true;
                }
                Ok(Some(Event::ReparentNotify(event))) if event.event == event.parent && windows().ours(event.parent) => {
                    embed(display, event.parent, event.window);
                    sent = true;
                }
                // Out of ours: what it does with its `_XEMBED_INFO` is no longer our business.
                Ok(Some(Event::ReparentNotify(event))) if event.event != event.window => {
                    windows().left(event.event, event.window);
                    if !windows().ours(event.parent) {
                        let _ = display.conn.change_window_attributes(event.window, &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT));
                        sent = true;
                    }
                }
                Ok(Some(Event::DestroyNotify(event))) => windows().left(event.event, event.window),
                Ok(Some(Event::ConfigureNotify(event))) if event.event == event.window => {
                    resized |= windows().configured(event.window, (u32::from(event.width), u32::from(event.height)));
                }
                Ok(Some(Event::PropertyNotify(event)))
                    if event.atom == display.xembed_info && event.state == Property::NEW_VALUE && windows().embeds(event.window) =>
                {
                    map_as_asked(display, event.window);
                    sent = true;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => return Err(e),
            }
        }
        let again = windows().ask_again(Instant::now());
        for (id, (width, height)) in &again {
            let _ = display.conn.configure_window(*id, &ConfigureWindowAux::new().width(*width).height(*height));
        }
        if closed || sent || !again.is_empty() {
            let _ = display.conn.flush();
        }
        Ok((closed, resized))
    }

    /// Whether the interface is still to answer a wake for the run loop, `since` ago: one left
    /// unanswered for too long is woken again.
    fn waiting(pending: bool, since: Duration) -> bool {
        pending && since < UNANSWERED
    }

    /// Waits up to `timeout` for one of `fds` to have something for its handler (something to
    /// read, or its end: a closed file returns at once, and its handler is to be told); whether
    /// one has.
    fn wait(fds: &[c_int], timeout: Duration) -> bool {
        poll(fds, timeout).iter().any(|p| p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0)
    }

    /// An editor's run loop watches the file `fd`.
    pub fn watch(fd: c_int) {
        WATCHED.lock().unwrap_or_else(PoisonError::into_inner).push(fd);
    }

    /// An editor's run loop no longer watches the file `fd` (for one handler).
    pub fn unwatch(fd: c_int) {
        let mut watched = WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = watched.iter().position(|&w| w == fd) {
            watched.swap_remove(at);
        }
    }

    /// An editor set a run-loop timer next due at `at`.
    pub fn schedule(at: Instant) {
        let mut next = NEXT.lock().unwrap_or_else(PoisonError::into_inner);
        *next = Some(next.map_or(at, |n| n.min(at)));
    }

    /// The main thread ran the run loops; their next timer is due at `next`.
    pub fn idled(next: Option<Instant>) {
        *NEXT.lock().unwrap_or_else(PoisonError::into_inner) = next;
        PENDING.store(false, Ordering::Release);
    }

    /// What each of the files `fds` has now.
    pub fn readable(fds: &[c_int]) -> Vec<super::Ready> {
        let polled = poll(fds, Duration::ZERO);
        if polled.is_empty() {
            return vec![super::Ready::Nothing; fds.len()];
        }
        polled.iter().map(|p| super::Ready::polled(p.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0, p.revents & libc::POLLIN != 0)).collect()
    }

    /// Polls `fds` for something to read, waiting up to `timeout`: each with what it has, or
    /// nothing when none has anything.
    fn poll(fds: &[c_int], timeout: Duration) -> Vec<libc::pollfd> {
        let mut polled: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        let ms = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        // SAFETY: poll over an array of our own, its length with it.
        let ready = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, ms) };
        if ready > 0 { polled } else { Vec::new() }
    }

    /// A size fixed at `width` × `height`, as the window manager is told it (`WM_SIZE_HINTS`:
    /// the flags for a minimum and a maximum size, then the fields in order).
    fn fix_size(display: &Display, window: u32, width: u32, height: u32) -> Result<(), Box<dyn Error>> {
        const MIN_AND_MAX: u32 = 16 | 32;
        let hints = [MIN_AND_MAX, 0, 0, 0, 0, width, height, width, height, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        display.conn.change_property32(PropMode::REPLACE, window, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &hints)?;
        Ok(())
    }

    fn side(n: u32) -> u16 {
        u16::try_from(n.max(1)).unwrap_or(u16::MAX)
    }

    pub struct Window {
        id: u32,
    }

    impl Window {
        pub fn open(title: &str, width: u32, height: u32, resizable: bool) -> Result<Window, String> {
            let display = display()?;
            let made = || -> Result<u32, Box<dyn Error>> {
                let conn = &display.conn;
                let id = conn.generate_id()?;
                // Its own size, the windows editors make in it (or move into it), and the keyboard
                // are reported.
                let events =
                    EventMask::STRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_NOTIFY | EventMask::FOCUS_CHANGE | EventMask::KEY_PRESS | EventMask::KEY_RELEASE;
                let aux = CreateWindowAux::new().background_pixel(display.black).event_mask(events);
                conn.create_window(
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    id,
                    display.root,
                    0,
                    0,
                    side(width),
                    side(height),
                    0,
                    WindowClass::INPUT_OUTPUT,
                    x11rb::COPY_FROM_PARENT,
                    &aux,
                )?
                // Made before the editor is handed it: a plugin on a connection of its own makes
                // its window in ours at once.
                .check()?;
                conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes())?;
                conn.change_property8(PropMode::REPLACE, id, display.name, display.utf8, title.as_bytes())?;
                conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, b"loopcraft-plugin\0LoopCraft\0")?;
                conn.change_property32(PropMode::REPLACE, id, display.protocols, AtomEnum::ATOM, &[display.delete])?;
                let owner = OWNER.load(Ordering::Acquire);
                if owner != 0 {
                    conn.change_property32(PropMode::REPLACE, id, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[owner])?;
                }
                if !resizable {
                    fix_size(display, id, width, height)?;
                }
                conn.flush()?;
                Ok(id)
            };
            let id = made().map_err(|e| format!("X11 would not make a window for the editor: {e}"))?;
            windows().open.push(Open::new(id, !resizable, (u32::from(side(width)), u32::from(side(height)))));
            Ok(Window { id })
        }

        pub fn handle(&self) -> *mut c_void {
            self.id as usize as *mut c_void
        }

        pub fn show(&self) {
            let Some(display) = DISPLAY.get().and_then(Option::as_ref) else { return };
            let _ = display.conn.map_window(self.id);
            let _ = display.conn.configure_window(self.id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            let _ = display.conn.flush();
        }

        pub fn raise(&self) {
            self.show();
        }

        /// The editor in it is now `width` × `height`.
        pub fn resize(&mut self, width: u32, height: u32) {
            resize_handle(self.handle(), width, height);
        }

        pub fn closed(&self) -> bool {
            windows().closed.contains(&self.id)
        }

        /// Puts the window back to the size the editor in it has.
        pub fn revert(&mut self) {
            let size = windows().get(self.id).map(|o| o.size);
            if let Some((width, height)) = size {
                self.resize(width, height);
            }
        }

        /// The size the user resized it to since last asked, for the editor in it.
        pub fn user_size(&self) -> Option<(u32, u32)> {
            windows().get(self.id).and_then(|o| o.resized.take())
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let mut windows = windows();
            windows.open.retain(|o| o.id != self.id);
            windows.closed.retain(|id| *id != self.id);
            drop(windows);
            if let Some(display) = DISPLAY.get().and_then(Option::as_ref) {
                let _ = display.conn.destroy_window(self.id);
                let _ = display.conn.flush();
            }
        }
    }

    /// Makes the window `handle` the size that holds an editor of `width` × `height`.
    pub fn resize_handle(handle: *mut c_void, width: u32, height: u32) {
        let Some(display) = DISPLAY.get().and_then(Option::as_ref) else { return };
        let Ok(id) = u32::try_from(handle as usize) else { return };
        let size = (u32::from(side(width)), u32::from(side(height)));
        let asked = windows().sized(id, size, Instant::now());
        let Some(fixed) = asked else { return };
        if fixed {
            let _ = fix_size(display, id, width, height);
        }
        let _ = display.conn.configure_window(id, &ConfigureWindowAux::new().width(size.0).height(size.1));
        let _ = display.conn.flush();
    }

    /// The scale editors are shown at: theirs to choose on X11.
    pub fn scale() -> f64 {
        1.0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_file_wakes_only_once_it_has_something_to_read() {
            let mut fds = [0 as c_int; 2];
            // SAFETY: a pipe of our own, closed below.
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            let [read, write] = fds;
            assert!(!wait(&[read], Duration::ZERO), "an empty pipe has nothing to read");
            assert!(!wait(&[], Duration::ZERO), "nothing watched, nothing to read");
            // SAFETY: one byte from a live buffer into our pipe.
            assert_eq!(unsafe { libc::write(write, [1u8].as_ptr().cast(), 1) }, 1);
            assert!(wait(&[read], Duration::ZERO));
            assert!(wait(&[read], Duration::from_secs(1)), "a readable file does not wait the timeout");
            assert_eq!(readable(&[read]), vec![super::super::Ready::Data]);
            // SAFETY: our own pipe's writing end, closed once.
            unsafe { libc::close(write) };
            assert_eq!(readable(&[read]), vec![super::super::Ready::Ended], "the other end closed it");
            // SAFETY: our own pipe's reading end, closed once.
            unsafe { libc::close(read) };
        }

        #[test]
        fn a_file_closed_while_watched_ends_rather_than_spinning() {
            // A descriptor that is never open. One closed here could be reused at once by a test
            // running beside this one.
            let closed = c_int::MAX - 8;
            // poll answers at once for a file that is not open: that is its end, for its handler.
            assert!(wait(&[closed], Duration::from_secs(5)));
            assert_eq!(readable(&[closed]), vec![super::super::Ready::Ended]);
        }

        #[test]
        fn a_wake_left_unanswered_is_given_again() {
            assert!(!waiting(false, Duration::ZERO));
            assert!(waiting(true, Duration::ZERO), "no second wake while the first is answered");
            assert!(!waiting(true, UNANSWERED), "but a wake nobody answered is given again");
        }

        #[test]
        fn handlers_watching_the_same_file_let_go_of_it_one_at_a_time() {
            // A descriptor no other test watches.
            let fd = c_int::MAX - 7;
            let count = || WATCHED.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|&&w| w == fd).count();
            watch(fd);
            watch(fd);
            assert_eq!(count(), 2);
            unwatch(fd);
            assert_eq!(count(), 1);
            unwatch(fd);
            unwatch(fd);
            assert_eq!(count(), 0);
        }

        #[test]
        fn only_a_size_the_editor_does_not_have_is_news_for_it() {
            let mut windows = Windows { open: Vec::new(), closed: Vec::new() };
            windows.open.push(Open::new(1, false, (300, 200)));
            windows.open.push(Open::new(2, true, (300, 200)));
            assert!(!windows.configured(1, (300, 200)), "the size it has");
            assert!(windows.configured(1, (400, 250)));
            assert_eq!(windows.get(1).and_then(|o| o.resized.take()), Some((400, 250)));
            assert!(!windows.configured(1, (400, 250)), "told once");
            assert!(!windows.configured(2, (500, 500)), "a fixed size is not resized");
            assert!(!windows.configured(3, (500, 500)), "not one of ours");
            assert!(windows.ours(2) && !windows.ours(3));
        }

        #[test]
        fn a_window_left_bigger_than_its_editor_is_asked_again_until_it_fits() {
            let mut windows = Windows { open: Vec::new(), closed: Vec::new() };
            windows.open.push(Open::new(1, false, (300, 200)));
            let start = Instant::now();
            // The user drags it wider; the editor keeps its shape, and the window is asked to fit.
            assert!(windows.configured(1, (450, 200)));
            assert_eq!(windows.get(1).and_then(|o| o.resized.take()), Some((450, 200)));
            assert_eq!(windows.sized(1, (300, 200), start), Some(false));
            assert!(windows.ask_again(start).is_empty(), "the window manager is given time");
            // It let that go (the drag went on): asked again, and again, a few times at most.
            assert_eq!(windows.ask_again(start + ASK_AGAIN), vec![(1, (300, 200))]);
            assert!(windows.ask_again(start + ASK_AGAIN).is_empty());
            let mut at = start + ASK_AGAIN;
            let mut asks = 1;
            loop {
                at += ASK_AGAIN;
                // A window manager that refuses says so with the size the window already has.
                assert!(!windows.configured(1, (450, 200)), "a refusal is not the user's resize");
                if windows.ask_again(at).is_empty() {
                    break;
                }
                asks += 1;
            }
            assert_eq!(asks, ASKS, "a window manager that never gives in is not asked for ever");
            // Once it fits, it is left alone.
            assert_eq!(windows.sized(1, (300, 200), at), Some(false));
            assert!(!windows.configured(1, (300, 200)), "its own size is no news");
            assert!(windows.ask_again(at + ASK_AGAIN * 4).is_empty());
        }

        #[test]
        fn a_size_the_user_dragged_to_since_is_told_before_the_window_is_asked_anything() {
            let mut windows = Windows { open: vec![Open::new(1, false, (300, 200))], closed: Vec::new() };
            let now = Instant::now();
            assert!(windows.configured(1, (400, 200)));
            assert_eq!(windows.get(1).and_then(|o| o.resized.take()), Some((400, 200)));
            // The drag goes on while the editor takes the first size.
            assert!(windows.configured(1, (500, 200)));
            assert_eq!(windows.sized(1, (400, 200), now), None, "the window is not pulled back under the drag");
            assert_eq!(windows.get(1).and_then(|o| o.resized.take()), Some((500, 200)));
            assert_eq!(windows.sized(1, (500, 200), now), None, "it has that size");
        }

        #[test]
        fn a_window_that_left_is_neither_told_nor_followed() {
            let mut windows = Windows { open: vec![Open::new(1, false, (300, 200))], closed: Vec::new() };
            assert!(!windows.embedded(1, 10));
            assert_eq!(windows.activated(1, true), vec![10]);
            assert!(windows.activated(1, true).is_empty(), "told once");
            assert!(windows.embedded(1, 11), "one embedded later is told the window is active");
            if let Some(open) = windows.get(1) {
                open.focused = Some(10);
            }
            windows.left(1, 10);
            assert!(!windows.embeds(10) && windows.embeds(11));
            assert_eq!(windows.get(1).and_then(|o| o.focused), None);
            assert_eq!(windows.activated(1, false), vec![11]);
        }

        #[test]
        fn the_keyboard_going_to_the_editor_in_a_window_does_not_leave_the_window() {
            assert!(moves_keyboard(NotifyMode::NORMAL, NotifyDetail::NONLINEAR));
            assert!(moves_keyboard(NotifyMode::NORMAL, NotifyDetail::NONLINEAR_VIRTUAL), "from the editor to another window");
            assert!(!moves_keyboard(NotifyMode::NORMAL, NotifyDetail::INFERIOR));
            assert!(!moves_keyboard(NotifyMode::GRAB, NotifyDetail::NONLINEAR));
            assert!(!moves_keyboard(NotifyMode::NORMAL, NotifyDetail::POINTER));
        }

        #[test]
        fn the_earliest_timer_is_the_one_waited_for_until_the_next_idle() {
            let now = Instant::now();
            schedule(now + Duration::from_secs(9));
            schedule(now + Duration::from_secs(3));
            schedule(now + Duration::from_secs(5));
            assert_eq!(*NEXT.lock().unwrap_or_else(PoisonError::into_inner), Some(now + Duration::from_secs(3)));
            PENDING.store(true, Ordering::Release);
            idled(None);
            assert_eq!(*NEXT.lock().unwrap_or_else(PoisonError::into_inner), None);
            assert!(!PENDING.load(Ordering::Acquire));
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub use x11::{Window, idled, readable, resize_handle, scale, schedule, serve, unwatch, watch};

#[cfg(target_os = "macos")]
mod cocoa {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowDelegate, NSWindowStyleMask};
    use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; the delegate adds no `Drop`.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "LoopcraftPluginEditorDelegate"]
        #[ivars = Arc<AtomicBool>]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl NSWindowDelegate for Delegate {
            // The close button hides the window; it is taken down on the next idle, after the
            // plugin's editor in it.
            #[unsafe(method(windowShouldClose:))]
            fn window_should_close(&self, sender: &NSWindow) -> bool {
                self.ivars().store(true, Ordering::Release);
                sender.orderOut(None);
                crate::wake();
                false
            }

            // A drag of its edges: the interface is woken to pass the new size on to the editor
            // (`Window::user_size`), which it would otherwise do only at its next frame.
            #[unsafe(method(windowDidResize:))]
            fn window_did_resize(&self, _notification: &NSNotification) {
                crate::wake();
            }
        }
    );

    impl Delegate {
        fn new(mtm: MainThreadMarker, closed: Arc<AtomicBool>) -> Retained<Delegate> {
            let this = Delegate::alloc(mtm).set_ivars(closed);
            // SAFETY: NSObject's plain initialiser.
            unsafe { msg_send![super(this), init] }
        }
    }

    pub struct Window {
        window: Retained<NSWindow>,
        _delegate: Retained<Delegate>,
        closed: Arc<AtomicBool>,
        /// The size the editor in it was last given, in points.
        size: Cell<(u32, u32)>,
    }

    impl Window {
        pub fn open(title: &str, width: u32, height: u32, resizable: bool) -> Result<Window, String> {
            let mtm = MainThreadMarker::new().ok_or("plugin editors are shown from the main thread")?;
            let mut style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable;
            if resizable {
                style |= NSWindowStyleMask::Resizable;
            }
            let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(f64::from(width.min(16384)), f64::from(height.min(16384))));
            // SAFETY: a plain window of ours, on the main thread; it is not released when closed,
            // so it lives as long as `window` holds it.
            let window = unsafe {
                let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false);
                window.setReleasedWhenClosed(false);
                // In front of the app's window while the app is in front, as the editor's owner.
                window.setLevel(objc2_app_kit::NSFloatingWindowLevel);
                window
            };
            window.setHidesOnDeactivate(true);
            window.setTitle(&NSString::from_str(title));
            window.center();
            let closed = Arc::new(AtomicBool::new(false));
            let delegate = Delegate::new(mtm, closed.clone());
            window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            if window.contentView().is_none() {
                return Err("macOS would not make a window for the editor".into());
            }
            Ok(Window { window, _delegate: delegate, closed, size: Cell::new((width.min(16384), height.min(16384))) })
        }

        /// The window's content view, an `NSView`, that the editor is embedded in.
        pub fn handle(&self) -> *mut c_void {
            self.window.contentView().map_or(std::ptr::null_mut(), |view| Retained::as_ptr(&view).cast_mut().cast())
        }

        pub fn show(&self) {
            self.window.makeKeyAndOrderFront(None);
        }

        pub fn raise(&self) {
            if self.window.isMiniaturized() {
                self.window.deminiaturize(None);
            }
            self.show();
        }

        /// The editor in it is now `width` × `height`.
        pub fn resize(&mut self, width: u32, height: u32) {
            resize_window(&self.window, width, height);
            self.size.set((width.clamp(1, 16384), height.clamp(1, 16384)));
        }

        pub fn closed(&self) -> bool {
            self.closed.load(Ordering::Acquire)
        }

        /// Puts the window back to the size the editor was last given.
        pub fn revert(&mut self) {
            let (width, height) = self.size.get();
            resize_window(&self.window, width, height);
        }

        /// The size the user dragged the window to, when it is not the one the editor was given.
        pub fn user_size(&self) -> Option<(u32, u32)> {
            let frame = self.window.contentView()?.frame();
            let now = (frame.size.width.round().clamp(1.0, 16384.0) as u32, frame.size.height.round().clamp(1.0, 16384.0) as u32);
            (now != self.size.get()).then_some(now)
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            self.window.setDelegate(None);
            self.window.close();
        }
    }

    fn resize_window(window: &NSWindow, width: u32, height: u32) {
        window.setContentSize(NSSize::new(f64::from(width.clamp(1, 16384)), f64::from(height.clamp(1, 16384))));
    }

    /// Makes the window whose content view is `handle` the size that holds an editor of `width` × `height`.
    pub fn resize_handle(handle: *mut c_void, width: u32, height: u32) {
        // SAFETY: `handle` is the content view of one of our windows, alive while its editor is.
        let view = unsafe { handle.cast::<objc2_app_kit::NSView>().as_ref() };
        if let Some(window) = view.and_then(|view| view.window()) {
            resize_window(&window, width, height);
        }
    }

    /// Cocoa sizes are in points, which editors are told in too.
    pub fn scale() -> f64 {
        1.0
    }
}

#[cfg(target_os = "macos")]
pub use cocoa::{Window, resize_handle, scale};

#[cfg(not(any(windows, unix)))]
pub struct Window;

#[cfg(not(any(windows, unix)))]
impl Window {
    pub fn open(_title: &str, _width: u32, _height: u32, _resizable: bool) -> Result<Window, String> {
        Err("plugin editors are shown in windows of their own on this system".into())
    }
    pub fn handle(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn show(&self) {}
    pub fn raise(&self) {}
    pub fn resize(&mut self, _width: u32, _height: u32) {}
    pub fn closed(&self) -> bool {
        true
    }
    pub fn user_size(&self) -> Option<(u32, u32)> {
        None
    }
    pub fn revert(&mut self) {}
}

#[cfg(not(any(windows, unix)))]
pub fn resize_handle(_handle: *mut c_void, _width: u32, _height: u32) {}

#[cfg(not(any(windows, unix)))]
pub fn scale() -> f64 {
    1.0
}

/// Linux's editor run loop, where there is none: nothing is ever watched or scheduled.
#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn serve() -> bool {
    false
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn watch(_fd: std::ffi::c_int) {}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn unwatch(_fd: std::ffi::c_int) {}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn schedule(_at: std::time::Instant) {}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn idled(_next: Option<std::time::Instant>) {}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn readable(fds: &[std::ffi::c_int]) -> Vec<Ready> {
    fds.iter().map(|_| Ready::polled(false, false)).collect()
}
