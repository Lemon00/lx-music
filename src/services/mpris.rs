//! Linux MPRIS2 media-player service (`org.mpris.MediaPlayer2`).
//!
//! Runs on a dedicated Tokio current-thread runtime so the GTK main loop stays
//! free. Controllers (GNOME Shell, playerctl, …) talk to us over D-Bus.

#![cfg(target_os = "linux")]

use crate::player::PlayerEvent;
use crate::core::state::AppState;
use mpris_server::{Metadata, PlaybackStatus, Player, Time, TrackId};
use std::sync::Arc;
use std::time::Duration;

pub fn spawn(state: Arc<AppState>, events: crossbeam_channel::Receiver<PlayerEvent>) {
    std::thread::Builder::new()
        .name("lx-mpris".into())
        .stack_size(crate::core::mem::JS_THREAD_STACK)
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("mpris runtime: {e}");
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            local.block_on(&rt, async move {
                if let Err(e) = run(state, events).await {
                    eprintln!("mpris service stopped: {e}");
                }
            });
        })
        .ok();
}

async fn run(
    state: Arc<AppState>,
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
            state.player.toggle();
        });
    }
    {
        let state = state.clone();
        player.connect_play(move |_| {
            state.player.resume();
        });
    }
    {
        let state = state.clone();
        player.connect_pause(move |_| {
            state.player.pause();
        });
    }
    {
        let state = state.clone();
        player.connect_stop(move |_| {
            state.player.stop();
        });
    }
    {
        let state = state.clone();
        player.connect_next(move |_| {
            state.player.next();
        });
    }
    {
        let state = state.clone();
        player.connect_previous(move |_| {
            state.player.prev();
        });
    }
    {
        let state = state.clone();
        player.connect_seek(move |_, offset| {
            let cur = state.player.position_ms() as i64;
            let next = (cur + offset.as_millis()).max(0) as u64;
            let _ = state.player.seek(next);
        });
    }
    {
        let state = state.clone();
        player.connect_set_position(move |_, _track, pos| {
            let _ = state.player.seek(pos.as_millis().max(0) as u64);
        });
    }
    {
        let state = state.clone();
        player.connect_set_volume(move |_, vol| {
            state.player.set_volume(vol.clamp(0.0, 1.0) as f32);
        });
    }

    tokio::task::spawn_local(player.run());

    // Initial sync + event-driven property updates.
    sync_all(&player, &state).await?;
    let mut last_pos = state.player.position_ms();
    loop {
        // Drain pending player events without blocking the async runtime forever.
        let mut got = false;
        while let Ok(ev) = events.try_recv() {
            got = true;
            match ev {
                PlayerEvent::Seek(ms) => {
                    let _ = player.seeked(Time::from_millis(ms as i64)).await;
                }
                PlayerEvent::Play
                | PlayerEvent::Pause
                | PlayerEvent::Stop
                | PlayerEvent::TrackChange(_)
                | PlayerEvent::TrackEnded
                | PlayerEvent::Volume(_)
                | PlayerEvent::QueueChange => {}
            }
        }
        if got {
            last_pos = state.player.position_ms();
            sync_all(&player, &state).await?;
        } else if state.player.is_playing() {
            let pos = state.player.position_ms();
            if pos.abs_diff(last_pos) >= 400 {
                last_pos = pos;
                player.set_position(Time::from_millis(pos as i64));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

async fn sync_all(player: &Player, state: &AppState) -> mpris_server::zbus::Result<()> {
    let status = if state.player.is_playing() {
        PlaybackStatus::Playing
    } else if state.player.current().is_some() {
        PlaybackStatus::Paused
    } else {
        PlaybackStatus::Stopped
    };
    player.set_playback_status(status).await?;
    player
        .set_volume(state.player.volume() as f64)
        .await?;
    player.set_position(Time::from_millis(state.player.position_ms() as i64));

    let meta = if let Some(m) = state.player.current() {
        let track_id = TrackId::try_from(format!(
            "/org/lxmusic/gtk/track/{}",
            sanitize_path(&m.id)
        ))
        .unwrap_or(TrackId::NO_TRACK);
        let mut b = Metadata::builder()
            .title(m.name.clone())
            .artist([m.singer.clone()])
            .album(m.album.clone())
            .trackid(track_id);
        let dur = state.player.duration_ms();
        if dur > 0 {
            b = b.length(Time::from_millis(dur as i64));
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
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}
