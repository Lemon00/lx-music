//! Linux MPRIS2 media-player service (`org.mpris.MediaPlayer2`).
//!
//! Runs on a dedicated Tokio current-thread runtime so the GTK main loop stays
//! free. Controllers (GNOME Shell, playerctl, …) talk to us over D-Bus.

#![cfg(target_os = "linux")]

use crate::player::Player as Playback;
use crate::player::PlayerEvent;
use mpris_server::{Metadata, PlaybackStatus, Player, Time, TrackId};
use std::sync::Arc;
use std::time::Duration;

pub struct MprisService {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for MprisService {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn spawn(
    playback: Arc<Playback>,
    events: crossbeam_channel::Receiver<PlayerEvent>,
) -> anyhow::Result<MprisService> {
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("lx-mpris".into())
        .stack_size(crate::core::mem::JS_THREAD_STACK)
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt, Err(error) => { eprintln!("mpris runtime: {error}"); return; }
            };
            tokio::task::LocalSet::new().block_on(&rt, async move {
                tokio::select! {
                    result = run(playback, events) => if let Err(error) = result { eprintln!("mpris: {error}"); },
                    _ = stopped => {}
                }
            });
        })?;
    Ok(MprisService {
        stop: Some(stop),
        thread: Some(thread),
    })
}

async fn run(
    state: Arc<Playback>,
    events: crossbeam_channel::Receiver<PlayerEvent>,
) -> mpris_server::zbus::Result<()> {
    let player = Player::builder("org.lxmusic.gtk")
        .identity("LX Music")
        .desktop_entry("org.lxmusic.gtk")
        .can_play(true)
        .can_pause(true)
        .can_go_next(true)
        .can_go_previous(true)
        .can_seek(true)
        .can_control(true)
        .build()
        .await?;

    {
        let state = state.clone();
        player.connect_play_pause(move |_| {
            state.toggle();
        });
    }
    {
        let state = state.clone();
        player.connect_play(move |_| {
            state.resume();
        });
    }
    {
        let state = state.clone();
        player.connect_pause(move |_| {
            state.pause();
        });
    }
    {
        let state = state.clone();
        player.connect_stop(move |_| {
            state.stop();
        });
    }
    {
        let state = state.clone();
        player.connect_next(move |_| {
            state.next();
        });
    }
    {
        let state = state.clone();
        player.connect_previous(move |_| {
            state.prev();
        });
    }
    {
        let state = state.clone();
        player.connect_seek(move |_, offset| {
            let cur = state.position_ms().min(i64::MAX as u64) as i64;
            let next = cur.saturating_add(offset.as_millis()).max(0) as u64;
            let _ = state.seek(next);
        });
    }
    {
        let state = state.clone();
        player.connect_set_position(move |_, track, pos| {
            if let Some(music) = state.current() {
                if track.as_str() == format!("/org/lxmusic/gtk/track/{}", sanitize_path(&music.id))
                {
                    let _ = state.set_position(&music.id, pos.as_millis().max(0) as u64);
                }
            }
        });
    }
    {
        let state = state.clone();
        player.connect_set_volume(move |_, vol| {
            state.set_volume(vol.clamp(0.0, 1.0) as f32);
        });
    }

    tokio::task::spawn_local(player.run());

    // Initial sync + event-driven property updates.
    sync_all(&player, &state).await?;
    let mut last_pos = state.position_ms();
    loop {
        // Drain pending player events without blocking the async runtime forever.
        let mut got = false;
        while let Ok(ev) = events.try_recv() {
            got = true;
            match ev {
                PlayerEvent::Seek(ms) => {
                    let _ = player.seeked(mpris_time(ms)).await;
                }
                PlayerEvent::Play
                | PlayerEvent::Pause
                | PlayerEvent::Stop
                | PlayerEvent::TrackChange(_)
                | PlayerEvent::TrackEnded
                | PlayerEvent::PlaybackBlocked(_)
                | PlayerEvent::RelinkRequired
                | PlayerEvent::LoadFailed
                | PlayerEvent::Volume(_)
                | PlayerEvent::QueueChange
                | PlayerEvent::PlaybackStateChanged
                | PlayerEvent::LyricChanged
                | PlayerEvent::LiveMeta(_)
                | PlayerEvent::Buffering(_) => {}
            }
        }
        if got {
            last_pos = state.position_ms();
            sync_all(&player, &state).await?;
        } else if state.is_playing() {
            let pos = state.position_ms();
            if pos.abs_diff(last_pos) >= 400 {
                last_pos = pos;
                player.set_position(mpris_time(pos));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

async fn sync_all(player: &Player, state: &Playback) -> mpris_server::zbus::Result<()> {
    let status = if state.is_playing() {
        PlaybackStatus::Playing
    } else if state.is_loaded() {
        PlaybackStatus::Paused
    } else {
        PlaybackStatus::Stopped
    };
    player.set_playback_status(status).await?;
    player.set_volume(state.volume() as f64).await?;
    player.set_position(mpris_time(state.position_ms()));

    let snap = state.now_playing_snapshot();
    player.set_can_seek(snap.can_seek).await?;
    let meta = if let Some(station) = snap.station.as_ref() {
        let track_id = TrackId::try_from(format!(
            "/org/lxmusic/gtk/radio/{}",
            sanitize_path(&station.uuid)
        ))
        .unwrap_or(TrackId::NO_TRACK);
        let mut b = Metadata::builder()
            .title(snap.title.clone())
            .artist([snap.subtitle.clone()])
            .album("网络电台")
            .trackid(track_id);
        if let Some(pic) = snap.cover_url.as_deref() {
            b = b.art_url(pic.to_string());
        }
        b.build()
    } else if let Some(m) = snap.track.as_ref() {
        let track_id =
            TrackId::try_from(format!("/org/lxmusic/gtk/track/{}", sanitize_path(&m.id)))
                .unwrap_or(TrackId::NO_TRACK);
        let mut b = Metadata::builder()
            .title(m.name.clone())
            .artist([m.singer.clone()])
            .album(m.album.clone())
            .trackid(track_id);
        let dur = state.duration_ms();
        if dur > 0 {
            b = b.length(mpris_time(dur));
        }
        if let Some(pic) = m.pic_url.as_deref().filter(|u| !u.is_empty()) {
            b = b.art_url(pic.to_string());
        }
        b.build()
    } else {
        Metadata::builder().build()
    };
    player.set_metadata(meta).await?;
    Ok(())
}

fn sanitize_path(id: &str) -> String {
    format!("t{}", hex::encode(id.as_bytes()))
}

fn mpris_time(ms: u64) -> Time {
    // MPRIS stores signed microseconds; clamp before converting either unit
    // or sign so malformed metadata cannot panic inside Time::from_millis.
    Time::from_millis(ms.min((i64::MAX / 1000) as u64) as i64)
}
