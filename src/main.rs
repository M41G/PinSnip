// The exe is built without Rust's standard library and without a C runtime, to stay tiny.
// Tests still run on the normal standard library.
#![cfg_attr(not(test), no_std, no_main)]
//! PinSnip: press the hotkey, drag a region, and it floats on screen as its own window.
//! The picture only ever lives in memory: closing the window frees it.

extern crate alloc;

use alloc::boxed::Box;
use core::arch::x86_64::{_mm_cvtss_f32, _mm_set_ss, _mm_sqrt_ss};
use core::mem::zeroed;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::{Dwm::*, Gdi::*};
use windows_sys::Win32::System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, Registry::*, Threading::*};
use windows_sys::Win32::UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*};
use windows_sys::core::{PCWSTR, w};

// A hotkey is packed as modifiers << 16 | virtual key, the form saved in the registry.
const DEFAULT_HOTKEY: u32 = (MOD_CONTROL | MOD_SHIFT) << 16 | 'S' as u32;
const SETTINGS_KEY: PCWSTR = w!("Software\\PinSnip"); // under HKEY_CURRENT_USER
const HOTKEY_VALUE: PCWSTR = w!("Hotkey");

const WM_TRAY: u32 = WM_APP + 1;
const MENU_SNIP: usize = 1;
const MENU_QUIT: usize = 2;
const MENU_HOTKEY: usize = 3;
const HOVER_TIMER: usize = 1;
const IDLE_TIMER: usize = 2; // on the main window; no other timer may use this id
const IDLE_MS: u32 = 3000; // quiet time before idle memory is handed back to Windows
const HOVER_POLL_MS: u32 = 100;

const DIM_STRIP_ROWS: i32 = 64;
const TEXT_CAPACITY: usize = 160; // UTF-16 units; the longest message is about 130
const MIN_SELECTION: i32 = 4;
const MIN_SNIP_SIZE: i32 = 24;
// Sizes in 96-dpi pixels, scaled to the monitor's dpi.
const RESIZE_BORDER: i32 = 6;
const BUTTON_SIZE: i32 = 28;
const BUTTON_MARGIN: i32 = 8;
const BUTTON_GAP: i32 = 6;

const APP_ICON: PCWSTR = 1 as PCWSTR; // resource id in assets/pinsnip.rc
const CF_DIB: u32 = 8; // standard clipboard format id, saves pulling in the Ole feature

const GLYPH_COPY: u16 = 0xE8C8;
const GLYPH_COPIED: u16 = 0xE73E; // check mark
const GLYPH_PIN: u16 = 0xE718;
const GLYPH_PINNED: u16 = 0xE841; // filled pin
const GLYPH_CLOSE: u16 = 0xE8BB;
const RING_ALPHA: f32 = 0.18; // faint white rim around each button
// COLORREF is BGR.
const ACCENT: COLORREF = 0x00D4_7800; // Windows blue (0, 120, 212)
const WHITE: COLORREF = 0x00FF_FFFF;
const BUTTON_FILL: COLORREF = 0x0020_2020;
const BUTTON_HOT_FILL: COLORREF = 0x0040_4040;
const CLOSE_HOT_FILL: COLORREF = 0x001C_2BC4; // Windows close red (196, 43, 28)
const BRAND_BLUE: COLORREF = 0x00F5_800A; // logo blue (10, 128, 245)
const PICKER_BACKGROUND: COLORREF = 0x0020_2020;
const HINT_GRAY: COLORREF = 0x00A0_A0A0;
const ERROR_RED: COLORREF = 0x006B_6BFF; // (255, 107, 107)
const PICKER_WIDTH: i32 = 380; // hotkey picker, 96-dpi px
const PICKER_HEIGHT: i32 = 150;
const BUTTON_ALPHA: u8 = 190;
const BUTTON_HOT_ALPHA: u8 = 235;
// Soft shadow under each snip, sizes in 96-dpi pixels. Radius matches Windows 11 round corners.
const SHADOW_SPREAD: i32 = 16;
const SHADOW_OFFSET: i32 = 4; // light from above: shadow sits a little lower
const SHADOW_ALPHA: f32 = 0.35;
const CORNER_RADIUS: i32 = 8;

static OVERLAY_OPEN: AtomicBool = AtomicBool::new(false);
static HOTKEY: AtomicU32 = AtomicU32::new(DEFAULT_HOTKEY);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// 32bpp top-down bitmap selected into its own memory DC.
struct Image {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u32,
    width: i32,
    height: i32,
}

impl Image {
    fn new(width: i32, height: i32) -> Image {
        unsafe {
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height; // negative height = top-down rows
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let previous = SelectObject(dc, bitmap);
            Image { dc, bitmap, previous, pixels: bits.cast(), width, height }
        }
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { core::slice::from_raw_parts_mut(self.pixels, (self.width * self.height) as usize) }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Fullscreen frozen copy of the desktop the user drags a selection on.
struct Overlay {
    frame: Image,
    origin: POINT,
    anchor: Option<POINT>,
    cursor: POINT,
    previous_foreground: HWND, // gets focus back when the overlay closes
}

impl Overlay {
    fn selection(&self) -> RECT {
        match self.anchor {
            Some(anchor) => normalize(anchor, self.cursor, self.frame.width, self.frame.height),
            None => RECT::default(),
        }
    }
}

/// One floating snip window.
struct Snip {
    image: Image,
    pinned: bool,
    hover: bool,
    hot: Option<Button>,
    copied: bool, // shows a check on the copy button until the cursor leaves it
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Copy,
    Pin,
    Close,
}

/// All memory comes straight from the Windows process heap.
#[cfg(not(test))]
struct ProcessHeap;

#[cfg(not(test))]
#[global_allocator]
static HEAP: ProcessHeap = ProcessHeap;

// shortcut: ignores layout.align(), the heap aligns to 16 bytes, upgrade if a type ever needs more.
#[cfg(not(test))]
unsafe impl core::alloc::GlobalAlloc for ProcessHeap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size()).cast() }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _: core::alloc::Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, pointer.cast()) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, _: core::alloc::Layout, new_size: usize) -> *mut u8 {
        unsafe { HeapReAlloc(GetProcessHeap(), 0, pointer.cast(), new_size).cast() }
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(1) }
}

/// The linker expects this symbol in any exe that uses floating point; the C runtime normally supplies it.
#[cfg(not(test))]
#[unsafe(no_mangle)]
static _fltused: i32 = 0;

/// The compiler turns copies and fills into calls to memcpy and memset; the C runtime normally
/// supplies them.
// shortcut: only the two the release exe calls; if the linker ever reports memmove or memcmp
// as unresolved, add it here the same way.
#[cfg(not(test))]
#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(destination: *mut u8, source: *const u8, count: usize) -> *mut u8 {
    unsafe {
        core::arch::asm!("rep movsb", inout("rcx") count => _, inout("rdi") destination => _, inout("rsi") source => _, options(nostack, preserves_flags));
    }
    destination
}

#[cfg(not(test))]
#[unsafe(no_mangle)]
unsafe extern "C" fn memset(destination: *mut u8, value: i32, count: usize) -> *mut u8 {
    unsafe {
        core::arch::asm!("rep stosb", inout("rcx") count => _, inout("rdi") destination => _, in("al") value as u8, options(nostack, preserves_flags));
    }
    destination
}

/// Linker options for the exe, read by link.exe from this section: no console window, start at
/// `entry`, and no C runtime libraries. Kept here instead of build.rs so the tests link normally.
#[cfg(not(any(test, debug_assertions)))]
#[used]
#[unsafe(link_section = ".drectve")]
static LINKER_OPTIONS: [u8; 47] = *b" /SUBSYSTEM:WINDOWS /ENTRY:entry /NODEFAULTLIB ";

/// Debug builds keep unoptimized code that still calls into the C runtime, so they link it.
#[cfg(all(not(test), debug_assertions))]
#[used]
#[unsafe(link_section = ".drectve")]
static LINKER_OPTIONS: [u8; 72] = *b" /SUBSYSTEM:WINDOWS /ENTRY:entry /DEFAULTLIB:vcruntime /DEFAULTLIB:ucrt ";

/// Where Windows starts the exe.
#[cfg(not(test))]
#[unsafe(no_mangle)]
extern "system" fn entry() -> ! {
    main();
    unsafe { ExitProcess(0) }
}

fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CreateMutexW(null(), 0, w!("PinSnip.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
        register_class(w!("PinSnipMain"), main_proc, IDC_ARROW, 0);
        register_class(w!("PinSnipOverlay"), overlay_proc, IDC_CROSS, 0);
        register_class(w!("PinSnipWindow"), snip_proc, IDC_ARROW, CS_HREDRAW | CS_VREDRAW);
        register_class(w!("PinSnipShadow"), DefWindowProcW, IDC_ARROW, 0);
        register_class(w!("PinSnipHotkey"), picker_proc, IDC_ARROW, 0);

        // Never shown: owns the hotkey and the tray icon.
        let main = CreateWindowExW(0, w!("PinSnipMain"), w!("PinSnip"), 0, 0, 0, 0, 0, null_mut(), null_mut(), instance(), null());
        HOTKEY.store(load_hotkey(), Relaxed);
        add_tray_icon(main);
        if !register_hotkey(main, HOTKEY.load(Relaxed)) {
            let text = hotkey_label(HOTKEY.load(Relaxed))
                .push(" is already used by another app.\n\nRight-click the PinSnip tray icon and choose Change hotkey.");
            MessageBoxW(null_mut(), text.as_ptr(), w!("PinSnip"), MB_ICONWARNING);
        }

        SetTimer(main, IDLE_TIMER, IDLE_MS, None);
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            // Every message pushes the idle timer back, except the timer's own: that would
            // start it again and wake PinSnip up every few seconds for nothing.
            if msg.message != WM_TIMER || msg.wParam != IDLE_TIMER {
                SetTimer(main, IDLE_TIMER, IDLE_MS, None);
            }
        }
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY => start_snip(),
            WM_TIMER if wparam == IDLE_TIMER => {
                KillTimer(hwnd, IDLE_TIMER);
                release_idle_memory();
            }
            WM_TRAY => match lparam as u32 {
                WM_LBUTTONUP => start_snip(),
                WM_RBUTTONUP => show_tray_menu(hwnd),
                _ => {}
            },
            _ if msg == TASKBAR_CREATED.load(Relaxed) => add_tray_icon(hwnd), // Explorer restarted
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        0
    }
}

fn tray_icon_data(main: HWND) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = main;
    data.uID = 1;
    data
}

unsafe fn add_tray_icon(main: HWND) {
    unsafe {
        let mut data = tray_icon_data(main);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        // Small-icon size picks the hand-tuned 16-24 px image instead of a shrunk 32 px one.
        let (icon_width, icon_height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        data.hIcon = LoadImageW(instance(), APP_ICON, IMAGE_ICON, icon_width, icon_height, 0);
        set_tray_tip(&mut data);
        Shell_NotifyIconW(NIM_ADD, &data);
    }
}

/// Shows the current hotkey in the tray icon's tooltip.
unsafe fn update_tray_tip(main: HWND) {
    let mut data = tray_icon_data(main);
    data.uFlags = NIF_TIP;
    set_tray_tip(&mut data);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

fn set_tray_tip(data: &mut NOTIFYICONDATAW) {
    let tip = Text::new().push("PinSnip (").append(&hotkey_label(HOTKEY.load(Relaxed))).push(")");
    data.szTip[..tip.length].copy_from_slice(tip.units());
}

unsafe fn show_tray_menu(main: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, MENU_SNIP, w!("Snip"));
        let change = Text::new().push("Change hotkey (").append(&hotkey_label(HOTKEY.load(Relaxed))).push(")...");
        AppendMenuW(menu, MF_STRING, MENU_HOTKEY, change.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);
        SetForegroundWindow(main); // lets the menu close when clicking elsewhere
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, cursor.x, cursor.y, 0, main, null());
        DestroyMenu(menu);
        match choice as usize {
            MENU_SNIP => start_snip(),
            MENU_HOTKEY => open_hotkey_picker(main),
            MENU_QUIT => {
                Shell_NotifyIconW(NIM_DELETE, &tray_icon_data(main));
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
}

unsafe fn register_hotkey(main: HWND, hotkey: u32) -> bool {
    unsafe { RegisterHotKey(main, 1, hotkey >> 16 | MOD_NOREPEAT, hotkey & 0xFFFF) != 0 }
}

/// The saved hotkey, or the default when none is saved yet.
fn load_hotkey() -> u32 {
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    let found = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, SETTINGS_KEY, HOTKEY_VALUE, RRF_RT_REG_DWORD, null_mut(), (&raw mut value).cast(), &mut size)
    } == ERROR_SUCCESS;
    if found && value & 0xFFFF != 0 { value } else { DEFAULT_HOTKEY }
}

fn save_hotkey(hotkey: u32) {
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, SETTINGS_KEY, HOTKEY_VALUE, REG_DWORD, (&raw const hotkey).cast(), size_of::<u32>() as u32) };
}

/// A short piece of UI text as null-terminated UTF-16 in a fixed buffer, the form Windows takes.
/// Text that does not fit is cut off.
#[derive(Clone, Copy)]
struct Text {
    buffer: [u16; TEXT_CAPACITY],
    length: usize, // without the null at the end
}

impl Text {
    fn new() -> Text {
        Text { buffer: [0; TEXT_CAPACITY], length: 0 }
    }

    fn units(&self) -> &[u16] {
        &self.buffer[..self.length]
    }

    fn as_ptr(&self) -> PCWSTR {
        self.buffer.as_ptr()
    }

    fn push_unit(mut self, unit: u16) -> Text {
        if self.length < TEXT_CAPACITY - 1 {
            self.buffer[self.length] = unit;
            self.length += 1;
        }
        self
    }

    /// Appends `text`, which must be plain ASCII like all of PinSnip's own wording.
    fn push(mut self, text: &str) -> Text {
        for byte in text.bytes() {
            self = self.push_unit(byte as u16);
        }
        self
    }

    fn append(mut self, other: &Text) -> Text {
        for &unit in other.units() {
            self = self.push_unit(unit);
        }
        self
    }

    /// Appends the name of a key: "S", "F12", or what Windows calls it ("Page Up").
    fn push_key_name(mut self, virtual_key: u32) -> Text {
        match virtual_key {
            0x30..=0x39 | 0x41..=0x5A => self.push_unit(virtual_key as u16), // digits and letters
            0x70..=0x87 => {
                let number = (virtual_key - 0x6F) as u16; // F1 to F24
                self = self.push("F");
                if number >= 10 {
                    self = self.push_unit('0' as u16 + number / 10);
                }
                self.push_unit('0' as u16 + number % 10)
            }
            _ => {
                // Navigation keys share scan codes with the number pad: the extended bit tells them apart.
                let extended = matches!(virtual_key, 0x21..=0x28 | 0x2C..=0x2E | 0x6F | 0x90);
                let scan_code = unsafe { MapVirtualKeyW(virtual_key, MAPVK_VK_TO_VSC) };
                let room = &mut self.buffer[self.length..];
                let length = unsafe { GetKeyNameTextW((scan_code << 16 | (extended as u32) << 24) as i32, room.as_mut_ptr(), room.len() as i32) };
                self.length += length.max(0) as usize;
                self
            }
        }
    }
}

/// "Ctrl+Shift+S" for a packed hotkey.
fn hotkey_label(hotkey: u32) -> Text {
    modifier_prefix(hotkey >> 16).push_key_name(hotkey & 0xFFFF)
}

/// "Ctrl+Alt+Shift+Win+" for the modifiers that are set.
fn modifier_prefix(modifiers: u32) -> Text {
    let mut prefix = Text::new();
    for (flag, name) in [(MOD_CONTROL, "Ctrl+"), (MOD_ALT, "Alt+"), (MOD_SHIFT, "Shift+"), (MOD_WIN, "Win+")] {
        if modifiers & flag != 0 {
            prefix = prefix.push(name);
        }
    }
    prefix
}

/// Modifier keys held down right now, as RegisterHotKey flags.
unsafe fn held_modifiers() -> u32 {
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(key as i32) } < 0;
    let mut modifiers = 0;
    for (key, flag) in [(VK_CONTROL, MOD_CONTROL), (VK_MENU, MOD_ALT), (VK_SHIFT, MOD_SHIFT), (VK_LWIN, MOD_WIN), (VK_RWIN, MOD_WIN)] {
        if down(key) {
            modifiers |= flag;
        }
    }
    modifiers
}

/// Whether a key can be a hotkey on its own (F-keys, Print Screen, Pause) or needs Ctrl, Alt or
/// Win with it, so plain typing keys are never taken over.
fn needs_modifier(virtual_key: u32, modifiers: u32) -> bool {
    let stands_alone = matches!(virtual_key, 0x70..=0x87) || virtual_key == VK_SNAPSHOT as u32 || virtual_key == VK_PAUSE as u32;
    !stands_alone && modifiers & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0
}

fn is_modifier_key(virtual_key: u32) -> bool {
    matches!(virtual_key, 0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C) // Shift, Ctrl, Alt, left/right variants, Win
}

/// Small window that waits for the new hotkey to be pressed.
struct HotkeyPicker {
    main: HWND,
    shown: Text,                 // the combination on display
    error: Option<&'static str>, // replaces the hint after a rejected combination
    saved: bool,
}

/// Opens the picker centered on the monitor under the cursor. The current hotkey is released
/// while it is open, so pressing it is captured instead of starting a snip.
unsafe fn open_hotkey_picker(main: HWND) {
    unsafe {
        let existing = FindWindowW(w!("PinSnipHotkey"), null());
        if !existing.is_null() {
            SetForegroundWindow(existing);
            return;
        }
        UnregisterHotKey(main, 1);
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..zeroed() };
        GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut unused) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
        let (picker_width, picker_height) = (PICKER_WIDTH * dpi as i32 / 96, PICKER_HEIGHT * dpi as i32 / 96);
        let work = info.rcWork;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("PinSnipHotkey"),
            w!("PinSnip hotkey"),
            WS_POPUP,
            work.left + (width(&work) - picker_width) / 2,
            work.top + (height(&work) - picker_height) / 2,
            picker_width,
            picker_height,
            null_mut(),
            null_mut(),
            instance(),
            null(),
        );
        round_frame(hwnd);
        attach(hwnd, HotkeyPicker { main, shown: hotkey_label(HOTKEY.load(Relaxed)), error: None, saved: false });
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn picker_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let Some(picker) = state::<HotkeyPicker>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_PAINT => paint_buffered(hwnd, |dc| draw_picker(hwnd, picker, dc)),
            WM_ERASEBKGND => return 1,
            // SYSKEYDOWN carries Alt combinations. Print Screen only ever sends a key-up.
            WM_KEYDOWN | WM_SYSKEYDOWN => picker_key(hwnd, picker, wparam as u32),
            WM_KEYUP | WM_SYSKEYUP if wparam == VK_SNAPSHOT as usize => picker_key(hwnd, picker, wparam as u32),
            WM_KEYUP | WM_SYSKEYUP => {
                let modifiers = held_modifiers();
                picker.shown = if modifiers == 0 { hotkey_label(HOTKEY.load(Relaxed)) } else { modifier_prefix(modifiers).push("...") };
                InvalidateRect(hwnd, null(), 0);
            }
            WM_ACTIVATE if wparam & 0xFFFF == WA_INACTIVE as usize => {
                DestroyWindow(hwnd); // clicked away: cancel
            }
            WM_NCDESTROY => {
                if !picker.saved {
                    register_hotkey(picker.main, HOTKEY.load(Relaxed)); // cancelled: back to the old hotkey
                }
                detach::<HotkeyPicker>(hwnd);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        0
    }
}

unsafe fn picker_key(hwnd: HWND, picker: &mut HotkeyPicker, virtual_key: u32) {
    unsafe {
        let modifiers = held_modifiers();
        if virtual_key == VK_ESCAPE as u32 && modifiers == 0 {
            DestroyWindow(hwnd);
            return;
        }
        if is_modifier_key(virtual_key) {
            picker.shown = modifier_prefix(modifiers).push("...");
        } else {
            let hotkey = modifiers << 16 | virtual_key;
            picker.shown = hotkey_label(hotkey);
            if needs_modifier(virtual_key, modifiers) {
                picker.error = Some("Hold Ctrl, Alt or Win with that key.");
            } else if register_hotkey(picker.main, hotkey) {
                HOTKEY.store(hotkey, Relaxed);
                save_hotkey(hotkey);
                update_tray_tip(picker.main);
                picker.saved = true;
                DestroyWindow(hwnd);
                return;
            } else {
                picker.error = Some("Already used by another app. Try another.");
            }
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe fn draw_picker(hwnd: HWND, picker: &HotkeyPicker, dc: HDC) {
    unsafe {
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);
        let background = CreateSolidBrush(PICKER_BACKGROUND);
        FillRect(dc, &client, background);
        DeleteObject(background);
        SetBkMode(dc, TRANSPARENT as i32);

        let (hint, hint_color) = match picker.error {
            Some(error) => (error, ERROR_RED),
            None => ("Hold Ctrl, Alt or Win and press a key. Esc cancels.", HINT_GRAY),
        };
        // Title, combination and hint, in rows of 96-dpi px.
        for (text, top, bottom, size, weight, color) in [
            (Text::new().push("Press a new shortcut for PinSnip"), 18, 46, 15, FW_SEMIBOLD, WHITE),
            (picker.shown, 50, 100, 28, FW_SEMIBOLD, BRAND_BLUE),
            (Text::new().push(hint), 104, 132, 12, FW_NORMAL, hint_color),
        ] {
            let font = create_font(scaled(hwnd, size), weight, w!("Segoe UI"));
            let previous_font = SelectObject(dc, font);
            SetTextColor(dc, color);
            let mut row = RECT { left: 0, top: scaled(hwnd, top), right: client.right, bottom: scaled(hwnd, bottom) };
            DrawTextW(dc, text.as_ptr(), -1, &mut row, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(dc, previous_font);
            DeleteObject(font);
        }
    }
}

/// Freezes the whole virtual screen (all monitors) and opens the selection overlay on it.
unsafe fn start_snip() {
    if OVERLAY_OPEN.swap(true, Relaxed) {
        return;
    }
    unsafe {
        let previous_foreground = GetForegroundWindow();
        let origin = POINT { x: GetSystemMetrics(SM_XVIRTUALSCREEN), y: GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let (width, height) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        let frame = Image::new(width, height);
        let screen = GetDC(null_mut());
        BitBlt(frame.dc, 0, 0, width, height, screen, origin.x, origin.y, SRCCOPY | CAPTUREBLT);
        ReleaseDC(null_mut(), screen);

        let overlay = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("PinSnipOverlay"),
            w!("PinSnip"),
            WS_POPUP,
            origin.x,
            origin.y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance(),
            null(),
        );
        attach(overlay, Overlay { frame, origin, anchor: None, cursor: POINT::default(), previous_foreground });
        ShowWindow(overlay, SW_SHOW);
        SetForegroundWindow(overlay);
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let Some(overlay) = state::<Overlay>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_PAINT => paint_overlay(hwnd, overlay),
            WM_ERASEBKGND => return 1,
            WM_LBUTTONDOWN => {
                overlay.anchor = Some(point(lparam));
                overlay.cursor = point(lparam);
                SetCapture(hwnd);
            }
            WM_MOUSEMOVE if overlay.anchor.is_some() => {
                InvalidateRect(hwnd, &overlay.selection(), 0);
                overlay.cursor = point(lparam);
                InvalidateRect(hwnd, &overlay.selection(), 0);
            }
            WM_LBUTTONUP if overlay.anchor.is_some() => {
                let selection = overlay.selection(); // before ReleaseCapture, whose WM_CAPTURECHANGED clears it
                ReleaseCapture();
                if width(&selection) >= MIN_SELECTION && height(&selection) >= MIN_SELECTION {
                    open_snip(overlay, selection);
                }
                DestroyWindow(hwnd);
            }
            WM_RBUTTONDOWN => {
                DestroyWindow(hwnd);
            }
            WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
                DestroyWindow(hwnd);
            }
            // Mouse-up will never come (e.g. Ctrl+Alt+Del mid-drag): drop the half-made selection.
            WM_CAPTURECHANGED => {
                InvalidateRect(hwnd, &overlay.selection(), 0);
                overlay.anchor = None;
            }
            WM_NCDESTROY => {
                // Hidden after the tray menu (our own main window): let Windows pick instead.
                if IsWindowVisible(overlay.previous_foreground) != 0 {
                    SetForegroundWindow(overlay.previous_foreground);
                }
                detach::<Overlay>(hwnd);
                OVERLAY_OPEN.store(false, Relaxed);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        0
    }
}

/// Runs `draw` on an off-screen buffer covering the dirty area (in window coordinates),
/// then copies it to the window. AlphaBlend straight onto the window DC did not show
/// on the user's PC, while blending into a memory bitmap does.
unsafe fn paint_buffered(hwnd: HWND, draw: impl FnOnce(HDC)) {
    unsafe {
        let mut paint: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hwnd, &mut paint);
        let area = paint.rcPaint;
        let buffer = Image::new(width(&area), height(&area));
        SetViewportOrgEx(buffer.dc, -area.left, -area.top, null_mut());
        draw(buffer.dc);
        SetViewportOrgEx(buffer.dc, 0, 0, null_mut());
        BitBlt(dc, area.left, area.top, buffer.width, buffer.height, buffer.dc, 0, 0, SRCCOPY);
        EndPaint(hwnd, &paint);
    }
}

/// Bright selection and dimmed surround, both from `frame`. The two never overlap,
/// so painting straight to the window does not flicker and needs no back buffer.
/// The dim is made a strip of rows at a time, so no second full-screen copy is ever held.
unsafe fn paint_overlay(hwnd: HWND, overlay: &Overlay) {
    unsafe {
        let mut paint: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hwnd, &mut paint);
        let area = paint.rcPaint;
        let selection = overlay.selection();
        if width(&selection) > 0 && height(&selection) > 0 {
            BitBlt(dc, selection.left, selection.top, width(&selection), height(&selection), overlay.frame.dc, selection.left, selection.top, SRCCOPY);
            let brush = CreateSolidBrush(ACCENT);
            FrameRect(dc, &selection, brush);
            DeleteObject(brush);
            ExcludeClipRect(dc, selection.left, selection.top, selection.right, selection.bottom);
        }
        if width(&area) > 0 && height(&area) > 0 {
            let mut strip = Image::new(width(&area), height(&area).min(DIM_STRIP_ROWS));
            for top in (area.top..area.bottom).step_by(DIM_STRIP_ROWS as usize) {
                let rows = (area.bottom - top).min(DIM_STRIP_ROWS);
                BitBlt(strip.dc, 0, 0, strip.width, rows, overlay.frame.dc, area.left, top, SRCCOPY);
                GdiFlush(); // pixels must be in memory before they are read, and the last strip sent before overwriting
                for pixel in strip.pixels_mut() {
                    *pixel = half_brightness(*pixel);
                }
                BitBlt(dc, area.left, top, strip.width, rows, strip.dc, 0, 0, SRCCOPY);
            }
        }
        EndPaint(hwnd, &paint);
    }
}

/// Copies `selection` out of the frozen frame into a new window placed exactly where it was.
unsafe fn open_snip(overlay: &Overlay, selection: RECT) {
    unsafe {
        let image = Image::new(width(&selection), height(&selection));
        BitBlt(image.dc, 0, 0, image.width, image.height, overlay.frame.dc, selection.left, selection.top, SRCCOPY);

        // The shadow owns the snip: an owned window always sits right above its owner,
        // and pinning, z-order and closing on the owner carry over to the snip.
        let shadow = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            w!("PinSnipShadow"),
            w!("PinSnip"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance(),
            null(),
        );
        // APPWINDOW: an owned window is left out of Alt+Tab (and the taskbar) without it.
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_APPWINDOW,
            w!("PinSnipWindow"),
            w!("PinSnip"),
            WS_POPUP,
            overlay.origin.x + selection.left,
            overlay.origin.y + selection.top,
            image.width,
            image.height,
            shadow,
            null_mut(),
            instance(),
            null(),
        );
        round_frame(hwnd);
        attach(hwnd, Snip { image, pinned: true, hover: false, hot: None, copied: false });
        place_shadow(hwnd, true);
        ShowWindow(shadow, SW_SHOWNOACTIVATE);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE); // focus goes back to the snipped app instead
    }
}

/// Moves the snip's shadow window under it; `redraw` rebuilds the shadow for a new size.
unsafe fn place_shadow(snip: HWND, redraw: bool) {
    unsafe {
        let shadow = GetWindow(snip, GW_OWNER);
        let spread = scaled(snip, SHADOW_SPREAD);
        let mut bounds = RECT::default();
        GetWindowRect(snip, &mut bounds);
        let position = POINT { x: bounds.left - spread, y: bounds.top - spread + scaled(snip, SHADOW_OFFSET) };
        if !redraw {
            SetWindowPos(shadow, null_mut(), position.x, position.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            return;
        }

        let (snip_width, snip_height) = (width(&bounds), height(&bounds));
        let mut bitmap = Image::new(snip_width + 2 * spread, snip_height + 2 * spread);
        let bitmap_width = bitmap.width;
        let radius = scaled(snip, CORNER_RADIUS);
        // Inside the snip, away from its rounded corners, the shadow is flat: skip the maths there.
        let full = shadow_pixel(spread + snip_width / 2, spread + snip_height / 2, snip_width, snip_height, spread, radius);
        let flat = RECT { left: spread + radius, top: spread + radius, right: spread + snip_width - radius, bottom: spread + snip_height - radius };
        for (index, pixel) in bitmap.pixels_mut().iter_mut().enumerate() {
            let (x, y) = (index as i32 % bitmap_width, index as i32 / bitmap_width);
            *pixel = if contains(&flat, POINT { x, y }) { full } else { shadow_pixel(x, y, snip_width, snip_height, spread, radius) };
        }
        let size = SIZE { cx: bitmap.width, cy: bitmap.height };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        UpdateLayeredWindow(shadow, null_mut(), &position, &size, bitmap.dc, &POINT::default(), 0, &blend, ULW_ALPHA);
    }
}

unsafe extern "system" fn snip_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let Some(snip) = state::<Snip>(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_PAINT => paint_buffered(hwnd, |dc| draw_snip(hwnd, snip, dc)),
            WM_ERASEBKGND => return 1,
            WM_NCHITTEST => return snip_hit_test(hwnd, lparam) as LRESULT,
            // Sent on every mouse move over the window, edges and drag area included.
            WM_SETCURSOR => {
                let hot = button_under_cursor(hwnd);
                if !snip.hover || hot != snip.hot {
                    snip.hover = true;
                    snip.hot = hot;
                    snip.copied = false;
                    SetTimer(hwnd, HOVER_TIMER, HOVER_POLL_MS, None);
                    invalidate_buttons(hwnd);
                }
                if hot.is_some() {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    return 1;
                }
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_TIMER => {
                let mut cursor = POINT::default();
                let mut bounds = RECT::default();
                GetCursorPos(&mut cursor);
                GetWindowRect(hwnd, &mut bounds);
                if !contains(&bounds, cursor) {
                    snip.hover = false;
                    snip.hot = None;
                    snip.copied = false;
                    KillTimer(hwnd, HOVER_TIMER);
                    invalidate_buttons(hwnd);
                }
            }
            // Windows' own minimum (198x56 at 150%) would make small snips jump bigger on resize;
            // keep_aspect already enforces a minimum.
            WM_GETMINMAXINFO => (*(lparam as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 1, y: 1 },
            WM_SIZING => {
                let bounds = &mut *(lparam as *mut RECT);
                *bounds = keep_aspect(wparam as u32, *bounds, snip.image.width, snip.image.height, MIN_SNIP_SIZE);
                return 1;
            }
            WM_WINDOWPOSCHANGED => {
                let change = &*(lparam as *const WINDOWPOS);
                let resized = change.flags & SWP_NOSIZE == 0;
                if resized || change.flags & SWP_NOMOVE == 0 {
                    place_shadow(hwnd, resized);
                }
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_LBUTTONDOWN => match button_at(hwnd, point(lparam)) {
                Some(Button::Copy) => {
                    snip.copied = copy_to_clipboard(hwnd, &snip.image);
                    invalidate_buttons(hwnd);
                }
                Some(Button::Close) => {
                    DestroyWindow(GetWindow(hwnd, GW_OWNER)); // takes the snip with it
                }
                Some(Button::Pin) => {
                    snip.pinned = !snip.pinned;
                    let order = if snip.pinned { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    // Set on the owner: topmost changes carry over to the snip it owns.
                    SetWindowPos(GetWindow(hwnd, GW_OWNER), order, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    invalidate_buttons(hwnd);
                }
                None => {}
            },
            // Alt+F4 and the taskbar's "Close window": close through the owner like the X button,
            // or the shadow window is left behind.
            WM_CLOSE => {
                DestroyWindow(GetWindow(hwnd, GW_OWNER));
            }
            WM_DPICHANGED => {
                place_shadow(hwnd, true); // spread and offset scale with dpi
                InvalidateRect(hwnd, null(), 0);
            }
            WM_NCDESTROY => detach::<Snip>(hwnd),
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        0
    }
}

unsafe fn draw_snip(hwnd: HWND, snip: &Snip, dc: HDC) {
    unsafe {
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);
        let image = &snip.image;
        if client.right == image.width && client.bottom == image.height {
            BitBlt(dc, 0, 0, image.width, image.height, image.dc, 0, 0, SRCCOPY);
        } else {
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, null_mut()); // required after switching to HALFTONE
            StretchBlt(dc, 0, 0, client.right, client.bottom, image.dc, 0, 0, image.width, image.height, SRCCOPY);
        }

        if snip.hover {
            let buttons = button_rects(hwnd);
            let font = create_font(height(&buttons[0].1) * 3 / 7, FW_NORMAL, w!("Segoe Fluent Icons"));
            let previous_font = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, WHITE);
            for (button, mut rect) in buttons {
                let glyph = match button {
                    Button::Copy if snip.copied => GLYPH_COPIED,
                    Button::Copy => GLYPH_COPY,
                    Button::Pin if snip.pinned => GLYPH_PINNED,
                    Button::Pin => GLYPH_PIN,
                    Button::Close => GLYPH_CLOSE,
                };
                let hot = snip.hot == Some(button);
                let (fill, alpha) = match button {
                    Button::Close if hot => (CLOSE_HOT_FILL, BUTTON_HOT_ALPHA),
                    Button::Copy if snip.copied => (ACCENT, BUTTON_HOT_ALPHA),
                    Button::Pin if snip.pinned => (ACCENT, BUTTON_HOT_ALPHA),
                    _ if hot => (BUTTON_HOT_FILL, BUTTON_HOT_ALPHA),
                    _ => (BUTTON_FILL, BUTTON_ALPHA),
                };
                draw_disc(dc, &rect, fill, alpha);
                DrawTextW(dc, &glyph, 1, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
            SelectObject(dc, previous_font);
            DeleteObject(font);
        }
    }
}

unsafe fn create_font(pixel_height: i32, weight: u32, face: PCWSTR) -> HFONT {
    unsafe {
        CreateFontW(
            -pixel_height.max(1), // 0 would mean "default size"
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face,
        )
    }
}

unsafe fn snip_hit_test(hwnd: HWND, lparam: LPARAM) -> u32 {
    unsafe {
        let mut cursor = point(lparam);
        ScreenToClient(hwnd, &mut cursor);
        if button_at(hwnd, cursor).is_some() {
            return HTCLIENT;
        }
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);
        hit_zone(cursor, client.right, client.bottom, scaled(hwnd, RESIZE_BORDER))
    }
}

/// Copy, pin and close buttons, left to right in the top-right corner.
unsafe fn button_rects(hwnd: HWND) -> [(Button, RECT); 3] {
    unsafe {
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);
        let [copy, pin, close] =
            button_layout(client.right, client.bottom, scaled(hwnd, BUTTON_SIZE), scaled(hwnd, BUTTON_MARGIN), scaled(hwnd, BUTTON_GAP));
        [(Button::Copy, copy), (Button::Pin, pin), (Button::Close, close)]
    }
}

unsafe fn button_at(hwnd: HWND, client_point: POINT) -> Option<Button> {
    let buttons = unsafe { button_rects(hwnd) };
    buttons.into_iter().find(|(_, rect)| contains(rect, client_point)).map(|(button, _)| button)
}

unsafe fn button_under_cursor(hwnd: HWND) -> Option<Button> {
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);
        ScreenToClient(hwnd, &mut cursor);
        button_at(hwnd, cursor)
    }
}

/// Blends an anti-aliased, faintly rimmed disc filling `area` onto `dc`.
unsafe fn draw_disc(dc: HDC, area: &RECT, fill: COLORREF, alpha: u8) {
    let size = width(area);
    let mut disc = Image::new(size, size);
    for (index, pixel) in disc.pixels_mut().iter_mut().enumerate() {
        *pixel = disc_pixel(index as i32 % size, index as i32 / size, size, fill, alpha);
    }
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    unsafe { AlphaBlend(dc, area.left, area.top, size, size, disc.dc, 0, 0, size, size, blend) };
}

unsafe fn invalidate_buttons(hwnd: HWND) {
    unsafe {
        let [(_, first), _, (_, last)] = button_rects(hwnd);
        InvalidateRect(hwnd, &RECT { left: first.left, ..last }, 0);
    }
}

/// Puts the snip on the clipboard as a CF_DIB. Returns false if another app holds the clipboard.
unsafe fn copy_to_clipboard(owner: HWND, image: &Image) -> bool {
    unsafe {
        let header_size = size_of::<BITMAPINFOHEADER>();
        let pixels = core::slice::from_raw_parts(image.pixels, (image.width * image.height) as usize);
        let memory = GlobalAlloc(GMEM_MOVEABLE, header_size + size_of_val(pixels));
        if memory.is_null() {
            return false;
        }
        let data = GlobalLock(memory).cast::<u8>();
        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: image.width,
            biHeight: image.height, // positive = bottom-up, the layout every app reads
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        data.cast::<BITMAPINFOHEADER>().write(header);
        let out = core::slice::from_raw_parts_mut(data.add(header_size).cast::<u32>(), pixels.len());
        to_bottom_up_opaque(pixels, image.width as usize, out);
        GlobalUnlock(memory);

        if OpenClipboard(owner) == 0 {
            GlobalFree(memory);
            return false;
        }
        EmptyClipboard();
        let copied = !SetClipboardData(CF_DIB, memory).is_null(); // clipboard owns memory on success
        CloseClipboard();
        if !copied {
            GlobalFree(memory);
        }
        copied
    }
}

/// Halves each colour channel of a 0x00RRGGBB pixel: the selection screen's 50% dim.
fn half_brightness(pixel: u32) -> u32 {
    (pixel >> 1) & 0x007F_7F7F
}

/// Windows 11 round corners and a blue border for a borderless window.
unsafe fn round_frame(hwnd: HWND) {
    unsafe {
        let corner = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const corner).cast(), size_of_val(&corner) as u32);
        let border = ACCENT;
        DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as u32, (&raw const border).cast(), size_of_val(&border) as u32);
    }
}

unsafe fn register_class(name: PCWSTR, proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT, cursor: PCWSTR, style: WNDCLASS_STYLES) {
    unsafe {
        let class = WNDCLASSW {
            style,
            lpfnWndProc: Some(proc),
            hInstance: instance(),
            hIcon: LoadIconW(instance(), APP_ICON), // taskbar and Alt+Tab
            hCursor: LoadCursorW(null_mut(), cursor),
            lpszClassName: name,
            ..zeroed()
        };
        RegisterClassW(&class);
    }
}

/// Hands memory pages PinSnip is not using right now back to Windows. Runs once nothing has
/// happened for IDLE_MS; Windows reloads any page it needs again on the next snip.
fn release_idle_memory() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

// Per-window state lives in a Box owned by the window, freed on WM_NCDESTROY.
unsafe fn attach<T>(hwnd: HWND, value: T) {
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(value)) as isize) };
}

unsafe fn state<'a, T>(hwnd: HWND) -> Option<&'a mut T> {
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut T).as_mut() }
}

unsafe fn detach<T>(hwnd: HWND) {
    unsafe {
        let value = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut T;
        if !value.is_null() {
            drop(Box::from_raw(value));
        }
    }
}

unsafe fn scaled(hwnd: HWND, pixels: i32) -> i32 {
    pixels * unsafe { GetDpiForWindow(hwnd) } as i32 / 96
}

/// Signed x/y packed in an LPARAM (they go negative on monitors left of or above the primary).
fn point(lparam: LPARAM) -> POINT {
    POINT { x: lparam as u16 as i16 as i32, y: (lparam >> 16) as u16 as i16 as i32 }
}

fn width(rect: &RECT) -> i32 {
    rect.right - rect.left
}

fn height(rect: &RECT) -> i32 {
    rect.bottom - rect.top
}

fn contains(rect: &RECT, p: POINT) -> bool {
    p.x >= rect.left && p.x < rect.right && p.y >= rect.top && p.y < rect.bottom
}

/// Rectangle between two drag points in any direction, clamped to the frame.
fn normalize(a: POINT, b: POINT, frame_width: i32, frame_height: i32) -> RECT {
    RECT {
        left: a.x.min(b.x).clamp(0, frame_width),
        top: a.y.min(b.y).clamp(0, frame_height),
        right: a.x.max(b.x).clamp(0, frame_width),
        bottom: a.y.max(b.y).clamp(0, frame_height),
    }
}

/// Three buttons in a row at the top-right of a client area, sized `size` with `margin` and
/// `gap`, all shrunk by one factor when the client is too small to hold them.
fn button_layout(client_width: i32, client_height: i32, size: i32, margin: i32, gap: i32) -> [RECT; 3] {
    let strip_width = 3 * size + 2 * gap + 2 * margin;
    let strip_height = size + 2 * margin;
    let fit = (client_width as f32 / strip_width as f32).min(client_height as f32 / strip_height as f32).min(1.0);
    let [size, margin, gap] = [size, margin, gap].map(|length| (length as f32 * fit) as i32);
    let size = size.max(1);
    let button = |index: i32| {
        let right = client_width - margin - (2 - index) * (size + gap);
        RECT { left: right - size, top: margin, right, bottom: margin + size }
    };
    [button(0), button(1), button(2)]
}

/// Resizes `bounds` to the image's aspect ratio, keeping the edge opposite the dragged one fixed.
fn keep_aspect(edge: u32, bounds: RECT, image_width: i32, image_height: i32, min_size: i32) -> RECT {
    // Minimum applies to the long side: on the short side it would force thin snips wider.
    let min_width = min_size * image_width / image_width.max(image_height);
    let new_width = if edge == WMSZ_TOP || edge == WMSZ_BOTTOM {
        height(&bounds) * image_width / image_height
    } else {
        width(&bounds)
    }
    .max(min_width)
    .max(1);
    let new_height = (new_width * image_height / image_width).max(1);

    let mut result = bounds;
    if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
        result.left = result.right - new_width;
    } else {
        result.right = result.left + new_width;
    }
    if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
        result.top = result.bottom - new_height;
    } else {
        result.bottom = result.top + new_height;
    }
    result
}

// Without the standard library there is no f32::hypot or f32::round.
fn hypot(x: f32, y: f32) -> f32 {
    unsafe { _mm_cvtss_f32(_mm_sqrt_ss(_mm_set_ss(x * x + y * y))) }
}

/// Nearest whole number, for values that are never negative.
fn round(value: f32) -> u32 {
    (value + 0.5) as u32
}

/// Premultiplied BGRA pixel of a disc filling a `size` square: `fill` at `fill_alpha`,
/// a 1 px white rim, and a 1 px anti-aliased edge.
fn disc_pixel(x: i32, y: i32, size: i32, fill: COLORREF, fill_alpha: u8) -> u32 {
    let radius = size as f32 / 2.0;
    let distance = hypot(x as f32 + 0.5 - radius, y as f32 + 0.5 - radius);
    let inside = (radius - distance).clamp(0.0, 1.0);
    let rim = inside - (radius - 1.0 - distance).clamp(0.0, 1.0);
    let fill_coverage = fill_alpha as f32 / 255.0 * inside;
    let rim_coverage = RING_ALPHA * rim;
    let alpha = rim_coverage + fill_coverage * (1.0 - rim_coverage);
    let channel = |shift: u32| {
        let fill_channel = ((fill >> shift) & 0xFF) as f32;
        round(255.0 * rim_coverage + fill_channel * fill_coverage * (1.0 - rim_coverage))
    };
    // COLORREF is 0x00BBGGRR, the DIB pixel is 0xAARRGGBB.
    round(alpha * 255.0) << 24 | channel(0) << 16 | channel(8) << 8 | channel(16)
}

/// Premultiplied black pixel of a soft shadow around a `snip_width` x `snip_height` rounded
/// rectangle inset by `spread` in the shadow bitmap: full strength under it, fading to clear.
fn shadow_pixel(x: i32, y: i32, snip_width: i32, snip_height: i32, spread: i32, radius: i32) -> u32 {
    let half_width = snip_width as f32 / 2.0;
    let half_height = snip_height as f32 / 2.0;
    let radius = (radius as f32).min(half_width).min(half_height);
    // Signed distance to the rounded rectangle: negative inside, positive outside.
    let dx = (x as f32 + 0.5 - spread as f32 - half_width).abs() - (half_width - radius);
    let dy = (y as f32 + 0.5 - spread as f32 - half_height).abs() - (half_height - radius);
    let distance = hypot(dx.max(0.0), dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
    let fade = 1.0 - (distance / spread as f32).clamp(0.0, 1.0);
    round(SHADOW_ALPHA * fade * fade * 255.0) << 24
}

/// Copies top-down rows into `out` bottom-up, alpha forced opaque: a screen grab leaves
/// alpha at 0, which some paste targets read as fully transparent.
fn to_bottom_up_opaque(pixels: &[u32], width: usize, out: &mut [u32]) {
    for (out_row, row) in out.chunks_exact_mut(width).zip(pixels.chunks_exact(width).rev()) {
        for (out_pixel, pixel) in out_row.iter_mut().zip(row) {
            *out_pixel = pixel | 0xFF00_0000;
        }
    }
}

/// Resize zone for a point inside a borderless window; everything else drags the window.
fn hit_zone(p: POINT, window_width: i32, window_height: i32, border: i32) -> u32 {
    let left = p.x < border;
    let right = p.x >= window_width - border;
    let top = p.y < border;
    let bottom = p.y >= window_height - border;
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCAPTION,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    fn eq(a: RECT, b: RECT) -> bool {
        (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
    }

    #[test]
    fn normalize_any_direction_and_clamps() {
        let r = normalize(POINT { x: 50, y: 40 }, POINT { x: 10, y: -5 }, 100, 100);
        assert!(eq(r, rect(10, 0, 50, 40)));
        let r = normalize(POINT { x: 90, y: 90 }, POINT { x: 150, y: 120 }, 100, 100);
        assert!(eq(r, rect(90, 90, 100, 100)));
    }

    #[test]
    fn keep_aspect_follows_dragged_edge() {
        // 200x100 image, right edge dragged to 300 wide: height follows, top-left fixed.
        assert!(eq(keep_aspect(WMSZ_RIGHT, rect(0, 0, 300, 100), 200, 100, 24), rect(0, 0, 300, 150)));
        // Left edge: right side stays put.
        assert!(eq(keep_aspect(WMSZ_LEFT, rect(-100, 0, 200, 100), 200, 100, 24), rect(-100, 0, 200, 150)));
        // Top edge drives width, bottom stays put.
        assert!(eq(keep_aspect(WMSZ_TOP, rect(0, -50, 200, 100), 200, 100, 24), rect(0, -50, 300, 100)));
        // Top-left corner: bottom-right stays put.
        assert!(eq(keep_aspect(WMSZ_TOPLEFT, rect(-100, 0, 200, 100), 200, 100, 24), rect(-100, -50, 200, 100)));
        // Shrinking stops where the long side hits the minimum.
        assert!(eq(keep_aspect(WMSZ_RIGHT, rect(0, 0, 10, 5), 200, 100, 24), rect(0, 0, 24, 12)));
        assert!(eq(keep_aspect(WMSZ_BOTTOM, rect(0, 0, 50, 5), 100, 200, 24), rect(0, 0, 12, 24)));
        // A thin 400x20 line shrunk a little does not jump wider.
        assert!(eq(keep_aspect(WMSZ_RIGHT, rect(0, 0, 380, 20), 400, 20, 24), rect(0, 0, 380, 19)));
    }

    #[test]
    fn buttons_full_size_when_room_and_shrink_to_fit() {
        let [copy, pin, close] = button_layout(600, 400, 42, 12, 9);
        assert!(eq(close, rect(546, 12, 588, 54)));
        assert!(eq(pin, rect(495, 12, 537, 54)));
        assert!(eq(copy, rect(444, 12, 486, 54)));
        for (client_width, client_height) in [(120, 30), (10, 10), (4, 4), (300, 20)] {
            for button in button_layout(client_width, client_height, 42, 12, 9) {
                assert!(button.left >= 0 && button.top >= 0, "{client_width}x{client_height}");
                assert!(button.right <= client_width && button.bottom <= client_height, "{client_width}x{client_height}");
            }
        }
    }

    #[test]
    fn disc_is_opaque_inside_clear_outside_and_premultiplied() {
        let red: COLORREF = 0x0000_00FF;
        assert_eq!(disc_pixel(0, 0, 20, red, 255), 0); // corner is outside the circle
        assert_eq!(disc_pixel(10, 10, 20, red, 255), 0xFFFF_0000); // center: opaque red
        let half = disc_pixel(10, 10, 20, red, 128);
        assert_eq!(half >> 24, 128);
        assert_eq!((half >> 16) & 0xFF, 128); // red premultiplied by alpha
        let edge = disc_pixel(10, 0, 20, red, 255); // rim pixel: whitened, partly transparent
        assert!(edge >> 24 > 0 && edge & 0xFF > 0);
    }

    #[test]
    fn half_brightness_halves_each_channel_without_bleeding() {
        assert_eq!(half_brightness(0x00FF_FFFF), 0x007F_7F7F);
        assert_eq!(half_brightness(0x0080_4020), 0x0040_2010);
        assert_eq!(half_brightness(0x0001_0101), 0); // low bits never shift into the next channel
    }

    #[test]
    fn shadow_full_under_snip_fading_to_clear() {
        let full = (SHADOW_ALPHA * 255.0).round() as u32;
        let alpha = |x, y| shadow_pixel(x, y, 100, 60, 16, 8) >> 24;
        assert_eq!(alpha(66, 46), full); // center of the snip
        assert_eq!(alpha(0, 0), 0); // outer corner of the bitmap
        assert_eq!(alpha(66, 0), 0); // a full spread above the top edge
        let near_edge = alpha(66, 12); // 4 px above the top edge
        assert!(near_edge > 0 && near_edge < full);
        assert_eq!(shadow_pixel(66, 12, 100, 60, 16, 8) & 0x00FF_FFFF, 0); // black, premultiplied
        // place_shadow fills this inner area with the center value without computing it.
        for (x, y) in [(24, 24), (107, 24), (24, 67), (107, 67), (60, 40)] {
            assert_eq!(alpha(x, y), full, "({x}, {y})");
        }
    }

    #[test]
    fn hotkey_labels_and_rules() {
        assert_eq!(DEFAULT_HOTKEY, 0x0006_0053);
        let label = |hotkey| String::from_utf16(hotkey_label(hotkey).units()).unwrap();
        assert_eq!(label(DEFAULT_HOTKEY), "Ctrl+Shift+S");
        assert_eq!(label((MOD_WIN | MOD_ALT | MOD_CONTROL) << 16 | '7' as u32), "Ctrl+Alt+Win+7");
        assert_eq!(label(0x7B), "F12");
        assert!(!label(0x21).is_empty()); // Page Up: the name comes from Windows, in its own language
        let long = Text::new().push(&"x".repeat(500)); // too long: cut off, still null-terminated
        assert_eq!((long.length, long.buffer[TEXT_CAPACITY - 1]), (TEXT_CAPACITY - 1, 0));
        assert!(needs_modifier('S' as u32, MOD_SHIFT)); // Shift+S is just a capital S
        assert!(!needs_modifier('S' as u32, MOD_ALT));
        assert!(!needs_modifier(0x7B, 0)); // F12 alone is fine
        assert!(!needs_modifier(VK_SNAPSHOT as u32, 0));
        assert!(is_modifier_key(VK_LCONTROL as u32) && is_modifier_key(VK_RWIN as u32) && !is_modifier_key('S' as u32));
    }

    #[test]
    fn clipboard_rows_flipped_and_opaque() {
        let mut out = [0; 4];
        to_bottom_up_opaque(&[1, 2, 3, 4], 2, &mut out);
        assert_eq!(out, [0xFF00_0003, 0xFF00_0004, 0xFF00_0001, 0xFF00_0002]);
    }

    #[test]
    fn hit_zone_edges_corners_and_drag() {
        let at = |x, y| hit_zone(POINT { x, y }, 100, 80, 6);
        assert_eq!(at(0, 0), HTTOPLEFT);
        assert_eq!(at(99, 79), HTBOTTOMRIGHT);
        assert_eq!(at(0, 40), HTLEFT);
        assert_eq!(at(50, 79), HTBOTTOM);
        assert_eq!(at(50, 40), HTCAPTION);
    }
}
