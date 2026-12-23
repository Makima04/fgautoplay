use super::*;
use reqwest::blocking::Client;
use std::{
    thread,
    time::{Duration, Instant},
};

struct Api<'a> {
    instance: Option<&'a str>,
    client: Client,
    url: String,
    token: String,
    profile: &'a Profile,
}

impl Api<'_> {
    fn post(&self, route: &str) -> reqwest::blocking::RequestBuilder {
        let request = self
            .client
            .post(format!("{}/api/{route}", self.url))
            .bearer_auth(&self.token)
            .header("x-fgo-profile", &self.profile.key);
        match self.instance {
            Some(id) => request.header("x-fgo-instance", id),
            None => request,
        }
    }
}

pub struct Progress<'a> {
    api: &'a Api<'a>,
    pub job: Job,
    pub done: u32,
    phase: &'static str,
    ap_committed: bool,
    last: Instant,
    started: Instant,
}

impl Progress<'_> {
    fn send(
        &mut self,
        state: Update,
        reason: Option<String>,
        phase: Option<&str>,
        ap_committed: Option<bool>,
    ) -> Result<()> {
        let before = Instant::now();
        self.api
            .post("report")
            .json(&Report {
                id: self.job.id,
                lease: self.job.lease,
                done: self.done,
                state,
                reason: reason.map(|r| sanitize_review_reason(&r)),
                phase: phase.map(str::to_owned),
                ap_committed,
            })
            .send()?
            .error_for_status()?;
        self.last = before;
        Ok(())
    }

    pub fn set_phase(&mut self, phase: &'static str) -> Result<()> {
        if self.ap_committed {
            return Ok(());
        }
        self.send(Update::Running, None, Some(phase), None)?;
        self.phase = phase;
        Ok(())
    }

    /// Write-ahead fence: returns `Ok(())` only after the server persists `ap_committed=true`.
    pub fn commit_sortie(&mut self) -> Result<()> {
        self.send(Update::Running, None, Some("sortie"), Some(true))?;
        self.phase = "sortie";
        self.ap_committed = true;
        Ok(())
    }

    pub fn heartbeat(&mut self) -> Result<()> {
        if self.started.elapsed() >= Duration::from_secs(3600) {
            return Err("Order exceeded one hour".into());
        }
        if self.last.elapsed() >= Duration::from_secs(10) {
            self.send(Update::Running, None, None, None)?;
        }
        Ok(())
    }

    pub fn advance(&mut self, done: u32) -> Result<()> {
        if done == self.done {
            return self.heartbeat();
        }
        if done != self.done + 1 || done > self.job.runs {
            return Err("Unexpected clear counter".into());
        }
        self.done = done;
        self.ap_committed = false;
        self.phase = "navigate";
        self.send(Update::Running, None, Some("navigate"), Some(false))?;
        println!("{} {}/{}", self.job.id, done, self.job.runs);
        Ok(())
    }

    fn execute(&mut self) -> Result<()> {
        if !(1..=3).contains(&self.job.runs) || self.done >= self.job.runs {
            return Err("Invalid run count".into());
        }
        self.set_phase("boot")?;
        let profile = self.api.profile;
        let resolved = match (&profile.pool, self.api.instance, &self.job.assignment) {
            (Some(_), Some(slot), Some(binding)) => {
                // Each order uses the latest local authorization list. Never
                // accept a different device, quest or AP policy mid-session.
                let current = Profile::load()?;
                if current.key != profile.key {
                    return Err("Pool configuration changed. Restart the client.".into());
                }
                let pool = current.pool.ok_or("Missing local pool")?;
                Some(pool.resolve(slot, binding)?)
            }
            (None, None, None) => None,
            _ => return Err("Unexpected assignment".into()),
        };
        if profile.is_live() {
            let config = resolved
                .as_ref()
                .or(profile.live.as_ref())
                .ok_or("Missing live config")?;
            super::live::farm(config, self)?;
        } else {
            for done in (self.done + 1)..=self.job.runs {
                thread::sleep(Duration::from_secs(2));
                self.advance(done)?;
            }
        }
        if self.done != self.job.runs {
            return Err("Missing clears".into());
        }
        self.send(Update::Completed, None, Some("completed"), Some(false))
    }
}

pub fn run(addr: SocketAddrV4, profile: Profile) -> Result<()> {
    let _lock = if profile.is_live() {
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(env::temp_dir().join("fgo-dispatch-live.lock"))?;
        file.try_lock()
            .map_err(|_| "A live Worker already owns this host")?;
        Some(file)
    } else {
        None
    };
    if let Some(pool) = &profile.pool {
        // The host lock outlives both controller threads. No emulator is
        // started until its own thread has acquired a matching lease.
        thread::scope(|scope| {
            let mut workers = Vec::new();
            for slot in &pool.instances {
                let name = slot.name.as_str();
                let config = &profile;
                workers.push(scope.spawn(move || {
                    let result = poll(addr, config, Some(name));
                    if let Err(e) = &result {
                        eprintln!("Worker {name} stopped: {e}");
                    }
                    result
                }));
            }
            for handle in workers {
                handle.join().map_err(|_| "Instance thread stopped")??;
            }
            Ok(())
        })
    } else {
        poll(addr, &profile, None)
    }
}

fn poll(addr: SocketAddrV4, profile: &Profile, instance: Option<&str>) -> Result<()> {
    let api = Api {
        client: Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?,
        url: format!("http://{addr}"),
        token: token()?,
        profile,
        instance,
    };
    loop {
        let response = match api.post("claim").send() {
            Ok(r) => r.error_for_status()?,
            Err(_) => {
                eprintln!("Waiting for local dispatch service");
                thread::sleep(Duration::from_secs(3));
                continue;
            }
        };
        let Some(job) = response.json::<Option<Job>>()? else {
            thread::sleep(Duration::from_secs(1));
            continue;
        };
        println!("Claimed {} on {}", job.id, instance.unwrap_or("single"));
        let initial_done = job.done;
        let mut progress = Progress {
            api: &api,
            job,
            done: initial_done,
            phase: "boot",
            ap_committed: false,
            last: Instant::now(),
            started: Instant::now(),
        };
        if let Err(err) = progress.execute() {
            let reason = sanitize_review_reason(&err.to_string());
            let _ = progress.send(Update::Review, Some(reason), None, None);
            eprintln!("Check order {} before release: {err}", progress.job.id);
            if instance.is_none() {
                return Err(err);
            }
            // The review lease blocks this slot until an operator releases it.
            // Even if the report failed the active lease will expire into review.
            thread::sleep(Duration::from_secs(1));
        }
    }
}
