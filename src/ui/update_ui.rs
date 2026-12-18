//! "Update available" bar: checks GitHub for a newer release, downloads
//! and builds it, and restarts into it (see `crate::update`).
//!
//! This is a child module of `app`, so it can reach `FrontierApp`'s fields.

use super::*;
use crate::update::{self, Prepared, Release};
use gpui::PromptLevel;
use std::time::Duration;

/// First automatic check after launch, then this often while the app runs.
const FIRST_CHECK: Duration = Duration::from_secs(5);
const RECHECK: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Default)]
pub(super) enum UpdateState {
    #[default]
    Idle,
    Checking,
    Available(Arc<Release>),
    Working { release: Arc<Release>, step: String, cancel: update::Cancel },
    Ready { release: Arc<Release>, prepared: Arc<Prepared> },
    Failed { release: Arc<Release>, message: String },
}

pub(super) struct Updates {
    pub(super) state: UpdateState,
    /// Bar closed with "Later" (until a newer release or a manual check).
    pub(super) hidden: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self { state: UpdateState::Idle, hidden: false }
    }
}

enum Msg {
    Step(String),
    Done(anyhow::Result<Prepared>),
}

impl FrontierApp {
    /// Check now and then every few hours (unless FRONTIERSCAN_NO_UPDATE_CHECK is set).
    pub fn start_update_checks(&mut self, cx: &mut Context<Self>) {
        update::clean_up_after_update();
        if !update::auto_check_enabled() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut wait = FIRST_CHECK;
            loop {
                cx.background_executor().timer(wait).await;
                if this.update(cx, |this, cx| this.check_for_updates(false, cx)).is_err() {
                    break;
                }
                wait = RECHECK;
            }
        })
        .detach();
    }

    /// `manual`: from the menu, so report "up to date" and errors too.
    pub(super) fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        match self.updates.state {
            UpdateState::Working { .. } | UpdateState::Ready { .. } | UpdateState::Checking => {
                if manual {
                    self.updates.hidden = false;
                    cx.notify();
                }
                return;
            }
            UpdateState::Idle | UpdateState::Available(_) | UpdateState::Failed { .. } => {}
        }
        let previous = std::mem::replace(&mut self.updates.state, UpdateState::Checking);
        let known = match &previous {
            UpdateState::Available(r) | UpdateState::Failed { release: r, .. } => Some(r.tag_name.clone()),
            _ => None,
        };
        if manual {
            self.set_status("Checking for updates…");
            cx.notify();
        }
        let task = cx.background_executor().spawn(async move { update::latest_release() });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(Some(r)) if r.is_newer() => {
                        // A bar dismissed with "Later" stays hidden on the
                        // automatic re-checks, until a newer release shows up.
                        if manual || known.as_deref() != Some(r.tag_name.as_str()) {
                            this.updates.hidden = false;
                        }
                        this.updates.state = UpdateState::Available(Arc::new(r));
                    }
                    Ok(_) => {
                        this.updates.state = UpdateState::Idle;
                        if manual {
                            this.set_status(format!("frontierscan {} is up to date", update::current_version()));
                        }
                    }
                    Err(e) => {
                        // Keep showing what was known; only a manual check complains.
                        this.updates.state = match previous {
                            UpdateState::Checking => UpdateState::Idle,
                            p => p,
                        };
                        if manual {
                            this.set_status(format!("Couldn't check for updates: {e:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_update(&mut self, cx: &mut Context<Self>) {
        let release = match &self.updates.state {
            UpdateState::Available(r) | UpdateState::Failed { release: r, .. } => r.clone(),
            _ => return,
        };
        let cancel = update::Cancel::default();
        self.updates.state = UpdateState::Working { release: release.clone(), step: "Starting".into(), cancel: cancel.clone() };
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Msg>();
        let rel = release.clone();
        std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                let progress = tx.clone();
                let res = update::prepare(&rel, &cancel, move |s| {
                    let _ = progress.unbounded_send(Msg::Step(s));
                });
                let _ = tx.unbounded_send(Msg::Done(res));
            })
            .ok();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(msg) = rx.next().await {
                let done = matches!(msg, Msg::Done(_));
                let alive = this
                    .update(cx, |this, cx| {
                        match msg {
                            Msg::Step(s) => {
                                if let UpdateState::Working { step, .. } = &mut this.updates.state {
                                    *step = s;
                                }
                            }
                            Msg::Done(Ok(prepared)) => {
                                this.updates.state = UpdateState::Ready { release: release.clone(), prepared: Arc::new(prepared) };
                                this.updates.hidden = false;
                            }
                            Msg::Done(Err(e)) if update::is_cancelled(&e) => {
                                this.updates.state = UpdateState::Available(release.clone());
                            }
                            Msg::Done(Err(e)) => {
                                this.updates.state = UpdateState::Failed { release: release.clone(), message: format!("{e:#}") };
                                this.updates.hidden = false;
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if done || !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_update(&mut self, cx: &mut Context<Self>) {
        if let UpdateState::Working { cancel, step, .. } = &mut self.updates.state {
            cancel.cancel();
            *step = "Cancelling".into();
            cx.notify();
        }
    }

    /// Quit and start the new version (already confirmed in the popup).
    fn restart_into_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Ready { prepared, .. } = &self.updates.state else { return };
        match update::relaunch(prepared) {
            Ok(()) => cx.quit(),
            Err(e) => {
                self.set_status(format!("{e:#}"));
                cx.notify();
            }
        }
    }

    /// The popup behind the bar's link: what to do about the update.
    fn update_popup(&mut self, cx: &mut Context<Self>) {
        let Some(win) = self.window else { return };
        let current = update::current_version();
        let (level, message, detail, choices) = match &self.updates.state {
            UpdateState::Available(r) => (
                PromptLevel::Info,
                format!("frontierscan {} is available", r.tag_name),
                format!(
                    "You have {current}. {}",
                    if update::uses_prebuilt(r) {
                        "It downloads in the background while you keep working."
                    } else {
                        "It's downloaded and built in the background while you keep working."
                    }
                ),
                vec![("Update Now", Choice::Update), ("What's New", Choice::Notes), ("Later", Choice::Later)],
            ),
            UpdateState::Ready { release, prepared } => {
                let mut detail = match &**prepared {
                    Prepared::Installed { app } => format!("Installed to {}.", tilde(app)),
                    Prepared::Installer { .. } => "The installer runs when frontierscan restarts.".into(),
                };
                if !self.frames.is_empty() {
                    detail += " Restarting closes the photos that are open now. Save them as a catalogue first if you want to keep their settings.";
                }
                (
                    PromptLevel::Info,
                    format!("frontierscan {} is ready", release.tag_name),
                    detail,
                    vec![("Restart Now", Choice::Restart), ("Later", Choice::Later)],
                )
            }
            UpdateState::Failed { release, message } => (
                PromptLevel::Warning,
                format!("Couldn't update to {}", release.tag_name),
                message.clone(),
                vec![("Try Again", Choice::Update), ("Show Log", Choice::Log), ("Later", Choice::Later)],
            ),
            _ => return,
        };
        cx.spawn(async move |this, cx| {
            let labels: Vec<&str> = choices.iter().map(|(l, _)| *l).collect();
            let Some(i) = catalog_ui::ask(cx, win, level, &message, &detail, &labels).await else { return };
            let Some(&(_, choice)) = choices.get(i) else { return };
            this.update(cx, |this, cx| {
                match choice {
                    Choice::Update => this.start_update(cx),
                    Choice::Restart => this.restart_into_update(cx),
                    Choice::Notes => {
                        if let UpdateState::Available(r) | UpdateState::Failed { release: r, .. } = &this.updates.state {
                            cx.open_url(&r.html_url);
                        }
                    }
                    Choice::Log => cx.reveal_path(&update::log_path()),
                    // Hide the bar until a newer release or "Check for Updates…".
                    Choice::Later => this.updates.hidden = true,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Slim bar along the bottom of the window; `None` when there's nothing to show.
    pub(super) fn update_bar(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        if self.updates.hidden {
            return None;
        }
        let link = |id: &'static str, text: String| {
            div()
                .id(id)
                .flex_none()
                .cursor_pointer()
                .text_color(t::accent())
                .hover(|s| s.underline())
                .child(text)
        };
        let muted = |text: String| {
            div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(t::text_muted()).child(text)
        };
        let popup = cx.listener(|this, _, _, cx| this.update_popup(cx));
        let (dot, children): (gpui::Rgba, Vec<gpui::AnyElement>) = match &self.updates.state {
            UpdateState::Idle | UpdateState::Checking => return None,
            UpdateState::Available(r) => (
                t::accent(),
                vec![
                    link("update-link", "Update available".into()).on_click(popup).into_any_element(),
                    muted(format!("frontierscan {}", r.tag_name)).into_any_element(),
                ],
            ),
            UpdateState::Working { release, step, .. } => (
                t::accent(),
                vec![
                    muted(format!("Updating to {} · {step}…", release.tag_name)).into_any_element(),
                    link("update-cancel", "Cancel".into())
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_update(cx)))
                        .into_any_element(),
                ],
            ),
            UpdateState::Ready { release, .. } => (
                rgb_ok(),
                vec![
                    link("update-link", "Restart to update".into()).on_click(popup).into_any_element(),
                    muted(format!("frontierscan {} is ready", release.tag_name)).into_any_element(),
                ],
            ),
            UpdateState::Failed { release, message } => (
                t::danger(),
                vec![
                    link("update-link", "Update failed".into()).on_click(popup).into_any_element(),
                    muted(format!("{}: {message}", release.tag_name)).into_any_element(),
                ],
            ),
        };
        Some(
            div()
                .id("update-bar")
                .flex_none()
                .h(px(30.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(14.0))
                .bg(t::panel())
                .border_t_1()
                .border_color(t::border())
                .text_size(px(11.5))
                .child(div().flex_none().size(px(6.0)).rounded(px(3.0)).bg(dot))
                .children(children),
        )
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Update,
    Notes,
    Restart,
    Log,
    Later,
}

/// Success colour for the "ready" dot.
fn rgb_ok() -> gpui::Rgba {
    gpui::rgb(0x7cc58a)
}

/// `/Users/me/Applications/x.app` → `~/Applications/x.app`
fn tilde(p: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(std::path::Path::to_path_buf)) {
        Some(rest) if !cfg!(windows) => format!("~/{}", rest.display()),
        _ => p.display().to_string(),
    }
}
