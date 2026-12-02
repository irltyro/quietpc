use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use crate::config::RgbConfig;
use crate::openrgb::{OpenRgb, RgbReport};

#[derive(Debug)]
pub enum RgbJob {
    Off { exclude: Vec<String> },
    Restore { profile: String },
    SaveBaseline { profile: String },
}

#[derive(Debug)]
pub enum RgbResult {
    Off(RgbReport),
    Restored(Result<(), String>),
    Baseline(Result<(), String>),
}

pub struct RgbWorker {
    tx: Sender<RgbJob>,
    rx: Receiver<RgbResult>,
}

impl RgbWorker {
    pub fn new(config: RgbConfig, state_dir: std::path::PathBuf) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<RgbJob>();
        let (res_tx, res_rx) = mpsc::channel::<RgbResult>();
        thread::Builder::new()
            .name("quietpc-rgb".into())
            .spawn(move || {
                let openrgb = OpenRgb::new(&config, &state_dir);
                if openrgb.binary().is_none() {
                    log::warn!("OpenRGB не найден; RGB-часть будет недоступна");
                }
                while let Ok(job) = job_rx.recv() {
                    match job {
                        RgbJob::Off { exclude } => {
                            if openrgb.binary().is_none() {
                                let report = RgbReport {
                                    error: Some("OpenRGB не найден".into()),
                                    ..Default::default()
                                };
                                let _ = res_tx.send(RgbResult::Off(report));
                                continue;
                            }
                            let report = openrgb.apply_off(&exclude);
                            let _ = res_tx.send(RgbResult::Off(report));
                        }
                        RgbJob::Restore { profile } => {
                            let result =
                                openrgb.restore_profile(&profile).map_err(|e| e.to_string());
                            let _ = res_tx.send(RgbResult::Restored(result));
                        }
                        RgbJob::SaveBaseline { profile } => {
                            let result = openrgb.save_profile(&profile).map_err(|e| e.to_string());
                            let _ = res_tx.send(RgbResult::Baseline(result));
                        }
                    }
                }
            })
            .expect("не удалось запустить RGB-поток");
        Self {
            tx: job_tx,
            rx: res_rx,
        }
    }

    pub fn send(&self, job: RgbJob) -> bool {
        self.tx.send(job).is_ok()
    }

    pub fn try_recv(&self) -> Option<RgbResult> {
        self.rx.try_recv().ok()
    }
}
