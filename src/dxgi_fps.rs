use std::{
    collections::HashMap,
    io,
    mem::{offset_of, size_of},
    sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex},
    thread::{self, JoinHandle},
};
use windows::{
    core::{GUID, PCWSTR, PWSTR},
    Win32::System::{Diagnostics::Etw::*, Performance::QueryPerformanceFrequency},
};

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const MAX_CHAINS: usize = 64;

#[derive(Default)]
struct Chain {
    last: i64,
    ticks: i64,
    intervals: u32,
}

#[derive(Default)]
struct Frames {
    pending: HashMap<u32, (u16, u64, i64)>,
    chains: HashMap<u64, Chain>,
}

struct Consumer {
    pid: u32,
    frequency: i64,
    frames: Mutex<Frames>,
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let record = &*record;
    let state = &*record.UserContext.cast::<Consumer>();
    let header = &record.EventHeader;
    if header.ProviderId != DXGI || header.ProcessId != state.pid || record.UserData.is_null() {
        return;
    }
    let id = header.EventDescriptor.Id;
    // The analytic and logging channels use different IDs for swap-chain Present.
    if !matches!(id, 42 | 43 | 178 | 179) {
        return;
    }
    let data = std::slice::from_raw_parts(record.UserData.cast::<u8>(), usize::from(record.UserDataLength));
    let Ok(mut frames) = state.frames.lock() else { return };
    if matches!(id, 42 | 178) {
        frames.pending.remove(&header.ThreadId);
        let pointer = if u32::from(header.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 { 4 } else { 8 };
        let flags_offset = pointer + if id == 178 { 4 } else { 0 };
        let (Some(address), Some(flags)) = (data.get(..pointer), data.get(flags_offset..flags_offset + 4)) else { return };
        let flags = u32::from_le_bytes(flags.try_into().unwrap());
        const DXGI_PRESENT_TEST: u32 = 1;
        if flags & DXGI_PRESENT_TEST == 0 && frames.pending.len() < MAX_CHAINS {
            let mut chain = [0; 8];
            chain[..pointer].copy_from_slice(address);
            frames.pending.insert(header.ThreadId, (id + 1, u64::from_le_bytes(chain), header.TimeStamp));
        }
    } else if let Some((_, chain_id, now)) = frames.pending.get(&header.ThreadId).copied()
        .filter(|&(end_id, _, _)| end_id == id)
    {
        frames.pending.remove(&header.ThreadId);
        // S_OK excludes failed, occluded and test presentations.
        if data.get(..4) != Some(&[0, 0, 0, 0]) || now <= 0 {
            return;
        }
        if frames.chains.len() >= MAX_CHAINS && !frames.chains.contains_key(&chain_id) {
            if let Some((&oldest, _)) = frames.chains.iter().min_by_key(|(_, chain)| chain.last) {
                frames.chains.remove(&oldest);
            }
        }
        let chain = frames.chains.entry(chain_id).or_default();
        let dt = now - chain.last;
        if chain.last > 0 && (1..=state.frequency * 5).contains(&dt) && chain.intervals < 4096 {
            chain.ticks += dt;
            chain.intervals += 1;
        }
        chain.last = now;
    }
}

#[repr(C)]
struct TraceBuffer {
    properties: EVENT_TRACE_PROPERTIES,
    name: [u16; 96],
}

struct Session {
    control: CONTROLTRACE_HANDLE,
    buffer: TraceBuffer,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = ControlTraceW(self.control, PCWSTR::null(), &mut self.buffer.properties, EVENT_TRACE_CONTROL_STOP);
        }
    }
}

pub struct Capture {
    session: Option<Session>,
    state: Arc<Consumer>,
    worker: Option<JoinHandle<()>>,
}

impl Capture {
    pub fn start(pid: u32) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!("WindowIsland-DXGI-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let mut buffer = TraceBuffer { properties: Default::default(), name: [0; 96] };
        let mut trace_name = [0u16; 96];
        for (out, ch) in trace_name.iter_mut().zip(name.encode_utf16()) { *out = ch; }
        let props = &mut buffer.properties;
        props.Wnode.BufferSize = size_of::<TraceBuffer>() as u32;
        props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        props.Wnode.ClientContext = 1; // QPC timestamps
        props.LoggerNameOffset = offset_of!(TraceBuffer, name) as u32;
        props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING;
        props.BufferSize = 32;
        props.MinimumBuffers = 4;
        props.MaximumBuffers = 16;
        props.FlushTimer = 1;

        let mut frequency = 0;
        unsafe { QueryPerformanceFrequency(&mut frequency) }.map_err(io::Error::other)?;
        let mut control = CONTROLTRACE_HANDLE::default();
        let result = unsafe { StartTraceW(&mut control, PCWSTR(trace_name.as_ptr()), props) };
        if result.0 != 0 { return Err(io::Error::from_raw_os_error(result.0 as i32)); }
        let session = Session { control, buffer };
        let mut filter = EVENT_FILTER_DESCRIPTOR {
            Ptr: (&pid as *const u32) as u64,
            Size: size_of::<u32>() as u32,
            Type: EVENT_FILTER_TYPE_PID,
        };
        let params = ENABLE_TRACE_PARAMETERS {
            Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
            EnableFilterDesc: &mut filter,
            FilterDescCount: 1,
            ..Default::default()
        };
        let result = unsafe {
            EnableTraceEx2(control, &DXGI, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, 0xff,
                0x4000_0000_0000_0002, 0, 1500, Some(&params))
        };
        if result.0 != 0 { return Err(io::Error::from_raw_os_error(result.0 as i32)); }

        let state = Arc::new(Consumer { pid, frequency, frames: Mutex::default() });
        let mut log = EVENT_TRACE_LOGFILEW {
            LoggerName: PWSTR(trace_name.as_mut_ptr()),
            Anonymous1: EVENT_TRACE_LOGFILEW_0 { ProcessTraceMode:
                PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP },
            Anonymous2: EVENT_TRACE_LOGFILEW_1 { EventRecordCallback: Some(on_event) },
            Context: Arc::as_ptr(&state).cast_mut().cast(),
            ..Default::default()
        };
        let trace = unsafe { OpenTraceW(&mut log) };
        if trace.Value == u64::MAX { return Err(io::Error::last_os_error()); }
        let keep_alive = Arc::clone(&state);
        let worker = thread::Builder::new().name("island-dxgi-fps".into()).spawn(move || {
            unsafe {
                let _ = ProcessTrace(&[trace], None, None);
                let _ = CloseTrace(trace);
            }
            drop(keep_alive);
        });
        match worker {
            Ok(worker) => Ok(Self { session: Some(session), state, worker: Some(worker) }),
            Err(error) => {
                unsafe { let _ = CloseTrace(trace); }
                Err(error)
            }
        }
    }

    pub fn sample(&self) -> Option<f64> {
        let mut frames = self.state.frames.lock().ok()?;
        frames.chains.values_mut()
            .map(|chain| (std::mem::take(&mut chain.intervals), std::mem::take(&mut chain.ticks)))
            .max_by_key(|&(intervals, _)| intervals)
            .filter(|&(_, ticks)| ticks > 0)
            .map(|(intervals, ticks)| f64::from(intervals) * self.state.frequency as f64 / ticks as f64)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.session.take();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}
