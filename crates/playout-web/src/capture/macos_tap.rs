//! Cattura dell'audio di altri processi con i "process tap" di Core Audio (macOS 14.2+).
//!
//! WebKit suona l'audio della pagina dai suoi processi ausiliari (WebContent/GPU), che
//! ScreenCaptureKit non vede. Un tap su quei processi ci dà il loro audio e, con
//! `MutedWhenTapped`, lo toglie dalle casse del Mac finché lo stiamo catturando: l'audio
//! della pagina va solo nel nostro mixer.
//!
//! Serve il permesso *Registrazione audio di sistema* (richiesto al primo avvio).

use std::cell::RefCell;
use std::ffi::{CStr, c_void};
use std::mem::size_of;
use std::ptr::NonNull;
use std::sync::Arc;

use anyhow::{Context, bail};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_audio::{
    AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectPropertySelector, CATapDescription, CATapMuteBehavior,
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyFormat,
    kAudioTapPropertyUID,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioFormatFlagIsNonInterleaved,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSString};

use super::FrameSink;

/// Firma della callback di I/O di Core Audio.
type IoBlock = dyn Fn(
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
);

pub struct ProcessTap {
    tap: AudioObjectID,
    device: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    _block: RcBlock<IoBlock>,
}

unsafe impl Send for ProcessTap {}

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Legge una proprietà di dimensione fissa, con un eventuale dato qualificatore.
/// `T` deve essere un tipo "plain old data" (interi, puntatori, struct C).
unsafe fn get_property<T, Q>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    qualifier: Option<&Q>,
) -> Result<T, i32> {
    let mut addr = address(selector);
    // SAFETY: `T` è un tipo C per cui tutti zeri è un valore valido.
    let mut value: T = unsafe { std::mem::zeroed() };
    let mut size = size_of::<T>() as u32;
    let (q_size, q_ptr) = match qualifier {
        Some(q) => (size_of::<Q>() as u32, q as *const Q as *const c_void),
        None => (0, std::ptr::null()),
    };
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut addr),
            q_size,
            q_ptr,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    if status == 0 { Ok(value) } else { Err(status) }
}

/// Oggetto Core Audio del processo `pid` (esiste solo se il processo ha usato l'audio).
fn process_object(pid: u32) -> Option<AudioObjectID> {
    let pid = pid as i32;
    let id: AudioObjectID = unsafe {
        get_property(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyTranslatePIDToProcessObject,
            Some(&pid),
        )
    }
    .ok()?;
    (id != 0).then_some(id)
}

/// Le chiavi del dizionario sono costanti C ASCII dell'SDK.
fn cf(key: &CStr) -> CFRetained<CFString> {
    CFString::from_str(&key.to_string_lossy())
}

impl ProcessTap {
    /// Avvia un tap stereo sui processi `pids`. Restituisce `Ok(None)` se nessuno dei
    /// processi ha ancora un oggetto audio (non ha mai suonato).
    pub fn start(pids: &[u32], sink: Arc<dyn FrameSink>) -> anyhow::Result<Option<Self>> {
        let objects: Vec<AudioObjectID> = pids.iter().filter_map(|&p| process_object(p)).collect();
        tracing::info!(?pids, ?objects, "processi audio per il tap");
        if objects.is_empty() {
            return Ok(None);
        }

        unsafe {
            let numbers: Vec<Retained<NSNumber>> =
                objects.iter().map(|&o| NSNumber::new_u32(o)).collect();
            let list = NSArray::from_retained_slice(&numbers);
            let desc =
                CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &list);
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
            desc.setName(&NSString::from_str("Playout web audio"));

            let mut tap: AudioObjectID = 0;
            let status = AudioHardwareCreateProcessTap(Some(&desc), &mut tap);
            if status != 0 {
                bail!("creazione del process tap: OSStatus {status}");
            }

            let result = Self::start_device(tap, sink);
            if result.is_err() {
                AudioHardwareDestroyProcessTap(tap);
            }
            result.map(Some)
        }
    }

    unsafe fn start_device(tap: AudioObjectID, sink: Arc<dyn FrameSink>) -> anyhow::Result<Self> {
        unsafe {
            let uid_ptr: usize = get_property::<usize, ()>(tap, kAudioTapPropertyUID, None)
                .map_err(|s| anyhow::anyhow!("UID del tap: OSStatus {s}"))?;
            let tap_uid = CFRetained::from_raw(
                NonNull::new(uid_ptr as *mut CFString).context("UID del tap nullo")?,
            );
            let format: AudioStreamBasicDescription =
                get_property::<_, ()>(tap, kAudioTapPropertyFormat, None)
                    .map_err(|s| anyhow::anyhow!("formato del tap: OSStatus {s}"))?;
            let channels = format.mChannelsPerFrame.max(1);
            let rate = format.mSampleRate as u32;
            let interleaved = format.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0;
            tracing::info!(rate, channels, interleaved, "formato del tap");

            // Dispositivo aggregato privato che contiene solo il tap.
            let yes: &CFType = CFBoolean::new(true);
            let sub_tap = CFDictionary::<CFString, CFType>::from_slices(
                &[
                    &cf(kAudioSubTapUIDKey),
                    &cf(kAudioSubTapDriftCompensationKey),
                ],
                &[&tap_uid, yes],
            );
            let taps = CFArray::from_objects(&[&*sub_tap]);
            let name = CFString::from_static_str("Playout web tap");
            let uid = CFString::from_str(&format!("playout-web-tap-{}-{tap}", std::process::id()));
            let desc = CFDictionary::<CFString, CFType>::from_slices(
                &[
                    &cf(kAudioAggregateDeviceNameKey),
                    &cf(kAudioAggregateDeviceUIDKey),
                    &cf(kAudioAggregateDeviceIsPrivateKey),
                    &cf(kAudioAggregateDeviceTapAutoStartKey),
                    &cf(kAudioAggregateDeviceTapListKey),
                ],
                &[&name, &uid, yes, yes, &taps],
            );

            let mut device: AudioObjectID = 0;
            let status =
                AudioHardwareCreateAggregateDevice(desc.as_opaque(), NonNull::from(&mut device));
            if status != 0 {
                bail!("creazione del dispositivo aggregato: OSStatus {status}");
            }

            // Buffer per l'interleaving, allocato una volta: niente allocazioni nel
            // thread audio a regime.
            let scratch = RefCell::new(Vec::<f32>::new());
            let block = RcBlock::new(
                move |_now: NonNull<AudioTimeStamp>,
                      input: NonNull<AudioBufferList>,
                      _in_time: NonNull<AudioTimeStamp>,
                      _output: NonNull<AudioBufferList>,
                      _out_time: NonNull<AudioTimeStamp>| {
                    deliver(&*sink, input, channels, rate, interleaved, &scratch);
                },
            );
            let mut proc_id: AudioDeviceIOProcID = None;
            let status = AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut proc_id),
                device,
                None,
                &*block as *const _ as *mut _,
            );
            if status != 0 {
                AudioHardwareDestroyAggregateDevice(device);
                bail!("IOProc del tap: OSStatus {status}");
            }
            let status = AudioDeviceStart(device, proc_id);
            if status != 0 {
                AudioDeviceDestroyIOProcID(device, proc_id);
                AudioHardwareDestroyAggregateDevice(device);
                bail!("avvio del tap: OSStatus {status}");
            }
            Ok(Self {
                tap,
                device,
                proc_id,
                _block: block,
            })
        }
    }
}

/// Passa al sink i campioni del tap, interleaved.
fn deliver(
    sink: &dyn FrameSink,
    input: NonNull<AudioBufferList>,
    channels: u32,
    rate: u32,
    interleaved: bool,
    scratch: &RefCell<Vec<f32>>,
) {
    // SAFETY: Core Audio passa una lista valida di `mNumberBuffers` buffer contigui di f32.
    let buffers = unsafe {
        let list = input.as_ptr();
        std::slice::from_raw_parts((*list).mBuffers.as_ptr(), (*list).mNumberBuffers as usize)
    };
    let samples = |b: &AudioBuffer| -> &[f32] {
        if b.mData.is_null() {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4) }
    };
    match buffers {
        [] => {}
        [only] => sink.on_audio(samples(only), if interleaved { channels } else { 1 }, rate),
        planar => {
            let n = planar.len();
            let frames = planar.iter().map(|b| samples(b).len()).min().unwrap_or(0);
            let mut out = scratch.borrow_mut();
            out.clear();
            out.resize(frames * n, 0.0);
            for (c, b) in planar.iter().enumerate() {
                for (i, &v) in samples(b)[..frames].iter().enumerate() {
                    out[i * n + c] = v;
                }
            }
            sink.on_audio(&out, n as u32, rate);
        }
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.device, self.proc_id);
            AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            AudioHardwareDestroyAggregateDevice(self.device);
            AudioHardwareDestroyProcessTap(self.tap);
        }
    }
}
