//! UI Automation client on a dedicated MTA thread.
//!
//! - One cross-process call reads a window's whole control-view subtree
//!   (a cache request); a breadth-first walk with a node and time budget is
//!   the fallback when that call is too slow (huge web pages).
//! - Elements are kept in a store keyed by runtime id, so the same element
//!   keeps its handle (and the agent its ref) between observations.
//! - Calls run with timeouts; a worker stuck in a hung app is abandoned and
//!   replaced (its handles then report "stale").
//! - Pattern actions run on short-lived threads: Invoke on a button that
//!   opens a modal dialog does not return until the dialog closes.
//! - Password fields: their value is never requested, and `read` refuses them.

use crate::toplevel;
use crate::util::{rect_of, to_hwnd, to_point, win_error};
use diving_core::error::{ErrorCode, ToolError, ToolResult};
use diving_core::geometry::{Point, Rect};
use diving_core::platform::{ElementAction, TreeRequest, WindowId};
use diving_core::tree::{ElementHandle, ElementNode, ElementState, Patterns, Role, Toggle};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_NOINTERFACE, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I2, VT_I4, VT_INT, VT_R4, VT_R8, VariantClear,
};
use windows::Win32::UI::Accessibility::*;
use windows::core::{BSTR, Interface};

/// Elements remembered (the engine keeps up to 20 000 refs).
const STORE_CAP: usize = 30_000;
/// Values fetched per tree read, and characters kept of each.
const VALUE_BUDGET: usize = 150;
const VALUE_CHARS: usize = 500;
/// Time allowed for the breadth-first fallback walk.
const WALK_BUDGET: Duration = Duration::from_secs(4);

const TREE_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_secs(8);
/// How long an action may run before it is assumed to be blocked on a
/// modal dialog it opened (it then keeps running in the background).
const ACTION_WAIT: Duration = Duration::from_secs(4);

const PROPS: &[UIA_PROPERTY_ID] = &[
    UIA_RuntimeIdPropertyId,
    UIA_NamePropertyId,
    UIA_ControlTypePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsKeyboardFocusablePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_ProcessIdPropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsScrollPatternAvailablePropertyId,
    UIA_IsScrollItemPatternAvailablePropertyId,
    UIA_IsRangeValuePatternAvailablePropertyId,
    UIA_IsTextPatternAvailablePropertyId,
    UIA_IsWindowPatternAvailablePropertyId,
    UIA_IsTransformPatternAvailablePropertyId,
    UIA_IsSelectionPatternAvailablePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_RangeValueValuePropertyId,
    UIA_LegacyIAccessibleDefaultActionPropertyId,
];

// ---------------------------------------------------------------- VARIANT

/// An owned VARIANT, cleared on drop.
struct Var(VARIANT);

impl Drop for Var {
    fn drop(&mut self) {
        // SAFETY: the VARIANT is owned and cleared once.
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

impl Var {
    fn vt(&self) -> u16 {
        // SAFETY: every VARIANT starts with its type tag.
        unsafe { self.0.Anonymous.Anonymous.vt.0 }
    }

    fn as_bool(&self) -> Option<bool> {
        // SAFETY: the union field read matches the type tag.
        (self.vt() == VT_BOOL.0)
            .then(|| unsafe { self.0.Anonymous.Anonymous.Anonymous.boolVal.0 != 0 })
    }

    fn as_i32(&self) -> Option<i32> {
        let vt = self.vt();
        // SAFETY: each union field read matches the type tag.
        unsafe {
            if vt == VT_I4.0 || vt == VT_INT.0 {
                Some(self.0.Anonymous.Anonymous.Anonymous.lVal)
            } else if vt == VT_I2.0 {
                Some(i32::from(self.0.Anonymous.Anonymous.Anonymous.iVal))
            } else {
                None
            }
        }
    }

    fn as_f64(&self) -> Option<f64> {
        let vt = self.vt();
        // SAFETY: each union field read matches the type tag.
        unsafe {
            if vt == VT_R8.0 {
                Some(self.0.Anonymous.Anonymous.Anonymous.dblVal)
            } else if vt == VT_R4.0 {
                Some(f64::from(self.0.Anonymous.Anonymous.Anonymous.fltVal))
            } else {
                self.as_i32().map(f64::from)
            }
        }
    }

    fn as_string(&self) -> Option<String> {
        if self.vt() != VT_BSTR.0 {
            return None;
        }
        // SAFETY: the type tag says the union holds a BSTR, owned by the VARIANT.
        let b: &BSTR = unsafe { &self.0.Anonymous.Anonymous.Anonymous.bstrVal };
        Some(String::from_utf16_lossy(b))
    }

    fn as_i32_array(&self) -> Option<Vec<i32>> {
        if self.vt() != (VT_ARRAY.0 | VT_I4.0) {
            return None;
        }
        // SAFETY: the type tag says the union holds a SAFEARRAY of i32; it is
        // read between Access and Unaccess and copied out.
        unsafe {
            let psa = self.0.Anonymous.Anonymous.Anonymous.parray;
            if psa.is_null() {
                return None;
            }
            let lo = SafeArrayGetLBound(psa, 1).ok()?;
            let hi = SafeArrayGetUBound(psa, 1).ok()?;
            let n = (hi - lo + 1).max(0) as usize;
            let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
            SafeArrayAccessData(psa, &mut data).ok()?;
            let out = if data.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(data as *const i32, n).to_vec()
            };
            let _ = SafeArrayUnaccessData(psa);
            Some(out)
        }
    }
}

fn bool_variant(b: bool) -> VARIANT {
    let mut v = VARIANT::default();
    // SAFETY: writes the type tag and the matching union field of a zeroed VARIANT.
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = if b { VARIANT_TRUE } else { VARIANT_FALSE };
    }
    v
}

// ------------------------------------------------------------------ store

struct Stored {
    el: IUIAutomationElement,
    window: WindowId,
    key: String,
}

/// Element handles: the worker generation in the top bits, a counter below.
struct Store {
    generation: u64,
    next: u64,
    map: HashMap<ElementHandle, Stored>,
    by_key: HashMap<String, ElementHandle>,
    order: VecDeque<ElementHandle>,
}

impl Store {
    fn new(generation: u64) -> Store {
        Store {
            generation,
            next: 1,
            map: HashMap::new(),
            by_key: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, el: IUIAutomationElement, key: String, window: WindowId) -> ElementHandle {
        if !key.is_empty()
            && let Some(&h) = self.by_key.get(&key)
            && let Some(s) = self.map.get_mut(&h)
        {
            s.el = el;
            s.window = window;
            return h;
        }
        let h = (self.generation << 40) | self.next;
        self.next += 1;
        while self.map.len() >= STORE_CAP {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(s) = self.map.remove(&old) {
                self.by_key.remove(&s.key);
            }
        }
        if !key.is_empty() {
            self.by_key.insert(key.clone(), h);
        }
        self.map.insert(h, Stored { el, window, key });
        self.order.push_back(h);
        h
    }

    fn get(&self, h: ElementHandle) -> ToolResult<&Stored> {
        if h >> 40 != self.generation {
            return Err(ToolError::new(
                ErrorCode::StaleRef,
                "UI Automation was restarted after an app stopped answering, so earlier refs are gone.",
            )
            .with_recovery("Observe again to get fresh refs."));
        }
        self.map.get(&h).ok_or_else(|| {
            ToolError::new(ErrorCode::StaleRef, "That element is no longer remembered.")
                .with_recovery("Observe again to get fresh refs.")
        })
    }
}

// -------------------------------------------------------------- the worker

struct Ctx {
    automation: IUIAutomation,
    control_view: IUIAutomationCondition,
    /// Whole control-view subtree, all properties.
    tree_req: IUIAutomationCacheRequest,
    /// One element, all properties.
    elem_req: IUIAutomationCacheRequest,
    /// Rectangle and visibility only (password fields).
    rect_req: IUIAutomationCacheRequest,
    store: Store,
}

fn request(
    a: &IUIAutomation,
    scope: TreeScope,
    filter: &IUIAutomationCondition,
    props: &[UIA_PROPERTY_ID],
) -> windows::core::Result<IUIAutomationCacheRequest> {
    // SAFETY: COM calls on a live automation object.
    unsafe {
        let r = a.CreateCacheRequest()?;
        for p in props {
            r.AddProperty(*p)?;
        }
        r.SetTreeScope(scope)?;
        r.SetTreeFilter(filter)?;
        Ok(r)
    }
}

impl Ctx {
    fn new(generation: u64) -> windows::core::Result<Ctx> {
        // SAFETY: COM was initialised (MTA) on this thread by the caller.
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                    .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))?;
            if let Ok(a2) = automation.cast::<IUIAutomation2>() {
                // Give up on an unresponsive app quickly instead of after 20 s.
                let _ = a2.SetConnectionTimeout(2000);
                let _ = a2.SetTransactionTimeout(4000);
            }
            let control_view = automation.ControlViewCondition()?;
            let all = automation.CreateTrueCondition()?;
            Ok(Ctx {
                tree_req: request(&automation, TreeScope_Subtree, &control_view, PROPS)?,
                elem_req: request(&automation, TreeScope_Element, &all, PROPS)?,
                rect_req: request(
                    &automation,
                    TreeScope_Element,
                    &all,
                    &[UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId],
                )?,
                automation,
                control_view,
                store: Store::new(generation),
            })
        }
    }
}

type Job = Box<dyn FnOnce(&mut Ctx) + Send>;

struct Slot {
    tx: Option<mpsc::Sender<Job>>,
    generation: u64,
}

pub struct Uia {
    slot: Mutex<Slot>,
    /// Worker threads alive, the current one and those left stuck in
    /// apps that do not answer.
    live: Arc<AtomicUsize>,
}

/// Most worker threads at a time. An app that never answers could
/// otherwise strand one more thread with each call.
const MAX_WORKERS: usize = 4;

/// Counts a worker thread for as long as it runs.
struct Alive(Arc<AtomicUsize>);

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn worker(
    rx: mpsc::Receiver<Job>,
    generation: u64,
    ready: mpsc::Sender<Result<(), String>>,
    _alive: Alive,
) {
    // SAFETY: this thread joins the MTA for its whole life and leaves it
    // after every COM object it made is dropped.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    match Ctx::new(generation) {
        Ok(mut ctx) => {
            let _ = ready.send(Ok(()));
            while let Ok(job) = rx.recv() {
                job(&mut ctx);
            }
        }
        Err(e) => {
            let _ = ready.send(Err(format!("UI Automation is not available: {e}")));
        }
    }
    // SAFETY: matches CoInitializeEx above.
    unsafe { CoUninitialize() };
}

/// An element moved to a short-lived thread. Both threads are in the
/// process's multithreaded apartment, where COM objects may be used from
/// any thread.
struct SendEl(IUIAutomationElement);
// SAFETY: see above; UI Automation element objects are free-threaded in the MTA.
unsafe impl Send for SendEl {}

impl Uia {
    pub fn new() -> Uia {
        Uia {
            slot: Mutex::new(Slot {
                tx: None,
                generation: 0,
            }),
            live: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn sender(&self) -> ToolResult<(mpsc::Sender<Job>, u64)> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = &slot.tx {
            return Ok((tx.clone(), slot.generation));
        }
        if self.live.load(Ordering::SeqCst) >= MAX_WORKERS {
            return Err(ToolError::new(
                ErrorCode::Timeout,
                "UI Automation is still waiting for apps that did not answer.",
            )
            .with_recovery(
                "Wait for the busy app to recover (or close it), then observe again; screenshots and OCR (read with ocr=true) still work.",
            ));
        }
        slot.generation += 1;
        let generation = slot.generation;
        let (tx, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::channel();
        self.live.fetch_add(1, Ordering::SeqCst);
        let alive = Alive(self.live.clone());
        std::thread::Builder::new()
            .name(format!("diving-uia-{generation}"))
            .stack_size(8 << 20)
            .spawn(move || worker(rx, generation, ready_tx, alive))
            // A thread that did not start drops `alive` with the closure.
            .map_err(|e| ToolError::platform(format!("Could not start UI Automation: {e}")))?;
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {
                slot.tx = Some(tx.clone());
                Ok((tx, generation))
            }
            Ok(Err(e)) => Err(ToolError::new(ErrorCode::Unsupported, e)),
            Err(_) => Err(ToolError::new(
                ErrorCode::Timeout,
                "UI Automation did not start in time.",
            )),
        }
    }

    fn abandon(&self, generation: u64) {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.generation == generation {
            slot.tx = None;
        }
    }

    fn run<R: Send + 'static>(
        &self,
        timeout: Duration,
        f: impl FnOnce(&mut Ctx) -> ToolResult<R> + Send + 'static,
    ) -> ToolResult<R> {
        let (reply, answer) = mpsc::channel();
        let job: Job = Box::new(move |ctx| {
            let _ = reply.send(f(ctx));
        });
        let (tx, generation) = self.sender()?;
        if tx.send(job).is_err() {
            self.abandon(generation);
            return Err(ToolError::platform("UI Automation stopped unexpectedly.")
                .with_recovery("Try again."));
        }
        match answer.recv_timeout(timeout) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // The worker is stuck in a hung app; leave it to finish on its
                // own and use a fresh one from now on.
                self.abandon(generation);
                Err(ToolError::new(
                    ErrorCode::Timeout,
                    "The app did not answer UI Automation in time.",
                )
                .with_recovery(
                    "It may be busy or hung. Wait and observe again; screenshots and OCR (read with ocr=true) still work.",
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.abandon(generation);
                Err(
                    ToolError::platform("UI Automation failed while reading the app.")
                        .with_recovery("Try again."),
                )
            }
        }
    }

    pub fn tree(&self, req: &TreeRequest) -> ToolResult<ElementNode> {
        let req = req.clone();
        self.run(TREE_TIMEOUT, move |ctx| read_tree(ctx, &req))
    }

    pub fn refresh(&self, handle: ElementHandle) -> ToolResult<ElementNode> {
        self.run(CALL_TIMEOUT, move |ctx| {
            let (el, window) = {
                let s = ctx.store.get(handle)?;
                (s.el.clone(), s.window)
            };
            // SAFETY: COM call on a live element.
            let fresh = unsafe { el.BuildUpdatedCache(&ctx.elem_req) }
                .map_err(|e| element_error(&e, "Reading the element"))?;
            let mut budget = VALUE_BUDGET;
            Ok(convert(ctx, &fresh, window, false, &mut budget))
        })
    }

    pub fn at(&self, p: Point) -> ToolResult<Option<ElementNode>> {
        let window = toplevel::at(p).unwrap_or_default();
        self.run(CALL_TIMEOUT, move |ctx| {
            // SAFETY: COM call with a valid cache request.
            match unsafe {
                ctx.automation
                    .ElementFromPointBuildCache(to_point(p), &ctx.elem_req)
            } {
                Ok(el) => {
                    let mut budget = VALUE_BUDGET;
                    Ok(Some(convert(ctx, &el, window, false, &mut budget)))
                }
                Err(_) => Ok(None),
            }
        })
    }

    pub fn focused(&self) -> ToolResult<Option<ElementNode>> {
        let window = crate::util::window_id(toplevel::foreground());
        self.run(CALL_TIMEOUT, move |ctx| {
            // SAFETY: COM call with a valid cache request.
            match unsafe { ctx.automation.GetFocusedElementBuildCache(&ctx.elem_req) } {
                Ok(el) => {
                    let mut budget = VALUE_BUDGET;
                    Ok(Some(convert(ctx, &el, window, false, &mut budget)))
                }
                Err(_) => Ok(None),
            }
        })
    }

    pub fn text(&self, handle: ElementHandle, max_chars: usize) -> ToolResult<String> {
        self.run(CALL_TIMEOUT, move |ctx| {
            let el = ctx.store.get(handle)?.el.clone();
            element_text(&el, max_chars)
        })
    }

    pub fn password_fields(&self, window: WindowId) -> ToolResult<Vec<Rect>> {
        self.run(CALL_TIMEOUT, move |ctx| {
            // SAFETY: COM calls on live objects; VARIANT built and owned here.
            unsafe {
                let root = ctx
                    .automation
                    .ElementFromHandle(to_hwnd(window))
                    .map_err(|e| element_error(&e, "Reading the window"))?;
                let v = Var(bool_variant(true));
                let cond = ctx
                    .automation
                    .CreatePropertyCondition(UIA_IsPasswordPropertyId, &v.0)
                    .map_err(|e| win_error("Building a search", &e))?;
                let found = root
                    .FindAllBuildCache(TreeScope_Descendants, &cond, &ctx.rect_req)
                    .map_err(|e| element_error(&e, "Looking for password fields"))?;
                let n = found.Length().unwrap_or(0);
                let mut out = Vec::new();
                for i in 0..n {
                    let Ok(el) = found.GetElement(i) else {
                        continue;
                    };
                    let offscreen = cached(&el, UIA_IsOffscreenPropertyId)
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if offscreen {
                        continue;
                    }
                    if let Ok(r) = el.CachedBoundingRectangle() {
                        let r = rect_of(&r);
                        if !r.is_empty() {
                            out.push(r);
                        }
                    }
                }
                Ok(out)
            }
        })
    }

    pub fn act(&self, handle: ElementHandle, action: &ElementAction) -> ToolResult<()> {
        let el = self.run(CALL_TIMEOUT, move |ctx| {
            Ok(SendEl(ctx.store.get(handle)?.el.clone()))
        })?;
        let action = action.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("diving-uia-action".into())
            .spawn(move || {
                let el = el;
                let _ = tx.send(perform(&el.0, &action));
            })
            .map_err(|e| ToolError::platform(format!("Could not start the action: {e}")))?;
        match rx.recv_timeout(ACTION_WAIT) {
            Ok(r) => r,
            // Still running: the app is handling it (typically it opened a
            // modal dialog, which Invoke waits for). Report it as done.
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(ToolError::platform(
                "The element action failed unexpectedly.",
            )),
        }
    }
}

impl Default for Uia {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------- conversion

fn cached(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<Var> {
    // SAFETY: reads a cached property; the VARIANT is owned by the wrapper.
    unsafe { el.GetCachedPropertyValue(id) }.ok().map(Var)
}

fn cached_bool(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
    cached(el, id).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn cached_opt_bool(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<bool> {
    cached(el, id).and_then(|v| v.as_bool())
}

fn cached_string(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> String {
    cached(el, id)
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

fn truncate(mut s: String, max: usize) -> String {
    if let Some((i, _)) = s.char_indices().nth(max) {
        s.truncate(i);
        s.push('…');
    }
    s
}

/// The current value of a value-pattern element, bounded in size. Never
/// called for password fields.
fn fetch_value(el: &IUIAutomationElement, has_text: bool) -> Option<String> {
    // SAFETY: COM calls on a live element; owned results.
    unsafe {
        if has_text
            && let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            && let Ok(range) = tp.DocumentRange()
            && let Ok(text) = range.GetText(VALUE_CHARS as i32 + 1)
        {
            return Some(truncate(String::from_utf16_lossy(&text), VALUE_CHARS));
        }
        let v = Var(el.GetCurrentPropertyValue(UIA_ValueValuePropertyId).ok()?);
        v.as_string().map(|s| truncate(s, VALUE_CHARS))
    }
}

/// Convert a cached element (no children) and remember it.
fn convert(
    ctx: &mut Ctx,
    el: &IUIAutomationElement,
    window: WindowId,
    in_password: bool,
    value_budget: &mut usize,
) -> ElementNode {
    let control_type = cached(el, UIA_ControlTypePropertyId)
        .and_then(|v| v.as_i32())
        .unwrap_or(0);
    let role = Role::from_control_type(control_type);
    let pid = cached(el, UIA_ProcessIdPropertyId)
        .and_then(|v| v.as_i32())
        .unwrap_or(0) as u32;
    let runtime_id = cached(el, UIA_RuntimeIdPropertyId)
        .and_then(|v| v.as_i32_array())
        .unwrap_or_default();
    let key = if runtime_id.is_empty() {
        String::new()
    } else {
        let ids: Vec<String> = runtime_id.iter().map(i32::to_string).collect();
        format!("{pid}.{control_type}.{}", ids.join("."))
    };
    // SAFETY: reads a cached property.
    let rect = unsafe { el.CachedBoundingRectangle() }
        .map(|r| rect_of(&r))
        .unwrap_or_default();

    let mut patterns = Patterns::default();
    for (id, p) in [
        (UIA_IsInvokePatternAvailablePropertyId, Patterns::INVOKE),
        (UIA_IsTogglePatternAvailablePropertyId, Patterns::TOGGLE),
        (UIA_IsValuePatternAvailablePropertyId, Patterns::VALUE),
        (
            UIA_IsSelectionItemPatternAvailablePropertyId,
            Patterns::SELECTION_ITEM,
        ),
        (
            UIA_IsExpandCollapsePatternAvailablePropertyId,
            Patterns::EXPAND_COLLAPSE,
        ),
        (UIA_IsScrollPatternAvailablePropertyId, Patterns::SCROLL),
        (
            UIA_IsScrollItemPatternAvailablePropertyId,
            Patterns::SCROLL_ITEM,
        ),
        (
            UIA_IsRangeValuePatternAvailablePropertyId,
            Patterns::RANGE_VALUE,
        ),
        (UIA_IsTextPatternAvailablePropertyId, Patterns::TEXT),
        (UIA_IsWindowPatternAvailablePropertyId, Patterns::WINDOW),
        (
            UIA_IsTransformPatternAvailablePropertyId,
            Patterns::TRANSFORM,
        ),
        (
            UIA_IsSelectionPatternAvailablePropertyId,
            Patterns::SELECTION,
        ),
    ] {
        if cached_bool(el, id) {
            patterns = patterns.with(p);
        }
    }
    if !cached_string(el, UIA_LegacyIAccessibleDefaultActionPropertyId)
        .trim()
        .is_empty()
    {
        patterns = patterns.with(Patterns::LEGACY_DEFAULT_ACTION);
    }

    let password = in_password || cached_bool(el, UIA_IsPasswordPropertyId);
    let toggle = if patterns.has(Patterns::TOGGLE) {
        match cached(el, UIA_ToggleToggleStatePropertyId).and_then(|v| v.as_i32()) {
            Some(0) => Some(Toggle::Off),
            Some(1) => Some(Toggle::On),
            Some(2) => Some(Toggle::Indeterminate),
            _ => None,
        }
    } else {
        None
    };
    let expanded = if patterns.has(Patterns::EXPAND_COLLAPSE) {
        match cached(el, UIA_ExpandCollapseExpandCollapseStatePropertyId).and_then(|v| v.as_i32()) {
            Some(0) => Some(false),
            Some(1) | Some(2) => Some(true),
            _ => None,
        }
    } else {
        None
    };
    let state = ElementState {
        enabled: cached_bool(el, UIA_IsEnabledPropertyId),
        focused: cached_bool(el, UIA_HasKeyboardFocusPropertyId),
        focusable: cached_bool(el, UIA_IsKeyboardFocusablePropertyId),
        offscreen: cached_bool(el, UIA_IsOffscreenPropertyId),
        password,
        read_only: if patterns.has(Patterns::VALUE) {
            cached_opt_bool(el, UIA_ValueIsReadOnlyPropertyId)
        } else {
            None
        },
        toggle,
        expanded,
        selected: if patterns.has(Patterns::SELECTION_ITEM) {
            cached_opt_bool(el, UIA_SelectionItemIsSelectedPropertyId)
        } else {
            None
        },
    };

    let mut value = None;
    if !password {
        if patterns.has(Patterns::VALUE) && role != Role::Document && *value_budget > 0 {
            *value_budget -= 1;
            value = fetch_value(el, patterns.has(Patterns::TEXT));
        } else if patterns.has(Patterns::RANGE_VALUE) {
            value = cached(el, UIA_RangeValueValuePropertyId)
                .and_then(|v| v.as_f64())
                .map(|f| {
                    if f.fract() == 0.0 && f.abs() < 1e15 {
                        format!("{}", f as i64)
                    } else {
                        format!("{f:.2}")
                    }
                });
        }
    }

    let handle = ctx.store.insert(el.clone(), key.clone(), window);
    ElementNode {
        handle,
        key,
        role,
        name: cached_string(el, UIA_NamePropertyId),
        value,
        automation_id: cached_string(el, UIA_AutomationIdPropertyId),
        class_name: cached_string(el, UIA_ClassNamePropertyId),
        rect,
        state,
        patterns,
        pid,
        window,
        children: Vec::new(),
    }
}

fn element_array(
    arr: windows::core::Result<IUIAutomationElementArray>,
) -> Vec<IUIAutomationElement> {
    let Ok(arr) = arr else { return Vec::new() };
    // SAFETY: COM calls on a live array.
    unsafe {
        let n = arr.Length().unwrap_or(0);
        (0..n).filter_map(|i| arr.GetElement(i).ok()).collect()
    }
}

/// Breadth-first conversion with a node, depth and time budget, so a huge
/// tree yields its upper levels (toolbars, panes) rather than one deep
/// branch. `cached_children` reads children from the subtree cache;
/// otherwise each element's children are fetched live.
fn walk(
    ctx: &mut Ctx,
    root: IUIAutomationElement,
    window: WindowId,
    max_nodes: usize,
    max_depth: usize,
    cached_children: bool,
) -> ElementNode {
    let start = Instant::now();
    let mut value_budget = VALUE_BUDGET;
    let mut nodes: Vec<ElementNode> = Vec::new();
    let mut kids: Vec<Vec<usize>> = Vec::new();
    let mut queue: VecDeque<(IUIAutomationElement, usize, Option<usize>, bool)> = VecDeque::new();
    queue.push_back((root, 0, None, false));
    while let Some((el, depth, parent, in_password)) = queue.pop_front() {
        let node = convert(ctx, &el, window, in_password, &mut value_budget);
        let password = node.state.password;
        let idx = nodes.len();
        nodes.push(node);
        kids.push(Vec::new());
        if let Some(p) = parent {
            kids[p].push(idx);
        }
        if depth >= max_depth {
            continue;
        }
        if !cached_children && start.elapsed() > WALK_BUDGET {
            continue;
        }
        let children = if cached_children {
            // SAFETY: reads the cached children of a cached element.
            element_array(unsafe { el.GetCachedChildren() })
        } else {
            // SAFETY: COM call with valid condition and cache request.
            element_array(unsafe {
                el.FindAllBuildCache(TreeScope_Children, &ctx.control_view, &ctx.elem_req)
            })
        };
        for c in children {
            if nodes.len() + queue.len() >= max_nodes {
                break;
            }
            queue.push_back((c, depth + 1, Some(idx), password));
        }
    }
    assemble(&mut nodes, &kids, 0)
}

fn assemble(nodes: &mut [ElementNode], kids: &[Vec<usize>], i: usize) -> ElementNode {
    let mut node = std::mem::take(&mut nodes[i]);
    node.children = kids[i].iter().map(|&k| assemble(nodes, kids, k)).collect();
    node
}

fn read_tree(ctx: &mut Ctx, req: &TreeRequest) -> ToolResult<ElementNode> {
    let hwnd = to_hwnd(req.window);
    let max_nodes = req.max_nodes.max(1);
    // SAFETY: COM call with a valid cache request.
    let fast = unsafe {
        ctx.automation
            .ElementFromHandleBuildCache(hwnd, &ctx.tree_req)
    };
    match fast {
        Ok(root) => Ok(walk(ctx, root, req.window, max_nodes, req.max_depth, true)),
        Err(e) if is_gone(&e) => Err(ToolError::not_found("The window no longer exists.")
            .with_recovery("List windows again with the windows tool.")),
        Err(_) => {
            // Too slow or too big in one call: walk it level by level.
            // SAFETY: COM call with a valid cache request.
            let root = unsafe {
                ctx.automation
                    .ElementFromHandleBuildCache(hwnd, &ctx.elem_req)
            }
            .map_err(|e| element_error(&e, "Reading the window"))?;
            Ok(walk(ctx, root, req.window, max_nodes, req.max_depth, false))
        }
    }
}

fn hresult(e: &windows::core::Error) -> u32 {
    e.code().0 as u32
}

fn is_gone(e: &windows::core::Error) -> bool {
    let c = hresult(e);
    c == UIA_E_ELEMENTNOTAVAILABLE || c == 0x8007_0578 // ERROR_INVALID_WINDOW_HANDLE
}

fn element_error(e: &windows::core::Error, what: &str) -> ToolError {
    let c = hresult(e);
    if is_gone(e) {
        ToolError::new(ErrorCode::StaleRef, "That element no longer exists.")
            .with_recovery("Observe again to get fresh refs.")
    } else if c == UIA_E_TIMEOUT {
        ToolError::new(
            ErrorCode::Timeout,
            "The app did not answer UI Automation in time.",
        )
        .with_recovery("It may be busy. Wait and try again, or use a screenshot.")
    } else {
        win_error(what, e)
    }
}

fn element_text(el: &IUIAutomationElement, max_chars: usize) -> ToolResult<String> {
    // SAFETY: COM calls on a live element; owned results.
    unsafe {
        let password = el
            .GetCurrentPropertyValue(UIA_IsPasswordPropertyId)
            .ok()
            .map(Var)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if password {
            return Err(ToolError::new(
                ErrorCode::DeniedByPolicy,
                "That is a password field; Diving never reads passwords.",
            ));
        }
        if let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            && let Ok(range) = tp.DocumentRange()
            && let Ok(text) = range.GetText(max_chars.min(i32::MAX as usize) as i32)
        {
            return Ok(String::from_utf16_lossy(&text));
        }
        if let Ok(v) = el.GetCurrentPropertyValue(UIA_ValueValuePropertyId)
            && let Some(s) = Var(v).as_string()
        {
            return Ok(truncate(s, max_chars));
        }
        match el.CurrentName() {
            Ok(name) => Ok(truncate(String::from_utf16_lossy(&name), max_chars)),
            Err(e) => Err(element_error(&e, "Reading the element")),
        }
    }
}

fn pattern<T: Interface>(
    el: &IUIAutomationElement,
    id: UIA_PATTERN_ID,
) -> windows::core::Result<T> {
    // SAFETY: COM call on a live element; null results become errors.
    unsafe { el.GetCurrentPatternAs::<T>(id) }
}

fn perform(el: &IUIAutomationElement, action: &ElementAction) -> ToolResult<()> {
    // SAFETY: COM calls on a live element and the patterns it returns.
    let r = unsafe {
        match action {
            ElementAction::Invoke => {
                match pattern::<IUIAutomationInvokePattern>(el, UIA_InvokePatternId) {
                    Ok(p) => p.Invoke(),
                    Err(_) => pattern::<IUIAutomationLegacyIAccessiblePattern>(
                        el,
                        UIA_LegacyIAccessiblePatternId,
                    )
                    .and_then(|p| p.DoDefaultAction()),
                }
            }
            ElementAction::Toggle => pattern::<IUIAutomationTogglePattern>(el, UIA_TogglePatternId)
                .and_then(|p| p.Toggle()),
            ElementAction::Select => {
                pattern::<IUIAutomationSelectionItemPattern>(el, UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select())
            }
            ElementAction::Expand => {
                pattern::<IUIAutomationExpandCollapsePattern>(el, UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand())
            }
            ElementAction::Collapse => {
                pattern::<IUIAutomationExpandCollapsePattern>(el, UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Collapse())
            }
            ElementAction::SetValue(v) => {
                match pattern::<IUIAutomationValuePattern>(el, UIA_ValuePatternId) {
                    Ok(p) => p.SetValue(&BSTR::from(v.as_str())),
                    Err(e) => match v.trim().parse::<f64>() {
                        Ok(n) => {
                            pattern::<IUIAutomationRangeValuePattern>(el, UIA_RangeValuePatternId)
                                .and_then(|p| p.SetValue(n))
                        }
                        Err(_) => Err(e),
                    },
                }
            }
            ElementAction::Focus => el.SetFocus(),
            ElementAction::ScrollIntoView => {
                pattern::<IUIAutomationScrollItemPattern>(el, UIA_ScrollItemPatternId)
                    .and_then(|p| p.ScrollIntoView())
            }
        }
    };
    r.map_err(|e| action_error(action, &e))
}

fn action_error(action: &ElementAction, e: &windows::core::Error) -> ToolError {
    let c = hresult(e);
    let name = action.name();
    if is_gone(e) {
        ToolError::new(ErrorCode::StaleRef, "That element no longer exists.")
            .with_recovery("Observe again to get fresh refs.")
    } else if c == UIA_E_ELEMENTNOTENABLED {
        ToolError::new(ErrorCode::Unsupported, "The element is disabled right now.")
            .with_recovery("Observe again; something else may need doing first.")
    } else if c == 0 || c == UIA_E_NOTSUPPORTED || c == E_NOINTERFACE.0 as u32 {
        ToolError::new(
            ErrorCode::Unsupported,
            format!("The element does not support {name}."),
        )
        .with_recovery("Use the click or type tool instead.")
    } else if c == UIA_E_INVALIDOPERATION {
        ToolError::new(
            ErrorCode::Unsupported,
            format!("The app refused to {name} that element right now."),
        )
        .with_recovery("Observe again, or use the click or type tool instead.")
    } else if c == UIA_E_TIMEOUT {
        ToolError::new(ErrorCode::Timeout, "The app did not answer in time.")
            .with_recovery("It may be busy. Wait and observe again.")
    } else {
        win_error(&format!("The {name} action"), e)
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[test]
    fn workers_stuck_in_hung_apps_are_capped() {
        let uia = Uia::new();
        // As if MAX_WORKERS workers were left stuck.
        uia.live.store(MAX_WORKERS, Ordering::SeqCst);
        let e = uia.sender().unwrap_err();
        assert_eq!(e.code, ErrorCode::Timeout, "{e:?}");
        uia.live.store(0, Ordering::SeqCst);
        let (tx, generation) = uia.sender().expect("a worker");
        assert_eq!(uia.live.load(Ordering::SeqCst), 1);
        // An abandoned worker ends once its channel closes (the caller's
        // sender goes when its call returns), and frees its slot.
        drop(tx);
        uia.abandon(generation);
        let t = Instant::now();
        while uia.live.load(Ordering::SeqCst) != 0 {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "the worker did not end"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
