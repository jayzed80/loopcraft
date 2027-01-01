//! The VST3 host against stand-in plugins compiled into the tests: an instrument that holds each
//! note's velocity as a level and keeps a gain as its state, and an effect that halves its input
//! and reports a delay. Each is a component and processor in one, with no controller of its own.
//! A third is the effect again with its processor apart from its component, to show the order the
//! two go in. The synth's parameters are told by an edit controller of its own.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use loopcraft_audio::hosted::{Change, Cycle, Note, Param, Plugin as Played, Touch, Transport};
use vst3::Steinberg::Vst::{
    AudioBusBuffers, BusDirection, BusDirections, BusDirections_, BusInfo, Event, Event_, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler,
    IComponentTrait, IComponentVtbl, IEditController, IEditControllerTrait, IEventListTrait, IParamValueQueue, IParamValueQueueTrait, IParameterChanges,
    IParameterChangesTrait, IoMode, MediaType, MediaTypes, MediaTypes_, ParamID, ParamValue, ParameterInfo, ParameterInfo_, ProcessContext, ProcessContext_,
    ProcessData, ProcessSetup, RoutingInfo, SpeakerArr, SpeakerArrangement, String128, TChar,
};
use vst3::Steinberg::{
    FIDString, FUnknown, FUnknownVtbl, IBStream, IBStreamTrait, IPlugView, IPluginBase, IPluginBaseTrait, IPluginBaseVtbl, IPluginFactory, IPluginFactoryTrait,
    PClassInfo, PFactoryInfo, TBool, TUID, int32, kInvalidArgument, kNoInterface, kNotImplemented, kResultFalse, kResultOk, tresult, uint32,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

use crate::vst3::{Binary, Module, binary, byte, hex, load, remember};

const SYNTH: TUID = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const HALF: TUID = [16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1];
const SPLIT: TUID = [9; 16];
const LATE: u32 = 64;
/// The synth's edit controller.
const CONTROLLER: TUID = [7; 16];
/// An effect whose controller crashes when asked for its parameters, and that controller. Not
/// listed: it is made by its id.
const BROKEN_PARAMS: TUID = [11; 16];
const CRASHING_CONTROLLER: TUID = [12; 16];
/// A synth whose controller has more state than one may be, and that controller.
const LARGE: TUID = [76; 16];
const LARGE_CONTROLLER: TUID = [77; 16];
/// A synth whose controller fails to give its state, and that controller.
const FAILING: TUID = [78; 16];
const FAILING_CONTROLLER: TUID = [79; 16];
/// A synth whose controller has no state of its own and says so, and that controller.
const STATELESS: TUID = [80; 16];
const STATELESS_CONTROLLER: TUID = [81; 16];

/// Writes a byte more than a state may be, and answers what the stream did.
fn write_too_much(state: *mut IBStream) -> tresult {
    // SAFETY: the host passes a live stream, open until the call returns; it reads the bytes in it.
    unsafe {
        let Some(stream) = ComRef::from_raw(state) else { return kInvalidArgument };
        let mut bytes = vec![0u8; loopcraft_project::hosted::MAX_STATE + 1];
        stream.write(bytes.as_mut_ptr().cast(), bytes.len() as int32, std::ptr::null_mut())
    }
}

thread_local! {
    /// The process context the last block played on this thread was handed, `None` for none.
    static TOLD: Cell<Option<ProcessContext>> = const { Cell::new(None) };
    /// The parameter changes the last block played on this thread was handed: id, frame, value.
    static CHANGED: std::cell::RefCell<Vec<(ParamID, int32, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Stand {
    instrument: bool,
    held: std::cell::RefCell<Vec<(i32, f32)>>,
    gain: Cell<f32>,
    /// It notes in [`RELEASED`] when it goes: the split stand-in's processor.
    noted: bool,
    /// The controller class it names, when not the synth's.
    controller: Option<TUID>,
}

impl Stand {
    fn new(instrument: bool, noted: bool) -> Stand {
        Stand::naming(instrument, noted, instrument.then_some(CONTROLLER))
    }

    fn naming(instrument: bool, noted: bool, controller: Option<TUID>) -> Stand {
        Stand { instrument, held: Default::default(), gain: Cell::new(0.5), noted, controller }
    }
}

/// The effect with the crashing controller was let go: its code was called again, outside the
/// guard, after it crashed.
#[cfg_attr(not(guarded), allow(dead_code))]
static BROKEN_RELEASED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Drop for Stand {
    fn drop(&mut self) {
        if self.noted {
            RELEASED.lock().unwrap().push("processor");
        }
        if self.controller == Some(CRASHING_CONTROLLER) {
            BROKEN_RELEASED.store(true, Ordering::SeqCst);
        }
    }
}

impl Class for Stand {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Stand {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Stand {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        match (unsafe { class_id.as_mut() }, self.controller) {
            (Some(class_id), Some(controller)) => {
                *class_id = controller;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, kind: MediaType, dir: BusDirection) -> int32 {
        // The C enums are u32 on Unix and i32 on Windows MSVC: widened to i64, both sides compare
        // alike everywhere, with no cast that one platform needs and the other finds redundant.
        let is = |media: MediaTypes, direction: BusDirections| i64::from(kind) == i64::from(media) && i64::from(dir) == i64::from(direction);
        if is(MediaTypes_::kAudio, BusDirections_::kOutput) {
            1
        } else if is(MediaTypes_::kAudio, BusDirections_::kInput) {
            i32::from(!self.instrument)
        } else if is(MediaTypes_::kEvent, BusDirections_::kInput) {
            i32::from(self.instrument)
        } else {
            0
        }
    }
    unsafe fn getBusInfo(&self, kind: MediaType, dir: BusDirection, _index: int32, bus: *mut BusInfo) -> tresult {
        let Some(bus) = (unsafe { bus.as_mut() }) else { return kInvalidArgument };
        bus.mediaType = kind;
        bus.direction = dir;
        bus.channelCount = if i64::from(kind) == MediaTypes_::kAudio as i64 { 2 } else { 16 };
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _in: *mut RoutingInfo, _out: *mut RoutingInfo) -> tresult {
        kResultFalse
    }
    unsafe fn activateBus(&self, _kind: MediaType, _dir: BusDirection, _index: int32, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut bytes = [0u8; 4];
        let mut read = 0;
        unsafe { stream.read(bytes.as_mut_ptr().cast(), 4, &mut read) };
        self.gain.set(f32::from_le_bytes(bytes));
        if read == 4 { kResultOk } else { kResultFalse }
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        if self.gain.get() > 100.0 {
            return write_too_much(state);
        }
        let mut bytes = self.gain.get().to_le_bytes();
        let mut written = 0;
        unsafe { stream.write(bytes.as_mut_ptr().cast(), 4, &mut written) };
        kResultOk
    }
}

impl IAudioProcessorTrait for Stand {
    unsafe fn setBusArrangements(&self, _inputs: *mut SpeakerArrangement, _ins: int32, _outputs: *mut SpeakerArrangement, _outs: int32) -> tresult {
        kResultOk
    }
    unsafe fn getBusArrangement(&self, _dir: BusDirection, _index: int32, arr: *mut SpeakerArrangement) -> tresult {
        if let Some(arr) = unsafe { arr.as_mut() } {
            *arr = SpeakerArr::kStereo;
        }
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, _size: int32) -> tresult {
        kResultOk
    }
    unsafe fn getLatencySamples(&self) -> uint32 {
        if self.instrument { 0 } else { LATE }
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        unsafe {
            let data = &*data;
            TOLD.with(|told| told.set(data.processContext.as_ref().copied()));
            let frames = data.numSamples as usize;
            let out: &AudioBusBuffers = &*data.outputs;
            let (l, r) = (*out.__field0.channelBuffers32, *out.__field0.channelBuffers32.add(1));
            if !self.instrument {
                let input: &AudioBusBuffers = &*data.inputs;
                let (a, b) = (*input.__field0.channelBuffers32, *input.__field0.channelBuffers32.add(1));
                // It reports its level as an output parameter, as a meter does; with nowhere to
                // report it, it plays nothing.
                let level = f64::from((*a).abs() * 0.5);
                let reported = report(data.outputParameterChanges, level, frames as int32 - 1);
                for i in 0..frames {
                    *l.add(i) = if reported { *a.add(i) * 0.5 } else { 0.0 };
                    *r.add(i) = if reported { *b.add(i) * 0.5 } else { 0.0 };
                }
                return kResultOk;
            }
            // The parameter changes, each point noted; the gain's are played at their frames.
            let mut gains = Vec::new();
            CHANGED.with_borrow_mut(Vec::clear);
            if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
                for q in 0..changes.getParameterCount() {
                    let Some(queue) = ComRef::from_raw(changes.getParameterData(q)) else { continue };
                    for i in 0..queue.getPointCount() {
                        let (mut at, mut value) = (0, 0.0);
                        if queue.getPoint(i, &mut at, &mut value) == kResultOk {
                            CHANGED.with_borrow_mut(|changed| changed.push((queue.getParameterId(), at, value)));
                            if queue.getParameterId() == GAIN {
                                gains.push((at, value));
                            }
                        }
                    }
                }
            }
            let events = ComRef::from_raw(data.inputEvents);
            let count = events.as_ref().map_or(0, |e| e.getEventCount());
            let mut next = 0;
            for i in 0..frames {
                while next < count {
                    let mut e: Event = std::mem::zeroed();
                    if events.as_ref().map_or(kResultFalse, |list| list.getEvent(next, &mut e)) != kResultOk || e.sampleOffset as usize > i {
                        break;
                    }
                    let mut held = self.held.borrow_mut();
                    #[allow(clippy::unnecessary_cast)] // C enum is u32 on Unix, i32 on Windows MSVC.
                    if u32::from(e.r#type) == Event_::EventTypes_::kNoteOnEvent as u32 {
                        held.push((e.__field0.noteOn.noteId, e.__field0.noteOn.velocity));
                    } else {
                        held.retain(|(id, _)| *id != e.__field0.noteOff.noteId);
                    }
                    next += 1;
                }
                if let Some((_, value)) = gains.iter().rev().find(|(at, _)| *at as usize == i) {
                    self.gain.set(*value as f32 * 2.0);
                }
                let level: f32 = self.held.borrow().iter().map(|(_, v)| v * self.gain.get()).sum();
                *l.add(i) = level;
                *r.add(i) = level;
            }
            kResultOk
        }
    }
    unsafe fn getTailSamples(&self) -> uint32 {
        0
    }
}

/// The stand-in effect's meter, as a parameter it reports.
const METER: ParamID = 7;

/// The synth's parameters: its gain (0..2), a mode of four steps, one it hides and a level it
/// only reports.
const GAIN: ParamID = 11;
const MODE: ParamID = 12;
const HIDDEN: ParamID = 13;
const LEVEL: ParamID = 14;

/// The synth's edit controller: its parameters, and no state or editor of its own. A crashing
/// one crashes when asked how many it has.
struct Controller {
    crash: bool,
    /// It has more state than one may be.
    large: bool,
    /// What it answers when asked for its state, other than writing too much.
    answer: tresult,
}

impl Class for Controller {
    type Interfaces = (IEditController,);
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        if self.large { write_too_much(state) } else { self.answer }
    }
    unsafe fn getParameterCount(&self) -> int32 {
        if self.crash {
            // An access violation, as a plugin with a bug makes one.
            unsafe { (16 as *mut u8).write_volatile(1) };
        }
        4
    }
    unsafe fn getParameterInfo(&self, index: int32, info: *mut ParameterInfo) -> tresult {
        use ParameterInfo_::ParameterFlags_ as flag;
        let Some(info) = (unsafe { info.as_mut() }) else { return kInvalidArgument };
        let (id, title, steps, flags) = match index {
            0 => (GAIN, "Gain", 0, flag::kCanAutomate),
            1 => (MODE, "Mode", 4, flag::kCanAutomate),
            2 => (HIDDEN, "Hidden", 0, flag::kIsHidden),
            3 => (LEVEL, "Level", 0, flag::kIsReadOnly),
            _ => return kInvalidArgument,
        };
        (info.id, info.stepCount, info.defaultNormalizedValue, info.flags) = (id, steps, 0.25, flags);
        for (to, from) in info.title.iter_mut().zip(title.encode_utf16().chain([0])) {
            *to = from as TChar;
        }
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, _id: ParamID, _value: ParamValue, _string: *mut String128) -> tresult {
        kResultFalse
    }
    unsafe fn getParamValueByString(&self, _id: ParamID, _string: *mut TChar, _value: *mut ParamValue) -> tresult {
        kResultFalse
    }
    unsafe fn normalizedParamToPlain(&self, id: ParamID, value: ParamValue) -> ParamValue {
        match id {
            // Not laid evenly: what a host makes of the 0..1 is the controller's to say.
            GAIN => value * value * 2.0,
            MODE => (value * 4.0).round(),
            _ => value,
        }
    }
    unsafe fn plainParamToNormalized(&self, id: ParamID, value: ParamValue) -> ParamValue {
        match id {
            GAIN => (value / 2.0).sqrt(),
            MODE => value / 4.0,
            _ => value,
        }
    }
    unsafe fn getParamNormalized(&self, _id: ParamID) -> ParamValue {
        0.25
    }
    unsafe fn setParamNormalized(&self, _id: ParamID, _value: ParamValue) -> tresult {
        kResultOk
    }
    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

/// Reports `level` for [`METER`] at frame `at` into a block's output changes, as a plugin does:
/// the list starts empty, a second ask for the same parameter finds its queue again, and the
/// points read back as written. False when any of it fails.
unsafe fn report(changes: *mut IParameterChanges, level: f64, at: int32) -> bool {
    let Some(changes) = (unsafe { ComRef::from_raw(changes) }) else { return false };
    unsafe {
        if changes.getParameterCount() != 0 {
            return false;
        }
        let (mut first, mut again) = (-1, -1);
        let queue = changes.addParameterData(&METER, &mut first);
        let same = changes.addParameterData(&METER, &mut again);
        let Some(queue) = ComRef::<IParamValueQueue>::from_raw(queue) else { return false };
        if same != queue.as_ptr() || first != 0 || again != 0 || changes.getParameterCount() != 1 {
            return false;
        }
        let add = |offset: int32, value: f64| {
            let mut index = -1;
            (queue.addPoint(offset, value, &mut index) == kResultOk).then_some(index)
        };
        let point = |index: int32| {
            let (mut offset, mut value) = (0, 0.0);
            (queue.getPoint(index, &mut offset, &mut value) == kResultOk).then_some((offset, value))
        };
        // The level, then an earlier point that goes before it, then that point again, replaced.
        let added = add(at, level) == Some(0) && add(0, 0.0) == Some(0) && add(0, 1.0) == Some(0);
        added && queue.getParameterId() == METER && queue.getPointCount() == 2 && point(0) == Some((0, 1.0)) && point(1) == Some((at, level))
    }
}

/// What the split stand-in and a noting factory let go, in the order it went.
static RELEASED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
/// Held by a test that reads [`RELEASED`], so that no other notes in it meanwhile.
static NOTING: Mutex<()> = Mutex::new(());

/// The split stand-in's component, written out by hand so that, asked for its processor, it hands
/// out an object of its own (the half effect, noted when it goes), and notes when it goes itself.
/// Its component calls are the half effect's.
#[repr(C)]
struct Component {
    vtbl: *const IComponentVtbl,
    refs: AtomicU32,
    stand: Stand,
}

impl Component {
    fn make() -> *mut c_void {
        Box::into_raw(Box::new(Component { vtbl: &COMPONENT, refs: AtomicU32::new(1), stand: Stand::new(false, false) })).cast()
    }
}

/// The stand-in behind a split component's interface pointer.
///
/// # Safety
/// `this` is a pointer [`Component::make`] handed out (or `query` handed back), and the caller
/// holds a reference to it for as long as the returned borrow is used.
unsafe fn stand<'a, T>(this: *mut T) -> &'a Stand {
    // SAFETY: every interface pointer to the component is the address of its `Box`: `Component`
    // is `repr(C)` with the vtable pointer first, and `make` and `query` hand out that address
    // itself. The host calls through it only while it holds a reference, so the `Box` is alive and
    // stays so for the call; the callbacks below use the borrow only within their own call and
    // never release, so it ends before any release can free the component. It is a shared borrow,
    // and `Stand` changes only through its `Cell` and `RefCell`, which need one caller at a time:
    // the host makes component calls (setup, state, teardown) one after another on its main
    // thread, and audio runs through the processor `query` hands out, a separate `Stand`.
    unsafe { &(*this.cast::<Component>()).stand }
}

static COMPONENT: IComponentVtbl = IComponentVtbl {
    base: IPluginBaseVtbl { base: FUnknownVtbl { queryInterface: query, addRef: add_ref, release }, initialize, terminate },
    getControllerClassId: no_controller,
    setIoMode: io_mode,
    getBusCount: bus_count,
    getBusInfo: bus_info,
    getRoutingInfo: routing_info,
    activateBus: activate_bus,
    setActive: set_active,
    setState: set_state,
    getState: get_state,
};

unsafe extern "system" fn query(this: *mut FUnknown, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    // SAFETY: the host passes an interface id and a slot for the answer, both valid for the call
    // or null; null is refused here.
    let (Some(iid), Some(obj)) = (unsafe { iid.as_ref() }, unsafe { obj.as_mut() }) else { return kInvalidArgument };
    let iid = iid.map(byte);
    if [FUnknown::IID, IPluginBase::IID, IComponent::IID].contains(&iid) {
        // SAFETY: `this` is the live component the host queried through (see `stand`); the
        // reference this takes is the one the host gets back in `obj` and releases later.
        unsafe { add_ref(this) };
        *obj = this.cast();
        kResultOk
    } else if iid == IAudioProcessor::IID {
        *obj = ComWrapper::new(Stand::new(false, true)).to_com_ptr::<IAudioProcessor>().map_or(std::ptr::null_mut(), |p| p.into_raw().cast());
        kResultOk
    } else {
        *obj = std::ptr::null_mut();
        kNoInterface
    }
}

unsafe extern "system" fn add_ref(this: *mut FUnknown) -> uint32 {
    // SAFETY: the caller holds a reference to the component (see `stand`), so its `Box` is alive;
    // the borrow ends with this statement, and the count is atomic, so other holders may count too.
    unsafe { &*this.cast::<Component>() }.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn release(this: *mut FUnknown) -> uint32 {
    // SAFETY: the caller gives up a reference it holds, so the `Box` is alive until the count goes
    // down; the borrow ends with this statement, before the `Box` may be freed below.
    let left = unsafe { &*this.cast::<Component>() }.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if left == 0 {
        RELEASED.lock().unwrap().push("component");
        // SAFETY: `this` is the pointer `Box::into_raw` gave `make` (see `stand`). The count is
        // atomic, so only the release that takes it from one to nothing sees `left == 0`: that one
        // held the last reference, nobody else can reach the component, and it is freed once.
        drop(unsafe { Box::from_raw(this.cast::<Component>()) });
    }
    left
}

unsafe extern "system" fn initialize(this: *mut IPluginBase, context: *mut FUnknown) -> tresult {
    // SAFETY: the host calls through a component it holds a reference to (see `stand`), and the
    // borrow lasts only for this call. `context` is only passed on, never read.
    unsafe { stand(this).initialize(context) }
}
unsafe extern "system" fn terminate(this: *mut IPluginBase) -> tresult {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).terminate() }
}
unsafe extern "system" fn no_controller(this: *mut IComponent, class_id: *mut TUID) -> tresult {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).getControllerClassId(class_id) }
}
unsafe extern "system" fn io_mode(this: *mut IComponent, mode: IoMode) -> tresult {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).setIoMode(mode) }
}
unsafe extern "system" fn bus_count(this: *mut IComponent, kind: MediaType, dir: BusDirection) -> int32 {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).getBusCount(kind, dir) }
}
unsafe extern "system" fn bus_info(this: *mut IComponent, kind: MediaType, dir: BusDirection, index: int32, bus: *mut BusInfo) -> tresult {
    // SAFETY: `this` as in `initialize`. The stand-in only checks `bus` for null before writing
    // through it; it is the host that passes a `BusInfo` of its own, valid and lent to this call
    // alone until it returns.
    unsafe { stand(this).getBusInfo(kind, dir, index, bus) }
}
unsafe extern "system" fn routing_info(this: *mut IComponent, input: *mut RoutingInfo, output: *mut RoutingInfo) -> tresult {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).getRoutingInfo(input, output) }
}
unsafe extern "system" fn activate_bus(this: *mut IComponent, kind: MediaType, dir: BusDirection, index: int32, on: TBool) -> tresult {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).activateBus(kind, dir, index, on) }
}
unsafe extern "system" fn set_active(this: *mut IComponent, on: TBool) -> tresult {
    // SAFETY: as in `initialize`.
    unsafe { stand(this).setActive(on) }
}
unsafe extern "system" fn set_state(this: *mut IComponent, state: *mut IBStream) -> tresult {
    // SAFETY: `this` as in `initialize`. The stand-in only checks `state` for null before reading
    // from it; it is the host that passes a live stream it keeps open until the call returns.
    unsafe { stand(this).setState(state) }
}
unsafe extern "system" fn get_state(this: *mut IComponent, state: *mut IBStream) -> tresult {
    // SAFETY: `this` as in `initialize`. The stand-in only checks `state` for null before writing
    // to it; it is the host that passes a live stream it keeps open until the call returns.
    unsafe { stand(this).getState(state) }
}

struct Factory {
    /// It notes in [`RELEASED`] when it goes.
    noted: bool,
    /// It crashes as it goes, before noting anything.
    crashes: bool,
}

impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

impl Drop for Factory {
    fn drop(&mut self) {
        if self.crashes {
            // SAFETY: none, on purpose: an access violation, as a plugin with a bug makes one, for
            // the guard to catch. Only the test that runs where calls are guarded asks for it.
            unsafe { (16 as *mut u8).write_volatile(1) };
        }
        if self.noted {
            RELEASED.lock().unwrap().push("factory");
        }
    }
}

fn name(text: &str, into: &mut [std::ffi::c_char]) {
    for (slot, b) in into.iter_mut().zip(text.bytes().chain(std::iter::once(0))) {
        *slot = b as std::ffi::c_char;
    }
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, _info: *mut PFactoryInfo) -> tresult {
        kResultFalse
    }
    unsafe fn countClasses(&self) -> int32 {
        3
    }
    unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
        let Some(info) = (unsafe { info.as_mut() }) else { return kInvalidArgument };
        let (cid, title) = match index {
            0 => (SYNTH, "Synth"),
            1 => (HALF, "Half"),
            2 => (SPLIT, "Split"),
            _ => return kInvalidArgument,
        };
        info.cid = cid.map(|b| b as std::ffi::c_char);
        name("Audio Module Class", &mut info.category);
        name(title, &mut info.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        let wanted = unsafe { std::slice::from_raw_parts(cid.cast::<u8>(), 16) };
        let iid = unsafe { std::slice::from_raw_parts(iid.cast::<u8>(), 16) };
        if [CONTROLLER, CRASHING_CONTROLLER, LARGE_CONTROLLER, FAILING_CONTROLLER, STATELESS_CONTROLLER].iter().any(|c| wanted == c.map(byte)) {
            if iid != IEditController::IID {
                return kResultFalse;
            }
            let crash = wanted == CRASHING_CONTROLLER.map(byte);
            let answer = match wanted {
                w if w == FAILING_CONTROLLER.map(byte) => kResultFalse,
                w if w == STATELESS_CONTROLLER.map(byte) => kNotImplemented,
                _ => kResultOk,
            };
            let made = ComWrapper::new(Controller { crash, large: wanted == LARGE_CONTROLLER.map(byte), answer })
                .to_com_ptr::<IEditController>()
                .map(|p| p.into_raw().cast());
            unsafe { *obj = made.unwrap_or(std::ptr::null_mut()) };
            return if made.is_some() { kResultOk } else { kResultFalse };
        }
        if wanted == SPLIT.map(byte) {
            if iid != IComponent::IID {
                return kResultFalse;
            }
            // SAFETY: the host passes a slot for the object, valid for the call; the one reference
            // `make` starts with is the host's, which its release gives back.
            unsafe { *obj = Component::make() };
            return kResultOk;
        }
        let (instrument, controller) = match wanted {
            w if w == SYNTH.map(byte) => (true, Some(CONTROLLER)),
            w if w == HALF.map(byte) => (false, None),
            w if w == LARGE.map(byte) => (true, Some(LARGE_CONTROLLER)),
            w if w == FAILING.map(byte) => (true, Some(FAILING_CONTROLLER)),
            w if w == STATELESS.map(byte) => (true, Some(STATELESS_CONTROLLER)),
            w if w == BROKEN_PARAMS.map(byte) => (false, Some(CRASHING_CONTROLLER)),
            _ => return kInvalidArgument,
        };
        let stand = ComWrapper::new(Stand::naming(instrument, false, controller));
        let made: Option<*mut c_void> = if iid == IComponent::IID {
            stand.to_com_ptr::<IComponent>().map(|p| p.into_raw().cast())
        } else if iid == IPluginBase::IID {
            stand.to_com_ptr::<IPluginBase>().map(|p| p.into_raw().cast())
        } else {
            None
        };
        match made {
            Some(made) => {
                unsafe { *obj = made };
                kResultOk
            }
            None => kResultFalse,
        }
    }
}

/// The stand-ins as the bundle `stand.vst3`, kept loaded by the returned handle.
fn module() -> Arc<Module> {
    let factory: ComPtr<IPluginFactory> = ComWrapper::new(Factory { noted: false, crashes: false }).to_com_ptr().unwrap();
    let module = Module::with_factory(factory, Path::new("stand.vst3"), None).unwrap();
    remember(&module);
    module
}

fn copy(cid: &TUID, state: &[u8]) -> Box<dyn Played> {
    load(Path::new("stand.vst3"), &hex(&cid.map(|b| b as std::ffi::c_char)), state, 48000.0, 512).unwrap()
}

#[test]
fn the_audio_classes_are_listed_by_their_ids() {
    let module = module();
    let ids: Vec<&str> = module.plugins.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, ["0102030405060708090A0B0C0D0E0F10", "100F0E0D0C0B0A090807060504030201", "09090909090909090909090909090909"]);
}

/// A bundle's binary, as a stand-in: notes in [`RELEASED`] when it is told it goes and when it is
/// closed.
struct Closing;

impl Binary for Closing {
    fn exit(&self) {
        RELEASED.lock().unwrap().push("exit");
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        RELEASED.lock().unwrap().push("closed");
    }
}

/// What is asked whether it may be loaded is what the system is then given.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_plugin_file_is_named_by_the_code_that_is_loaded_for_it() {
    use loopcraft_audio::hosted::Loader as _;
    use loopcraft_project::{Format, Hosted};
    let dir = std::env::temp_dir().join(format!("loopcraft-module-file-{}", std::process::id()));
    let (bundle, file) = (dir.join("maker.vst3"), dir.join("bare.vst3"));
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(&file, "").unwrap();
    let code = |path: &Path, format| crate::Host.file(&Hosted { path: path.to_string_lossy().into_owned(), format, ..Hosted::default() });
    let inside = code(&bundle, Format::Vst3);
    assert!(inside.starts_with(bundle.join("Contents")) && binary(&bundle).is_err());
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    std::fs::write(&inside, "").unwrap();
    assert_eq!((binary(&bundle), binary(&file)), (Ok(inside), Ok(file.clone())));
    assert_eq!((code(&file, Format::Vst3), code(&file, Format::Clap)), (file.clone(), file));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bundle_is_told_it_goes_and_closed_only_once_its_factory_is_released() {
    let _noting = NOTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    RELEASED.lock().unwrap().clear();
    let factory: ComPtr<IPluginFactory> = ComWrapper::new(Factory { noted: true, crashes: false }).to_com_ptr().unwrap();
    let module = Module::with_factory(factory, Path::new("closing.vst3"), Some(Box::new(Closing))).unwrap();
    assert!(RELEASED.lock().unwrap().is_empty());
    assert_eq!(Module::close(module), Ok(()));
    assert_eq!(*RELEASED.lock().unwrap(), ["factory", "exit", "closed"]);
}

#[test]
#[cfg(guarded)]
fn a_bundle_that_crashes_as_its_factory_is_released_says_so_and_stays_loaded() {
    let _noting = NOTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    RELEASED.lock().unwrap().clear();
    let factory: ComPtr<IPluginFactory> = ComWrapper::new(Factory { noted: true, crashes: true }).to_com_ptr().unwrap();
    let module = Module::with_factory(factory, Path::new("brittle.vst3"), Some(Box::new(Closing))).unwrap();
    // What a scan is told, so it leaves the bundle out.
    let error = Module::close(module).unwrap_err();
    assert!(error.contains("crashed"), "{error}");
    // Its code is not called again: it is neither told it goes nor closed.
    assert!(RELEASED.lock().unwrap().is_empty(), "{:?}", RELEASED.lock().unwrap());
}

#[test]
#[cfg(guarded)]
fn a_scan_leaves_out_a_bundle_that_crashes_as_it_is_let_go() {
    use crate::scan::{read_answer, reply, scan_files, vst3_found};
    let _noting = NOTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("loopcraft-brittle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (file, cache) = (dir.join("brittle.vst3"), dir.join("plugins.json"));
    std::fs::write(&file, b"stands for the bundle").unwrap();
    // What the scanning process does with the file and prints, as the app reads it.
    let look = |path: &Path| {
        let factory: ComPtr<IPluginFactory> = ComWrapper::new(Factory { noted: false, crashes: true }).to_com_ptr().unwrap();
        let module = Module::with_factory(factory, path, Some(Box::new(Closing)))?;
        assert!(!module.plugins.is_empty(), "it lists its classes before it goes");
        read_answer(&reply(vst3_found(module, &path.to_string_lossy())))
    };
    let (found, skipped) = scan_files(look, vec![file.clone()], Some(&cache));
    assert!(found.is_empty(), "{found:?}");
    assert!(matches!(&skipped[..], [why] if why.contains("crashed")), "{skipped:?}");
    // And so it is cached: why it was left out, and none of the classes it listed.
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&cache).unwrap()).unwrap();
    let entry = &kept["entries"][0];
    assert_eq!(entry["error"].as_str(), Some(skipped[0].as_str()));
    assert_eq!(entry["found"].as_array().map(Vec::len), Some(0), "{entry}");
    // The next scan reports it from the cache, without loading it again.
    let (found, again) = scan_files(|_| panic!("looked at again"), vec![file], Some(&cache));
    assert!(found.is_empty() && again == skipped, "{found:?} {again:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_copy_that_goes_lets_its_processor_go_before_its_component() {
    let _module = module();
    let _noting = NOTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    RELEASED.lock().unwrap().clear();
    let mut split = copy(&SPLIT, &[]);
    let (mut l, mut r) = (vec![0.5f32; 32], vec![0.5f32; 32]);
    split.process(&[], &Transport::default(), &mut l, &mut r);
    assert!(l.iter().chain(&r).all(|x| (*x - 0.25).abs() < 1e-6));
    assert!(RELEASED.lock().unwrap().is_empty());
    drop(split);
    assert_eq!(*RELEASED.lock().unwrap(), ["processor", "component"]);
}

#[test]
fn the_last_copy_to_go_lets_its_plugin_go_before_its_bundle() {
    let _noting = NOTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    RELEASED.lock().unwrap().clear();
    let factory: ComPtr<IPluginFactory> = ComWrapper::new(Factory { noted: true, crashes: false }).to_com_ptr().unwrap();
    let module = Module::with_factory(factory, Path::new("last.vst3"), None).unwrap();
    remember(&module);
    let split = load(Path::new("last.vst3"), &hex(&SPLIT.map(|b| b as std::ffi::c_char)), &[], 48000.0, 512).unwrap();
    // The copy holds the bundle on its own now.
    drop(module);
    assert!(RELEASED.lock().unwrap().is_empty());
    drop(split);
    assert_eq!(*RELEASED.lock().unwrap(), ["processor", "component", "factory"]);
}

#[test]
fn class_id_bytes_with_the_high_bit_set_read_as_themselves() {
    let cid: TUID = [0xFF, 0x80, 0x7F, 0, 1, 0xFE, 0xAB, 0xCD, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x81_u8].map(|b| b as std::ffi::c_char);
    assert_eq!(hex(&cid), "FF807F0001FEABCD1020304050607081");
    assert_eq!(cid.map(byte)[..2], [0xFF, 0x80]);
}

#[test]
fn an_instrument_plays_its_notes_at_their_frames_and_keeps_its_state() {
    let _module = module();
    let mut gain = vec![b'L', b'C', b'V', b'3', 4, 0, 0, 0];
    gain.extend(0.25f32.to_le_bytes());
    let mut synth = copy(&SYNTH, &gain);
    super::tests::check_staggered_releases(&mut *synth);
    assert_eq!(synth.save(), Some(gain));
    assert!(synth.handle() >= 1 << 62);
}

/// More state than one may be, the component's or its controller's alone, is no state at all.
#[test]
fn a_state_too_large_is_not_saved_in_part_and_says_so() {
    let _module = module();
    let of = |gain: f32| [&b"LCV3\x04\0\0\0"[..], &gain.to_le_bytes()].concat();
    for (cid, gain, fits) in [(&SYNTH, 0.25, true), (&SYNTH, 1000.0, false), (&LARGE, 0.25, false)] {
        let mut synth = copy(cid, &of(gain));
        assert_eq!((synth.save(), synth.too_large()), (fits.then(|| of(gain)), !fits), "gain {gain}");
    }
}

/// A controller that fails to give its state gives no state at all, not the component's alone in
/// place of the whole one last saved, and says it failed; one that has none of its own is no failure.
#[test]
fn a_state_its_controller_fails_to_give_is_not_saved_in_part() {
    let _module = module();
    let own = [&b"LCV3\x04\0\0\0"[..], &0.25f32.to_le_bytes()].concat();
    let whole = [&own[..], b"theirs"].concat();
    let mut failing = copy(&FAILING, &whole);
    assert_eq!((failing.save(), failing.too_large(), failing.failed()), (None, false, true));
    let mut stateless = copy(&STATELESS, &whole);
    assert_eq!((stateless.save(), stateless.failed()), (Some(own), false));
}

#[test]
fn an_effect_works_on_what_it_is_handed_and_says_how_late_it_is() {
    let _module = module();
    let mut half = copy(&HALF, &[]);
    // Twice: each block hands it the changes it reports anew, empty.
    for _ in 0..2 {
        let (mut l, mut r) = (vec![0.8f32; 32], vec![-0.4f32; 32]);
        half.process(&[], &Transport::default(), &mut l, &mut r);
        assert!(l.iter().all(|x| (*x - 0.4).abs() < 1e-6) && r.iter().all(|x| (*x + 0.2).abs() < 1e-6));
    }
    assert_eq!(half.latency(), LATE as usize);
}

#[test]
#[allow(clippy::unnecessary_cast)] // C enum is u32 on Unix, i32 on Windows MSVC.
fn a_plugin_is_told_where_the_song_is() {
    use ProcessContext_::StatesAndFlags_ as flag;
    let _module = module();
    let mut half = copy(&HALF, &[]);
    let (mut l, mut r) = (vec![0.0f32; 32], vec![0.0f32; 32]);
    // Playing at 90 BPM in 3/4, a quarter note into the fourth bar (its first beat at 9 quarters).
    let at = Transport {
        playing: true,
        tempo: 90.0,
        beats: 3,
        unit: 4,
        quarters: 10.0,
        bar_start: 9.0,
        bar: 3,
        seconds: 10.0 * 60.0 / 90.0,
        samples: 320_000,
        cycle: None,
    };
    half.process(&[], &at, &mut l, &mut r);
    let Some(told) = TOLD.with(Cell::get) else { panic!("a process context is handed over") };
    let known = (flag::kTempoValid | flag::kTimeSigValid | flag::kProjectTimeMusicValid | flag::kBarPositionValid) as u32;
    assert_eq!(told.state, known | flag::kPlaying as u32);
    assert_eq!((told.sampleRate, told.tempo, told.timeSigNumerator, told.timeSigDenominator), (48000.0, 90.0, 3, 4));
    assert_eq!((told.projectTimeMusic, told.barPositionMusic, told.projectTimeSamples), (10.0, 9.0, 320_000));
    assert_eq!(told.state & flag::kContTimeValid as u32, 0, "no clock but the song's is told");
    let cycling = (flag::kCycleActive | flag::kCycleValid) as u32;
    assert_eq!((told.state & cycling, told.cycleStartMusic, told.cycleEndMusic), (0, 0.0, 0.0), "no loop");

    // Going round a loop over the third and fourth bars: told, in quarter notes, as bounds to go by.
    let cycle = Cycle { start: 6.0, end: 12.0, start_seconds: 4.0, end_seconds: 8.0 };
    half.process(&[], &Transport { cycle: Some(cycle), ..at }, &mut l, &mut r);
    let Some(told) = TOLD.with(Cell::get) else { panic!("a process context is handed over") };
    assert_eq!(told.state, known | flag::kPlaying as u32 | cycling);
    assert_eq!((told.cycleStartMusic, told.cycleEndMusic), (6.0, 12.0));

    // Stopped, and with what makes no sense in it: told as standing still, never as a nonsense time.
    let broken = Transport { tempo: f64::NAN, quarters: f64::INFINITY, seconds: f64::NAN, samples: -5, beats: 0, unit: 0, ..Transport::default() };
    half.process(&[], &broken, &mut l, &mut r);
    let Some(told) = TOLD.with(Cell::get) else { panic!("a process context is handed over") };
    assert_eq!(told.state, known, "not playing");
    assert_eq!((told.tempo, told.projectTimeMusic, told.projectTimeSamples, told.timeSigNumerator, told.timeSigDenominator), (120.0, 0.0, 0, 1, 1));
}

#[test]
fn a_plugin_lists_the_parameters_its_controller_tells() {
    let _module = module();
    let synth = copy(&SYNTH, &[]);
    // Each default 0.25 of the controller's 0..1; the gain's units are its square, twice over.
    let param = |id, name: &str, max, default, steps| Param { id, name: name.into(), min: 0.0, max, default, normal_default: 0.25, steps, automatable: true };
    let level = Param { automatable: false, ..param(LEVEL, "Level", 1.0, 0.25, 0) };
    assert_eq!(synth.params(), vec![param(GAIN, "Gain", 2.0, 0.125, 0), param(MODE, "Mode", 4.0, 1.0, 4), level]);
    assert!(copy(&HALF, &[]).params().is_empty(), "a plugin with no controller has none");
}

#[test]
fn a_parameter_change_reaches_the_processor_at_its_frame_and_only_in_its_block() {
    let _module = module();
    let mut synth = copy(&SYNTH, &[]);
    let note = [Note { at: 0, key: 60, vel: 1.0, note_id: 0, touch: Touch::Key }];
    // The gain to its top at frame 10; the mode one past the block's end lands on its last frame;
    // the hidden, read-only and unknown parameters are not sent. Each change is a jump: the value
    // it comes from (0.25 as the controller said) holds to the frame before.
    synth.automate(&[
        Change { id: GAIN, at: 10, value: 1.0 },
        Change { id: HIDDEN, at: 11, value: 1.0 },
        Change { id: LEVEL, at: 12, value: 1.0 },
        Change { id: 99, at: 13, value: 1.0 },
        Change { id: MODE, at: 40, value: 0.5 },
    ]);
    let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
    synth.process(&note, &Transport::default(), &mut l, &mut r);
    assert_eq!((l[9], l[10]), (0.5, 2.0), "the gain changed at its frame");
    assert_eq!(CHANGED.with_borrow(Clone::clone), vec![(GAIN, 9, 0.25), (GAIN, 10, 1.0), (MODE, 30, 0.25), (MODE, 31, 0.5)]);
    synth.process(&[], &Transport::default(), &mut l, &mut r);
    assert!(CHANGED.with_borrow(Vec::is_empty), "a change is for its block only");
}

#[test]
fn a_parameter_changed_more_often_than_its_queue_holds_ends_at_its_last_value() {
    let _module = module();
    let mut synth = copy(&SYNTH, &[]);
    let note = [Note { at: 0, key: 60, vel: 1.0, note_id: 0, touch: Touch::Key }];
    let changes: Vec<Change> = (0..32).map(|at| Change { id: GAIN, at, value: (at + 1) as f32 / 32.0 }).collect();
    synth.automate(&changes);
    let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
    synth.process(&note, &Transport::default(), &mut l, &mut r);
    assert_eq!(CHANGED.with_borrow(|changed| changed.last().copied()), Some((GAIN, 31, 1.0)));
    assert_eq!(l[31], 2.0, "the block ends at the gain last sent");
}

#[test]
fn separate_jumps_past_what_a_queue_holds_keep_their_frames() {
    let _module = module();
    let mut synth = copy(&SYNTH, &[]);
    // Nine jumps three frames apart, two points each: the queue holds sixteen, so the eighth gives
    // way to the ninth, which still jumps from the seventh's value on its own frame.
    let changes: Vec<Change> = (0..9).map(|k| Change { id: GAIN, at: 2 + 3 * k, value: (k + 1) as f32 / 10.0 }).collect();
    synth.automate(&changes);
    let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
    synth.process(&[], &Transport::default(), &mut l, &mut r);
    let value = |k: u32| f64::from((k + 1) as f32 / 10.0);
    let mut expected = vec![];
    let mut was = 0.25;
    for k in (0..7).chain([8]) {
        let at = (2 + 3 * k) as i32;
        expected.extend([(GAIN, at - 1, was), (GAIN, at, value(k))]);
        was = value(k);
    }
    assert_eq!(CHANGED.with_borrow(Clone::clone), expected);
}

#[test]
fn a_second_change_on_a_frame_leaves_the_value_before_it_alone() {
    let _module = module();
    let mut synth = copy(&SYNTH, &[]);
    // Two at frame 10, and two past the end that both land on the last frame.
    synth.automate(&[
        Change { id: GAIN, at: 10, value: 0.5 },
        Change { id: GAIN, at: 10, value: 1.0 },
        Change { id: MODE, at: 40, value: 0.5 },
        Change { id: MODE, at: 50, value: 1.0 },
    ]);
    let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
    synth.process(&[], &Transport::default(), &mut l, &mut r);
    assert_eq!(CHANGED.with_borrow(Clone::clone), vec![(GAIN, 9, 0.25), (GAIN, 10, 1.0), (MODE, 30, 0.25), (MODE, 31, 1.0)]);
}

#[test]
#[cfg(guarded)]
fn a_plugin_whose_controller_crashes_telling_its_parameters_does_not_load() {
    let _module = module();
    let made = load(Path::new("stand.vst3"), &hex(&BROKEN_PARAMS.map(|b| b as std::ffi::c_char)), &[], 48000.0, 512);
    let error = made.err().unwrap();
    assert!(error.contains("was stopped after"), "{error}");
    // The crashed copy is left as it is: nothing lets go of what it holds outside the guard.
    assert!(!BROKEN_RELEASED.load(Ordering::SeqCst));
}
