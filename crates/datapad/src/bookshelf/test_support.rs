//! Shared test fake for the bookshelf modules.

use std::collections::VecDeque;

use crate::sysops::SystemOps;

/// One scripted poll: (app, ctx, view); volumd answers from `storage`.
#[derive(Default)]
pub(super) struct Mgr {
    pub(super) polls: VecDeque<(&'static str, String, &'static str)>,
    pub(super) cur: (&'static str, String, &'static str),
    pub(super) storage_back: bool,
    pub(super) sets: Vec<String>,
    pub(super) gets: usize,
}

impl SystemOps for Mgr {
    fn lipc_set(&mut self, p: &str, k: &str, v: &str) -> Result<(), String> {
        self.sets.push(format!("{p} {k} {v}"));
        Ok(())
    }
    fn lipc_get(&mut self, p: &str, k: &str) -> Result<String, String> {
        if p == crate::relaunch::VOLUMD {
            return Ok(match (k, self.storage_back) {
                ("driveModeState", true) => "0",
                ("driveModeState", false) => "1",
                _ => "1",
            }
            .into());
        }
        if k == "activeApp" {
            self.gets += 1;
            if let Some(c) = self.polls.pop_front() {
                self.cur = c;
            }
        }
        Ok(match k {
            "activeApp" => self.cur.0.to_string(),
            "activeContext" => self.cur.1.clone(),
            _ => self.cur.2.to_string(),
        })
    }
    fn killall(&mut self, _: &str, _: &str) -> Result<(), String> {
        Err("no".into())
    }
    fn fb_save(&mut self) -> Result<(), String> {
        Err("no".into())
    }
    fn fb_restore(&mut self) -> Result<(), String> {
        Err("no".into())
    }
    fn fbink_full(&mut self) -> Result<(), String> {
        Err("no".into())
    }
    fn grab(&mut self, _: bool) -> Result<(), String> {
        Err("no".into())
    }
    fn light_snapshot_write(&mut self, _: u8) -> Result<(), String> {
        Err("no".into())
    }
    fn light_snapshot_read(&mut self) -> Option<u8> {
        None
    }
    fn light_snapshot_remove(&mut self) -> Result<(), String> {
        Err("no".into())
    }
    fn backlight_off(&mut self) -> Result<(), String> {
        Err("no".into())
    }
    fn suspend(&mut self) -> Result<(), String> {
        Err("no".into())
    }
    fn wifi_driver_loaded(&mut self) -> bool {
        true
    }
}
