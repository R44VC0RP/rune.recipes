//! System-wide quick-action hot keys.
//!
//! macOS registers each combination with Carbon's `RegisterEventHotKey`. That API sees only the
//! combinations this process registered, so it needs no Accessibility or Input Monitoring grant.
//! Every call that touches Carbon belongs to the Rune main thread. The interface supplies the
//! bindings and drains the quick-action ids this module queued; a trigger never starts a control
//! operation here.

#![allow(unsafe_code)]

#[cfg(target_os = "macos")]
mod macos {
    //! Carbon hot keys and the small queue that carries their ids to the interface.

    use std::collections::{HashMap, VecDeque};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::raw::c_int;
    use std::ptr;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    /// Identifies this app's registrations to the shared Carbon handler.
    const SIGNATURE: u32 = u32::from_be_bytes(*b"ARUN");
    const KEYBOARD_CLASS: u32 = u32::from_be_bytes(*b"keyb");
    const HOT_KEY_PRESSED: u32 = 5;
    const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    const HOT_KEY_ID_TYPE: u32 = u32::from_be_bytes(*b"hkid");
    /// Ask the OS to keep other processes off this combination.
    const EXCLUSIVE: u32 = 1;
    const NO_ERR: i32 = 0;
    const EVENT_NOT_HANDLED: i32 = -9874;
    const HOT_KEY_EXISTS: i32 = -9878;
    const PARAM_ERR: i32 = -50;
    /// Bound on ids waiting for the next drain; older triggers fall off first.
    const MAX_QUEUED: usize = 64;

    const CMD: u32 = 1 << 8;
    const SHIFT: u32 = 1 << 9;
    const OPTION: u32 = 1 << 11;
    const CONTROL: u32 = 1 << 12;

    /// Function keys do not type text, so they are usable without a command modifier.
    const FUNCTION_KEY_CODES: [u32; 20] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71,
        0x6A, 0x40, 0x4F, 0x50, 0x5A,
    ];

    type OSStatus = i32;
    type Ref = *mut c_void;

    // Carbon headers are wrapped in `#pragma pack(push, 2)`, so both structures are two-byte
    // aligned even though they contain only UInt32 fields.
    #[repr(C, packed(2))]
    #[derive(Clone, Copy)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    #[repr(C, packed(2))]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> Ref;
        fn InstallEventHandler(
            target: Ref,
            handler: Option<unsafe extern "C" fn(Ref, Ref, Ref) -> OSStatus>,
            // ItemCount, an unsigned long.
            num_types: usize,
            types: *const EventTypeSpec,
            user_data: Ref,
            out_ref: *mut Ref,
        ) -> OSStatus;
        fn RegisterEventHotKey(
            key_code: u32,
            modifiers: u32,
            hot_key_id: EventHotKeyId,
            target: Ref,
            options: u32,
            out_ref: *mut Ref,
        ) -> OSStatus;
        fn UnregisterEventHotKey(hot_key_ref: Ref) -> OSStatus;
        fn GetEventParameter(
            event: Ref,
            name: u32,
            desired_type: u32,
            actual_type: *mut u32,
            // ByteCount, an unsigned long.
            buffer_size: usize,
            actual_size: *mut usize,
            data: Ref,
        ) -> OSStatus;
    }

    // libSystem is linked by every Rust binary on macOS; `pthread_main_np` needs no framework.
    unsafe extern "C" {
        fn pthread_main_np() -> c_int;
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Chord {
        key_code: u32,
        modifiers: u32,
    }

    struct ParsedBinding {
        action: String,
        chord: Chord,
        accelerator: String,
    }

    struct Registration {
        chord: Chord,
        hotkey: Ref,
        route: u32,
        action: String,
    }

    struct Route {
        action: String,
        queue: Arc<Mutex<VecDeque<String>>>,
    }

    /// Hot keys and their routes. Guarded because the Carbon callback reads it through a static
    /// rather than a borrowed context pointer; the normal path is still the main thread only.
    static ROUTES: Mutex<Option<HashMap<u32, Route>>> = Mutex::new(None);
    static NEXT_ROUTE: AtomicU32 = AtomicU32::new(1);

    /// System-wide quick-action hot keys. Not `Send` or `Sync`: Carbon registrations and their
    /// handler belong to the thread that owns the application event loop.
    pub struct Shortcuts {
        registrations: Vec<Registration>,
        queue: Arc<Mutex<VecDeque<String>>>,
    }

    impl Shortcuts {
        /// Installs the process-wide Carbon handler. Registers no keys until `replace`.
        pub fn new() -> Result<Self, String> {
            if !on_main_thread() {
                return Err("global shortcuts must be created on the Rune main thread".into());
            }
            install_handler()?;
            Ok(Self {
                registrations: Vec::new(),
                queue: Arc::new(Mutex::new(VecDeque::new())),
            })
        }

        /// Replaces the registered set with `(quick_action_id, accelerator)` pairs.
        ///
        /// All accelerators are parsed and checked for duplicate combinations before anything
        /// changes. New combinations register before the previous set is disturbed; if one fails,
        /// the new ones are released and the old set stays registered. Unchanged combinations keep
        /// their Carbon registration and only take their new action id.
        pub fn replace(&mut self, bindings: &[(String, String)]) -> Result<(), String> {
            if !on_main_thread() {
                return Err("global shortcuts must be changed on the Rune main thread".into());
            }
            let mut desired = Vec::with_capacity(bindings.len());
            for (action, accelerator) in bindings {
                if action.trim().is_empty() {
                    return Err(format!(
                        "shortcut \"{}\" has no quick-action id",
                        accelerator.trim()
                    ));
                }
                let chord = parse_chord(accelerator)
                    .map_err(|error| format!("quick action \"{action}\": {error}"))?;
                desired.push(ParsedBinding {
                    action: action.clone(),
                    chord,
                    accelerator: accelerator.trim().to_owned(),
                });
            }
            for (index, binding) in desired.iter().enumerate() {
                for previous in &desired[..index] {
                    if previous.chord == binding.chord {
                        return Err(format!(
                            "shortcut \"{}\" is bound to both \"{}\" and \"{}\"",
                            binding.accelerator, previous.action, binding.action
                        ));
                    }
                }
            }
            self.apply(desired)
        }

        /// Takes every id queued since the previous drain, oldest first. The queue holds at most
        /// 64 ids; if the interface falls behind, the oldest trigger is discarded.
        pub fn drain(&self) -> Vec<String> {
            let mut queue = self
                .queue
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            queue.drain(..).collect()
        }

        fn apply(&mut self, desired: Vec<ParsedBinding>) -> Result<(), String> {
            // SAFETY: Callers are checked to be on the main thread; Carbon returns its own target.
            let target = unsafe { GetApplicationEventTarget() };
            if target.is_null() {
                return Err("macOS did not provide an application event target".into());
            }

            // Register additions first, while the old set still owns its chords. A conflict here
            // therefore leaves the previous bindings completely untouched.
            let mut added: Vec<Registration> = Vec::new();
            for binding in &desired {
                if self
                    .registrations
                    .iter()
                    .any(|registered| registered.chord == binding.chord)
                {
                    continue;
                }
                let route = next_route();
                let mut hotkey = ptr::null_mut();
                // SAFETY: On the main thread, with an owned target and out-pointer; the id is
                // unique in this process and the descriptor is Copy.
                let status = unsafe {
                    RegisterEventHotKey(
                        binding.chord.key_code,
                        binding.chord.modifiers,
                        EventHotKeyId {
                            signature: SIGNATURE,
                            id: route,
                        },
                        target,
                        EXCLUSIVE,
                        &mut hotkey,
                    )
                };
                if status != NO_ERR || hotkey.is_null() {
                    for registration in &added {
                        // SAFETY: Each reference came from a successful registration above and
                        // has not been released.
                        let _ = unsafe { UnregisterEventHotKey(registration.hotkey) };
                    }
                    return Err(register_error(&binding.accelerator, status));
                }
                added.push(Registration {
                    chord: binding.chord,
                    hotkey,
                    route,
                    action: binding.action.clone(),
                });
            }

            // No failure below changes which combinations are registered. Publish the new routes
            // before any event can be dispatched (the main thread is still inside this call).
            {
                let mut routes = ROUTES.lock().unwrap_or_else(|poison| poison.into_inner());
                let routes = routes.get_or_insert_with(HashMap::new);
                for registration in &added {
                    routes.insert(
                        registration.route,
                        Route {
                            action: registration.action.clone(),
                            queue: Arc::clone(&self.queue),
                        },
                    );
                }
                for registration in &mut self.registrations {
                    let Some(binding) = desired
                        .iter()
                        .find(|binding| binding.chord == registration.chord)
                    else {
                        continue;
                    };
                    if registration.action == binding.action
                        && routes.contains_key(&registration.route)
                    {
                        continue;
                    }
                    routes.insert(
                        registration.route,
                        Route {
                            action: binding.action.clone(),
                            queue: Arc::clone(&self.queue),
                        },
                    );
                    registration.action.clone_from(&binding.action);
                }
            }

            let mut kept = Vec::with_capacity(desired.len());
            let mut removed = Vec::new();
            for registration in self.registrations.drain(..) {
                if desired
                    .iter()
                    .any(|binding| binding.chord == registration.chord)
                {
                    kept.push(registration);
                } else {
                    removed.push(registration);
                }
            }

            // Retire the routes first so a stale Carbon event cannot queue an action that the new
            // binding set no longer contains.
            {
                let mut routes = ROUTES.lock().unwrap_or_else(|poison| poison.into_inner());
                if let Some(routes) = routes.as_mut() {
                    for registration in &removed {
                        routes.remove(&registration.route);
                    }
                }
            }
            for registration in &removed {
                // SAFETY: The reference came from `RegisterEventHotKey` and appears once in
                // `removed`. Its route is already gone, so even a failed release is inert.
                let _ = unsafe { UnregisterEventHotKey(registration.hotkey) };
            }

            kept.extend(added);
            self.registrations = kept;
            Ok(())
        }
    }

    impl Drop for Shortcuts {
        fn drop(&mut self) {
            let registrations = std::mem::take(&mut self.registrations);
            {
                let mut routes = ROUTES.lock().unwrap_or_else(|poison| poison.into_inner());
                if let Some(routes) = routes.as_mut() {
                    for registration in &registrations {
                        routes.remove(&registration.route);
                    }
                }
            }
            if on_main_thread() {
                for registration in registrations {
                    // SAFETY: This instance owns each registration and is releasing it once.
                    let _ = unsafe { UnregisterEventHotKey(registration.hotkey) };
                }
            }
            // Off the main thread Carbon must not be touched. The routes are already gone, so
            // any surviving registration is inert until the process exits. `Shortcuts` is !Send,
            // so safe code cannot normally reach this branch.
        }
    }

    fn on_main_thread() -> bool {
        // SAFETY: `pthread_main_np` has no preconditions and only inspects the calling thread.
        unsafe { pthread_main_np() != 0 }
    }

    fn next_route() -> u32 {
        NEXT_ROUTE.fetch_add(1, Ordering::Relaxed)
    }

    fn install_handler() -> Result<(), String> {
        static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
        INSTALLED
            .get_or_init(|| {
                if !on_main_thread() {
                    return Err("global shortcuts must be created on the Rune main thread".into());
                }
                // SAFETY: Carbon owns the application target; it is only borrowed for the call.
                let target = unsafe { GetApplicationEventTarget() };
                if target.is_null() {
                    return Err("macOS did not provide an application event target".into());
                }
                let spec = EventTypeSpec {
                    event_class: KEYBOARD_CLASS,
                    event_kind: HOT_KEY_PRESSED,
                };
                let mut handler = ptr::null_mut();
                // SAFETY: The handler and descriptor outlive the installed callback. The handler
                // reads only the process-wide route table and never dereferences `user_data`.
                let status = unsafe {
                    InstallEventHandler(
                        target,
                        Some(hot_key_pressed),
                        1,
                        &spec,
                        ptr::null_mut(),
                        &mut handler,
                    )
                };
                if status == NO_ERR && !handler.is_null() {
                    Ok(())
                } else {
                    Err(format!(
                        "could not install the macOS hot-key handler (Carbon error {status})"
                    ))
                }
            })
            .clone()
    }

    unsafe extern "C" fn hot_key_pressed(_call: Ref, event: Ref, _user_data: Ref) -> OSStatus {
        // Unwinding across a C callback is undefined; any panic becomes "not handled".
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: Carbon owns `event` for the duration of this callback.
            unsafe { dispatch(event) }
        }))
        .unwrap_or(EVENT_NOT_HANDLED)
    }

    unsafe fn dispatch(event: Ref) -> OSStatus {
        let mut hot_key = EventHotKeyId {
            signature: 0,
            id: 0,
        };
        // SAFETY: The event is live, the buffer has the packed structure's exact size, and the
        // requested parameter is the direct object Carbon documents for a hot-key press.
        let status = unsafe {
            GetEventParameter(
                event,
                DIRECT_OBJECT,
                HOT_KEY_ID_TYPE,
                ptr::null_mut(),
                size_of::<EventHotKeyId>(),
                ptr::null_mut(),
                (&mut hot_key as *mut EventHotKeyId).cast(),
            )
        };
        if status != NO_ERR {
            return EVENT_NOT_HANDLED;
        }
        // Copy out of the packed structure before using either field.
        let (signature, route) = (hot_key.signature, hot_key.id);
        if signature != SIGNATURE {
            return EVENT_NOT_HANDLED;
        }

        let payload = {
            let routes = ROUTES.lock().unwrap_or_else(|poison| poison.into_inner());
            routes
                .as_ref()
                .and_then(|routes| routes.get(&route))
                .map(|route| (route.action.clone(), Arc::clone(&route.queue)))
        };
        let Some((action, queue)) = payload else {
            return EVENT_NOT_HANDLED;
        };

        let mut queue = queue.lock().unwrap_or_else(|poison| poison.into_inner());
        if queue.len() >= MAX_QUEUED {
            queue.pop_front();
        }
        queue.push_back(action);
        NO_ERR
    }

    fn register_error(accelerator: &str, status: OSStatus) -> String {
        match status {
            HOT_KEY_EXISTS => format!("shortcut \"{accelerator}\" is already in use"),
            PARAM_ERR => {
                format!("macOS rejected shortcut \"{accelerator}\" (Carbon parameter error)")
            }
            other => {
                format!("could not register shortcut \"{accelerator}\" (Carbon error {other})")
            }
        }
    }

    fn modifier_bits(name: &str) -> Option<u32> {
        if let Some(bit) = modifier_bit(name) {
            return Some(bit);
        }
        let mut bits = 0;
        let mut glyphs = 0;
        for glyph in name.chars() {
            bits |= match glyph {
                '\u{2318}' => CMD,
                '\u{2303}' => CONTROL,
                '\u{2325}' => OPTION,
                '\u{21e7}' => SHIFT,
                _ => return None,
            };
            glyphs += 1;
        }
        (glyphs > 1).then_some(bits)
    }

    fn modifier_bit(name: &str) -> Option<u32> {
        Some(match name {
            "cmd" | "command" | "super" | "meta" | "\u{2318}" => CMD,
            "ctrl" | "control" | "\u{2303}" => CONTROL,
            "opt" | "option" | "alt" | "\u{2325}" => OPTION,
            "shift" | "\u{21e7}" => SHIFT,
            _ => return None,
        })
    }

    fn parse_chord(accelerator: &str) -> Result<Chord, String> {
        let text = accelerator.trim();
        if text.is_empty() {
            return Err("shortcut is empty".into());
        }
        let mut modifiers = 0u32;
        let mut key = None;
        for raw in text.split('+') {
            let token = raw.trim();
            if token.is_empty() {
                return Err(format!(
                    "shortcut \"{text}\" has an empty component; write a shifted symbol as Shift plus its key"
                ));
            }
            let normalized: String = token
                .chars()
                .filter(|character| !character.is_whitespace() && *character != '_')
                .collect::<String>()
                .to_lowercase();
            if let Some(bits) = modifier_bits(&normalized) {
                if modifiers & bits != 0 {
                    return Err(format!("shortcut \"{text}\" repeats a modifier"));
                }
                modifiers |= bits;
                continue;
            }
            if key.is_some() {
                return Err(format!("shortcut \"{text}\" names more than one key"));
            }
            if matches!(normalized.as_str(), "printscreen" | "print" | "prtsc") {
                return Err(format!(
                    "shortcut \"{text}\" uses Print Screen, which has no Carbon key code on macOS"
                ));
            }
            if matches!(normalized.as_str(), "f21" | "f22" | "f23" | "f24") {
                return Err(format!(
                    "shortcut \"{text}\" uses a function key above F20, which Carbon cannot register"
                ));
            }
            key = Some(
                key_mapping(&normalized)
                    .ok_or_else(|| format!("unknown shortcut key \"{token}\" in \"{text}\""))?,
            );
        }
        let (key_code, implicit) = key.ok_or_else(|| format!("shortcut \"{text}\" has no key"))?;
        modifiers |= implicit;
        if modifiers & (CMD | CONTROL | OPTION) == 0 && !FUNCTION_KEY_CODES.contains(&key_code) {
            return Err(format!(
                "shortcut \"{text}\" needs Command, Control, or Option; a bare or Shift-only key would take that key from typing"
            ));
        }
        Ok(Chord {
            key_code,
            modifiers,
        })
    }

    /// Carbon virtual key codes are physical US ANSI positions. The second value adds a modifier
    /// the name implies, such as the Shift needed to type `+`.
    fn key_mapping(name: &str) -> Option<(u32, u32)> {
        Some(match name {
            "a" => (0x00, 0),
            "s" => (0x01, 0),
            "d" => (0x02, 0),
            "f" => (0x03, 0),
            "h" => (0x04, 0),
            "g" => (0x05, 0),
            "z" => (0x06, 0),
            "x" => (0x07, 0),
            "c" => (0x08, 0),
            "v" => (0x09, 0),
            "b" => (0x0B, 0),
            "q" => (0x0C, 0),
            "w" => (0x0D, 0),
            "e" => (0x0E, 0),
            "r" => (0x0F, 0),
            "y" => (0x10, 0),
            "t" => (0x11, 0),
            "1" => (0x12, 0),
            "2" => (0x13, 0),
            "3" => (0x14, 0),
            "4" => (0x15, 0),
            "6" => (0x16, 0),
            "5" => (0x17, 0),
            "9" => (0x19, 0),
            "7" => (0x1A, 0),
            "8" => (0x1C, 0),
            "0" => (0x1D, 0),
            "o" => (0x1F, 0),
            "u" => (0x20, 0),
            "i" => (0x22, 0),
            "p" => (0x23, 0),
            "l" => (0x25, 0),
            "j" => (0x26, 0),
            "k" => (0x28, 0),
            "n" => (0x2D, 0),
            "m" => (0x2E, 0),

            "minus" | "-" | "hyphen" => (0x1B, 0),
            "equal" | "=" => (0x18, 0),
            "leftbracket" | "[" | "bracketleft" => (0x21, 0),
            "rightbracket" | "]" | "bracketright" => (0x1E, 0),
            "backslash" | "\\" => (0x2A, 0),
            "semicolon" | ";" => (0x29, 0),
            "quote" | "'" | "apostrophe" => (0x27, 0),
            "comma" | "," => (0x2B, 0),
            "period" | "." => (0x2F, 0),
            "slash" | "/" => (0x2C, 0),
            "backquote" | "`" | "grave" => (0x32, 0),

            "plus" => (0x18, SHIFT),
            "underscore" => (0x1B, SHIFT),
            "colon" => (0x29, SHIFT),
            "question" => (0x2C, SHIFT),
            "exclam" | "exclamation" => (0x12, SHIFT),
            "at" => (0x13, SHIFT),
            "hash" | "numbersign" => (0x14, SHIFT),
            "dollar" => (0x15, SHIFT),
            "percent" => (0x17, SHIFT),
            "caret" => (0x16, SHIFT),
            "ampersand" => (0x1A, SHIFT),
            "asterisk" => (0x1C, SHIFT),
            "parenleft" | "leftparen" => (0x19, SHIFT),
            "parenright" | "rightparen" => (0x1D, SHIFT),
            "tilde" => (0x32, SHIFT),
            "doublequote" => (0x27, SHIFT),
            "braceleft" | "leftbrace" => (0x21, SHIFT),
            "braceright" | "rightbrace" => (0x1E, SHIFT),
            "pipe" | "bar" => (0x2A, SHIFT),
            "less" => (0x2B, SHIFT),
            "greater" => (0x2F, SHIFT),

            "space" | "spacebar" | "␣" => (0x31, 0),
            "tab" | "⇥" => (0x30, 0),
            "return" | "enter" | "↩" => (0x24, 0),
            "escape" | "esc" | "⎋" => (0x35, 0),
            "backspace" | "delete" | "⌫" => (0x33, 0),
            "forwarddelete" | "fndelete" | "⌦" => (0x75, 0),
            "home" | "↖" => (0x73, 0),
            "end" | "↘" => (0x77, 0),
            "pageup" | "pgup" | "⇞" => (0x74, 0),
            "pagedown" | "pgdn" | "⇟" => (0x79, 0),
            "left" | "arrowleft" | "←" => (0x7B, 0),
            "right" | "arrowright" | "→" => (0x7C, 0),
            "down" | "arrowdown" | "↓" => (0x7D, 0),
            "up" | "arrowup" | "↑" => (0x7E, 0),
            "help" | "insert" => (0x72, 0),
            "clear" => (0x47, 0),

            "f1" => (0x7A, 0),
            "f2" => (0x78, 0),
            "f3" => (0x63, 0),
            "f4" => (0x76, 0),
            "f5" => (0x60, 0),
            "f6" => (0x61, 0),
            "f7" => (0x62, 0),
            "f8" => (0x64, 0),
            "f9" => (0x65, 0),
            "f10" => (0x6D, 0),
            "f11" => (0x67, 0),
            "f12" => (0x6F, 0),
            "f13" => (0x69, 0),
            "f14" => (0x6B, 0),
            "f15" => (0x71, 0),
            "f16" => (0x6A, 0),
            "f17" => (0x40, 0),
            "f18" => (0x4F, 0),
            "f19" => (0x50, 0),
            "f20" => (0x5A, 0),

            _ => return None,
        })
    }
}

#[cfg(target_os = "macos")]
pub use macos::Shortcuts;

/// System-wide quick-action hot keys. Only the macOS backend is implemented, so every
/// construction fails explicitly rather than pretending a registration is global.
#[cfg(not(target_os = "macos"))]
pub struct Shortcuts;

#[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
const UNAVAILABLE: &str = "global shortcuts are unavailable: only the macOS backend is implemented";
#[cfg(target_arch = "wasm32")]
const UNAVAILABLE: &str = "a web page can't register system-wide shortcuts; the Mac app does";

#[cfg(not(target_os = "macos"))]
impl Shortcuts {
    pub fn new() -> Result<Self, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn replace(&mut self, _bindings: &[(String, String)]) -> Result<(), String> {
        Err(UNAVAILABLE.into())
    }

    pub fn drain(&self) -> Vec<String> {
        Vec::new()
    }
}
