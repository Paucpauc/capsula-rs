//! Keep ownership of Media and Store in the agent loop. Never expose arbitrary tools.
use super::*;
use std::sync::{
    OnceLock,
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};
type Response = SyncSender<Value>;
struct Call {
    name: String,
    args: Value,
    reply: Response,
    at: Instant,
}
static BUS: OnceLock<SyncSender<Call>> = OnceLock::new();
pub(super) static RELOAD_COMMANDS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(crate) static RESET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) fn call(name: &str, args: Value) -> Result<Value, &'static str> {
    if !matches!(
        name,
        "state"
            | "schedule"
            | "memory"
            | "set_volume"
            | "control_player"
            | "play_radio"
            | "play_my_wave"
            | "remember"
            | "forget"
            | "save_note"
            | "delete_note"
    ) {
        return Err("Неизвестная команда");
    }
    let (tx, rx) = mpsc::sync_channel(1);
    BUS.get()
        .ok_or("Агент недоступен")?
        .try_send(Call {
            name: name.into(),
            args,
            reply: tx,
            at: Instant::now(),
        })
        .map_err(|_| "Агент занят")?;
    let answer = rx
        .recv_timeout(secs(35))
        .map_err(|_| "Нет ответа от агента")?;
    if answer.get("error").is_some() {
        return Err("Команда не выполнена. Проверьте параметры и доступность источника.");
    }
    Ok(answer)
}
pub struct Bridge {
    calls: Receiver<Call>,
    pending: Vec<(Receiver<tools::Results>, Response)>,
}
impl Bridge {
    pub fn new() -> Self {
        let (tx, calls) = mpsc::sync_channel(4);
        let _ = BUS.set(tx);
        Self {
            calls,
            pending: vec![],
        }
    }
    pub fn tick(&mut self, a: &mut Agent) {
        if RESET.swap(false, Ordering::Relaxed) {
            a.parked = None;
        }
        if RELOAD_COMMANDS.swap(false, Ordering::Relaxed) {
            a.worker = None;
            a.frames = 0;
            a.retry = Instant::now();
        }
        self.pending.retain(|(rx, tx)| {
            match rx.try_recv() {
                Ok(mut v) => {
                    if let Some((_, name, mut answer)) = v.pop() {
                        a.apply_result(&name, &mut answer);
                        let _ = tx.try_send(answer);
                    }
                }
                Err(TryRecvError::Empty) => return true,
                _ => {}
            }
            false
        });
        let Ok(Call {
            name,
            args,
            reply,
            at,
        }) = self.calls.try_recv()
        else {
            return;
        };
        if at.elapsed() > secs(3) {
            return;
        }
        match name.as_str() {
            "schedule" => {
                let _ = reply.try_send(a.data.schedule(&profile::current().devices));
            }
            "memory" => {
                let _ = reply.try_send(a.data.snapshot());
            }
            "state" => {
                let track = a.media.track.clone();
                let mode = a.mode;
                std::thread::spawn(move || {
                    let mut info = media::current_track(track.as_ref());
                    info["mode"] = json!(mode);
                    info["output"] = hardware::audio_output();
                    info["volume"] = json!(hardware::volume());
                    let _ = reply.try_send(info);
                });
            }
            _ => {
                if self.pending.len() >= 4 || !tools::valid(&name, &args) {
                    let _ = reply.try_send(err("busy"));
                    return;
                }
                if matches!(
                    name.as_str(),
                    "remember" | "forget" | "save_note" | "delete_note"
                ) {
                    a.parked = None;
                }
                let calls = vec![json!({"name":name,"call_id":"web","arguments":args.to_string()})];
                self.pending.push((
                    tools::dispatch(calls, &mut a.media, &mut a.data, &mut a.save),
                    reply,
                ));
            }
        }
    }
}
