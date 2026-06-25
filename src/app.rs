// SPDX-License-Identifier: GPL-3.0-only

use crate::config::Config;
use crate::fl;
use cosmic::cosmic_config::{self, CosmicConfigEntry};
use cosmic::iced::platform_specific::shell::wayland::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::{futures, window::Id, Limits, Subscription, Length};
use cosmic::prelude::*;
use cosmic::widget;
use futures::SinkExt;
use mpris::{PlayerFinder, Player};
use std::time::Duration;

/// Representation of the Spotify playback state.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum SpotifyState {
    Stopped,
    Playing {
        is_playing: bool,
        title: String,
        artist: String,
        album: String,
        art_url: Option<String>,
        art_bytes: Option<Vec<u8>>,
    },
}

impl Default for SpotifyState {
    fn default() -> Self {
        SpotifyState::Stopped
    }
}

/// Helper context for the background listener to avoid downloading the same cover art repeatedly.
struct ListenerContext {
    last_art_url: Option<String>,
    last_art_bytes: Option<Vec<u8>>,
}

/// Helper function to download album cover art.
fn download_art(url: &str) -> Option<Vec<u8>> {
    println!("cosmic-spotify-applet: downloading art from {}", url);
    if url.starts_with("file://") {
        let path = url.strip_prefix("file://")?;
        std::fs::read(path).ok()
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        let resp = client.get(url).send().ok()?;
        if resp.status().is_success() {
            let bytes = resp.bytes().ok().map(|b| b.to_vec());
            println!("cosmic-spotify-applet: downloaded {} bytes", bytes.as_ref().map(|b| b.len()).unwrap_or(0));
            bytes
        } else {
            println!("cosmic-spotify-applet: HTTP request failed with status {}", resp.status());
            None
        }
    } else {
        std::fs::read(url).ok()
    }
}

/// Queries the current Spotify state and sends it to the applet.
fn send_current_state(
    player: &Player,
    tx: &tokio::sync::mpsc::Sender<SpotifyState>,
    ctx: &mut ListenerContext,
) -> Result<(), mpris::DBusError> {
    if !player.is_running() {
        println!("cosmic-spotify-applet: Spotify is not running anymore");
        let _ = tx.blocking_send(SpotifyState::Stopped);
        return Ok(());
    }

    let is_playing = player.get_playback_status()? == mpris::PlaybackStatus::Playing;
    let metadata = player.get_metadata()?;
    let title = metadata.title().unwrap_or("Unknown").to_string();
    let artist = metadata.artists()
        .map(|artists| artists.join(", "))
        .unwrap_or_else(|| "Unknown".to_string());
    let album = metadata.album_name().unwrap_or("Unknown").to_string();
    let art_url = metadata.art_url().map(|u| u.to_string());

    println!("cosmic-spotify-applet: current track is '{}' by '{}', is_playing={}", title, artist, is_playing);

    let art_bytes = if let Some(ref url) = art_url {
        if Some(url) == ctx.last_art_url.as_ref() {
            ctx.last_art_bytes.clone()
        } else {
            let bytes = download_art(url);
            ctx.last_art_url = Some(url.clone());
            ctx.last_art_bytes = bytes.clone();
            bytes
        }
    } else {
        None
    };

    let state = SpotifyState::Playing {
        is_playing,
        title,
        artist,
        album,
        art_url,
        art_bytes,
    };

    let _ = tx.blocking_send(state);
    Ok(())
}

/// Background Spotify event listener loop.
fn run_spotify_listener(tx: tokio::sync::mpsc::Sender<SpotifyState>) {
    println!("cosmic-spotify-applet: run_spotify_listener thread started");
    let finder = match PlayerFinder::new() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cosmic-spotify-applet: Failed to connect to D-Bus: {:?}", e);
            return;
        }
    };

    let mut ctx = ListenerContext {
        last_art_url: None,
        last_art_bytes: None,
    };

    loop {
        let mut spotify_player: Option<Player> = None;
        if let Ok(players) = finder.iter_players() {
            for player in players {
                if let Ok(player) = player {
                    if player.identity() == "Spotify" || player.bus_name().contains("spotify") {
                        spotify_player = Some(player);
                        break;
                    }
                }
            }
        }

        let player = match spotify_player {
            Some(p) => {
                println!("cosmic-spotify-applet: Found Spotify player on D-Bus");
                p
            }
            None => {
                let _ = tx.blocking_send(SpotifyState::Stopped);
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };

        if send_current_state(&player, &tx, &mut ctx).is_err() {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }

        let events = match player.events() {
            Ok(evs) => evs,
            Err(_) => {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };

        for event in events {
            let _ = event;
            if send_current_state(&player, &tx, &mut ctx).is_err() {
                break;
            }
        }
    }
}

/// The application model stores app-specific state used to describe its interface and
/// drive its logic.
#[derive(Default)]
pub struct AppModel {
    /// Application state which is managed by the COSMIC runtime.
    core: cosmic::Core,
    /// The popup id.
    popup: Option<Id>,
    /// Configuration data that persists between application runs.
    config: Config,
    /// Example row toggler.
    example_row: bool,
    /// Current state of Spotify playback.
    spotify_state: SpotifyState,
    /// Tracks if the window is currently shrunk to 1x1.
    window_collapsed: bool,
}

/// Messages emitted by the application and its widgets.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    PopupClosed(Id),
    SubscriptionChannel,
    UpdateConfig(Config),
    ToggleExampleRow(bool),
    // Spotify-specific messages
    SpotifyStateChanged(SpotifyState),
    TogglePlayPause,
    Surface(cosmic::surface::Action),
    NoOp,
}

/// Create a COSMIC application from the app model
impl cosmic::Application for AppModel {
    /// The async executor that will be used to run your application's commands.
    type Executor = cosmic::executor::Default;

    /// Data that your application receives to its init method.
    type Flags = ();

    /// Messages which the application and its widgets will emit.
    type Message = Message;

    /// Unique identifier in RDNN (reverse domain name notation) format.
    const APP_ID: &'static str = "com.github.seeleck.cosmic-spotify-applet";

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    /// Initializes the application with any given flags and startup commands.
    fn init(
        core: cosmic::Core,
        _flags: Self::Flags,
    ) -> (Self, Task<cosmic::Action<Self::Message>>) {
        // Quick synchronous check to see if Spotify is running
        let mut is_spotify_active = false;
        if let Ok(finder) = PlayerFinder::new() {
            if let Ok(players) = finder.iter_players() {
                for player in players {
                    if let Ok(player) = player {
                        if player.identity() == "Spotify" || player.bus_name().contains("spotify") {
                            is_spotify_active = true;
                            break;
                        }
                    }
                }
            }
        }

        let spotify_state = if is_spotify_active {
            SpotifyState::Playing {
                is_playing: false,
                title: String::new(),
                artist: String::new(),
                album: String::new(),
                art_url: None,
                art_bytes: None,
            }
        } else {
            SpotifyState::Stopped
        };

        let window_collapsed = !is_spotify_active;

        // Construct the app model with the runtime's core.
        let app = AppModel {
            core,
            config: cosmic_config::Config::new(Self::APP_ID, Config::VERSION)
                .map(|context| match Config::get_entry(&context) {
                    Ok(config) => config,
                    Err((_errors, config)) => {
                        config
                    }
                })
                .unwrap_or_default(),
            spotify_state,
            window_collapsed,
            ..Default::default()
        };

        // If Spotify is not active, shrink the window to 1x1 immediately on startup
        let task = if !is_spotify_active {
            println!("cosmic-spotify-applet: Spotify not active on startup. Resizing window to 1x1");
            let window_id = Id::RESERVED;
            let set_min = cosmic::iced::window::set_min_size(window_id, Some(cosmic::iced::Size::new(1.0, 1.0)));
            let resize = cosmic::iced::window::resize(window_id, cosmic::iced::Size::new(1.0, 1.0));
            Task::batch(vec![set_min, resize]).map(cosmic::Action::App)
        } else {
            Task::none()
        };

        (app, task)
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    /// Describes the interface based on the current state of the application model.
    ///
    /// The applet's button in the panel will be drawn using the main view method.
    fn view(&self) -> Element<'_, Self::Message> {
        if let SpotifyState::Playing { ref art_bytes, .. } = self.spotify_state {
            let btn = if let Some(bytes) = art_bytes {
                let (w, h) = self.core.applet.suggested_size(false);
                let handle = cosmic::widget::image::Handle::from_bytes(bytes.clone());
                let img = cosmic::widget::image(handle)
                    .width(Length::Fixed(w as f32))
                    .height(Length::Fixed(h as f32))
                    .border_radius([4.0; 4]);
                
                self.core.applet.button_from_element(img, false)
                    .on_press(Message::TogglePlayPause)
            } else {
                // If art bytes are not yet downloaded, fallback to Spotify client icon
                self.core.applet.icon_button("spotify-client")
                    .on_press(Message::TogglePlayPause)
            };

            // Format hover tooltip similar to how the dock displays it
            let tooltip_text = match self.spotify_state {
                SpotifyState::Playing { ref title, ref artist, .. } => {
                    format!("{} - {}", title, artist)
                }
                _ => String::new(),
            };

            Element::from(self.core.applet.applet_tooltip::<Message>(
                btn,
                tooltip_text,
                false, // no popup window is active/shown
                |a| Message::Surface(a),
                None,
            ))
        } else {
            // When Spotify is stopped or not open, return a 0x0 empty Space so it occupies no panel width
            cosmic::iced::widget::Space::new()
                .width(Length::Fixed(0.0))
                .height(Length::Fixed(0.0))
                .into()
        }
    }

    /// The applet's popup window (unused but required by template layout)
    fn view_window(&self, _id: Id) -> Element<'_, Self::Message> {
        let content_list = widget::list_column().add(widget::settings::item(
            fl!("example-row"),
            widget::toggler(self.example_row).on_toggle(Message::ToggleExampleRow),
        ));

        self.core.applet.popup_container(content_list).into()
    }

    /// Register subscriptions for this application.
    fn subscription(&self) -> Subscription<Self::Message> {
        Subscription::batch(vec![
            // Create a subscription which listens to Spotify MPRIS events.
            Subscription::run(|| {
                cosmic::iced::stream::channel(10, move |mut channel: futures::channel::mpsc::Sender<_>| async move {
                    println!("cosmic-spotify-applet: Subscription channel stream started");
                    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
                    std::thread::spawn(move || {
                        run_spotify_listener(tx);
                    });

                    while let Some(state) = rx.recv().await {
                        println!("cosmic-spotify-applet: channel received state update");
                        let _ = channel.send(Message::SpotifyStateChanged(state)).await;
                    }

                    futures::future::pending().await
                })
            }),
            // Watch for application configuration changes.
            self.core()
                .watch_config::<Config>(Self::APP_ID)
                .map(|update| {
                    Message::UpdateConfig(update.config)
                }),
            // Watch for window resize events
            cosmic::iced::window::resize_events().map(|(id, size)| {
                println!("cosmic-spotify-applet: Window {:?} resized to {:?}", id, size);
                Message::NoOp
            }),
        ])
    }

    /// Handles messages emitted by the application and its widgets.
    fn update(&mut self, message: Self::Message) -> Task<cosmic::Action<Self::Message>> {
        match message {
            Message::SpotifyStateChanged(state) => {
                println!("cosmic-spotify-applet: AppModel update handling SpotifyStateChanged");
                self.spotify_state = state;

                let is_playing = matches!(self.spotify_state, SpotifyState::Playing { .. });
                if let Some(window_id) = self.core.main_window_id() {
                    if is_playing && self.window_collapsed {
                        // Spotify started playing and window is collapsed! Restore normal window size.
                        self.window_collapsed = false;

                        let is_symbolic = if let SpotifyState::Playing { ref art_bytes, .. } = self.spotify_state {
                            art_bytes.is_none()
                        } else {
                            true
                        };
                        let (width, height) = self.core.applet.suggested_size(is_symbolic);
                        let (applet_padding_major_axis, applet_padding_minor_axis) = self.core.applet.suggested_padding(is_symbolic);
                        let (horizontal_padding, vertical_padding) = if self.core.applet.is_horizontal() {
                            (applet_padding_major_axis, applet_padding_minor_axis)
                        } else {
                            (applet_padding_minor_axis, applet_padding_major_axis)
                        };
                        let w = f32::from(width) + horizontal_padding as f32 * 2.0;
                        let h = f32::from(height) + vertical_padding as f32 * 2.0;

                        println!("cosmic-spotify-applet: Resizing window back to {}x{}", w, h);
                        let set_min = cosmic::iced::window::set_min_size(window_id, Some(cosmic::iced::Size::new(w, h)));
                        let resize = cosmic::iced::window::resize(window_id, cosmic::iced::Size::new(w, h));
                        return Task::batch(vec![set_min, resize]).map(cosmic::Action::App);
                    } else if !is_playing && !self.window_collapsed {
                        // Spotify is stopped/closed and window is not collapsed! Shrink window to 1x1.
                        self.window_collapsed = true;

                        println!("cosmic-spotify-applet: Spotify not active. Resizing window to 1x1 to collapse panel space");
                        let set_min = cosmic::iced::window::set_min_size(window_id, Some(cosmic::iced::Size::new(1.0, 1.0)));
                        let resize = cosmic::iced::window::resize(window_id, cosmic::iced::Size::new(1.0, 1.0));
                        return Task::batch(vec![set_min, resize]).map(cosmic::Action::App);
                    }
                }
            }
            Message::TogglePlayPause => {
                println!("cosmic-spotify-applet: TogglePlayPause triggered");
                // Find active Spotify instance and toggle play/pause asynchronously.
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            if let Ok(finder) = PlayerFinder::new() {
                                if let Ok(players) = finder.iter_players() {
                                    for player in players {
                                        if let Ok(player) = player {
                                            if player.identity() == "Spotify" || player.bus_name().contains("spotify") {
                                                println!("cosmic-spotify-applet: Toggling playback on Spotify player");
                                                let _ = player.play_pause();
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }).await
                    },
                    |_| Message::NoOp,
                ).map(cosmic::Action::App);
            }
            Message::Surface(a) => {
                return cosmic::task::message(cosmic::Action::Cosmic(
                    cosmic::app::Action::Surface(a),
                ));
            }
            Message::NoOp => {}
            Message::SubscriptionChannel => {}
            Message::UpdateConfig(config) => {
                self.config = config;
            }
            Message::ToggleExampleRow(toggled) => self.example_row = toggled,
            Message::TogglePopup => {
                return if let Some(p) = self.popup.take() {
                    destroy_popup(p)
                } else {
                    let new_id = Id::unique();
                    self.popup.replace(new_id);
                    let mut popup_settings = self.core.applet.get_popup_settings(
                        self.core.main_window_id().unwrap(),
                        new_id,
                        None,
                        None,
                        None,
                    );
                    popup_settings.positioner.size_limits = Limits::NONE
                        .max_width(372.0)
                        .min_width(300.0)
                        .min_height(200.0)
                        .max_height(1080.0);
                    get_popup(popup_settings)
                }
            }
            Message::PopupClosed(id) => {
                if self.popup.as_ref() == Some(&id) {
                    self.popup = None;
                }
            }
        }
        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}
