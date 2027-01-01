use anyhow::{Result, anyhow};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::RwLock, time::Duration};

/// Returned when the server rejects the request with HTTP 401 (bad or missing credentials).
#[derive(Debug)]
pub struct AuthError;

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("authentication failed")
    }
}

impl std::error::Error for AuthError {}

/// Map HTTP 401 to `AuthError` and any other non-success status to a generic error.
fn check_status(resp: reqwest::Response) -> Result<reqwest::Response> {
    match resp.status() {
        reqwest::StatusCode::UNAUTHORIZED => Err(AuthError.into()),
        s if !s.is_success() => Err(anyhow!("HTTP {}", s)),
        _ => Ok(resp),
    }
}

const LIMIT_PLAYERS: u64 = 100;
const LIMIT_FULL: u64 = 10_000;
const LIMIT_BROWSE: u64 = 200;
/// Radio, app and favourites lists are fetched `LIMIT_BROWSE` at a time, up to this many items.
const MAX_BROWSE_ITEMS: u64 = 2_000;
/// Queue rows per request; `get_queue` keeps asking until it has them all.
const QUEUE_PAGE: usize = 500;
/// Recently played tracks to collect artists from: many, as whole albums share one artist.
const RECENT_TRACKS: usize = 1000;

// LMS `tags:` strings selecting which fields the server returns for each query.
const TAG_NOW_PLAYING: &str = "tags:adltuKy";
const TAG_QUEUE: &str = "tags:adltKes";
const TAG_ALBUMS: &str = "tags:aljysS";
const TAG_TRACKS: &str = "tags:adltes";

#[derive(Debug, Clone, Deserialize)]
pub struct Player {
    pub playerid: String,
    pub name: String,
    #[serde(default)]
    pub power: u8,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlayerDetail {
    pub playerid: String,
    pub name: String,
    pub model: Option<String>,
    pub modelname: Option<String>,
    #[serde(default)]
    pub connected: u8,
    pub ip: Option<String>,
    #[serde(default)]
    pub power: u8,
    #[serde(rename = "isplaying", default)]
    pub is_playing: u8,
    pub firmware: Option<String>,
    pub uuid: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ServerInfo {
    pub version: Option<String>,
    pub uuid: Option<String>,
    pub mac: Option<String>,
    pub ip: Option<String>,
    #[serde(rename = "player count")]
    pub player_count: Option<u64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NowPlaying {
    /// The server's id for the track; `None` when nothing is queued.
    pub track_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<u32>,
    pub duration: f64,
    pub elapsed: f64,
    pub volume: u8,
    pub is_playing: bool,
    pub shuffle: u8,
    pub repeat: u8,
    pub artwork_url: Option<String>,
    pub playlist_cur_index: Option<usize>,
    pub playlist_tracks: Option<usize>,
    pub playlist_timestamp: f64,
    /// Seconds until the sleep timer turns the player off, if one is set.
    pub sleep_in: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    pub id: Option<Value>,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration: Option<f64>,
    /// Where the song belongs in the library. Missing for streams.
    #[serde(default)]
    pub album_id: Option<Value>,
    #[serde(default)]
    pub artist_id: Option<Value>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    /// Position of this track in its server-side list (the player's queue or the album's
    /// playlist order). Assigned on load; stays correct while the local filter shrinks the Vec,
    /// so server calls that take an index must use this, not the row index.
    #[serde(skip)]
    pub pos: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Artist {
    pub id: Value,
    pub artist: String,
    /// The letter the server sorts this under ("The Beatles" is under B).
    #[serde(default)]
    pub textkey: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FolderItemType {
    Folder,
    Track,
    Playlist,
}

#[derive(Debug, Clone)]
pub struct FolderItem {
    pub id: u32,
    pub filename: String,
    pub item_type: FolderItemType,
    pub duration: Option<f64>,
    pub url: Option<String>,
    /// For a track: what the library knows about it.
    pub track: Option<Box<Track>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Album {
    pub id: Value,
    pub album: String,
    pub artist: Option<String>,
    /// LMS "coverid" (the artwork-bearing track id). The album's own `id` only yields the
    /// generic placeholder when fetched as `/music/{id}/cover.jpg`; real art needs this.
    #[serde(default)]
    pub artwork_track_id: Option<String>,
    #[serde(default)]
    pub artist_id: Option<Value>,
    #[serde(default)]
    pub year: Value,
    /// See [`Artist::textkey`].
    #[serde(default)]
    pub textkey: Value,
}

impl Album {
    /// The artist and year, as far as they are known.
    pub fn subtitle(&self) -> String {
        let year = as_u64_loose(&self.year).filter(|&y| y > 0).map(|y| y.to_string());
        let parts = [self.artist.clone().filter(|a| !a.is_empty()), year];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }

    /// Cover-art URL, preferring the real coverid over the album id (which serves only the
    /// generic placeholder when no art is attached to the album row itself).
    pub fn cover_url(&self, base: &str) -> String {
        let id = self
            .artwork_track_id
            .clone()
            .unwrap_or_else(|| crate::utils::json_id_to_string(&self.id));
        crate::utils::music_image_url(base, id, "cover.jpg")
    }
}

#[derive(Debug, Clone)]
pub struct Playlist {
    pub id: Value,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct RadioItem {
    pub name: String,
    /// "audio", "playlist", "link", "outline", "text", …
    pub item_type: String,
    /// Stream URL, present on playable items when `want_url:1` is requested.
    pub url: Option<String>,
    /// The XMLBrowser command for this subtree (e.g. "tunein", "picks").
    pub cmd: Option<String>,
    /// Opaque item id used to navigate into this item.
    pub item_id: Option<String>,
    /// Thumbnail / cover art URL for this item, if provided by the server.
    pub artwork_url: Option<String>,
    /// True when the server reports hasitems:1 — this item contains sub-items to browse.
    pub has_items: bool,
    /// True when the server reports isaudio:1 — this item is audio content (track or stream).
    pub is_audio: bool,
}

/// Where a browse item's audio comes from: a stream URL (`playlist <action> <url>`), or an
/// XMLBrowser item addressed by command + hierarchical id (`<cmd> playlist <action> item_id:<id>`)
/// for audio the server exposes without a URL, e.g. podcast episodes.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaySource {
    Url(String),
    Item { cmd: String, id: String },
}

impl RadioItem {
    /// The queueable source of this item: its URL when present, else its XMLBrowser id for
    /// URL-less audio leaves. `None` for folders and other non-audio entries, whose URL (if any)
    /// is a menu address rather than a stream.
    pub fn play_source(&self) -> Option<PlaySource> {
        if !self.is_playable() {
            return None;
        }
        if let Some(url) = &self.url {
            return Some(PlaySource::Url(url.clone()));
        }
        Some(PlaySource::Item {
            cmd: self.cmd.clone()?,
            id: self.item_id.clone()?,
        })
    }

    /// An item is playable when it carries a stream URL and is identified as audio content.
    /// "link" type items may carry browse URLs (not streams), so we require isaudio:1 or
    /// an explicit "audio"/"playlist" type to distinguish streams from browse links.
    pub fn is_playable(&self) -> bool {
        (self.url.is_some()
            && (self.is_audio || matches!(self.item_type.as_str(), "audio" | "playlist")))
            || self.plays_by_id()
    }
    /// Audio leaf with no stream URL (e.g. podcast episodes, whose audio lives in an RSS
    /// enclosure the CLI never exposes): played via `<cmd> playlist play item_id:<id>`.
    pub fn plays_by_id(&self) -> bool {
        self.url.is_none() && self.is_audio && !self.has_items && self.item_id.is_some()
    }
    /// An item is navigable when it has sub-items AND is not a direct audio leaf.
    /// Spotty (and similar plugins) set hasitems:1 on tracks but also set isaudio:1 and
    /// provide a stream URL — those are leaves, not folders. TuneIn folders have isaudio:0
    /// even when they carry a browse URL, so they remain navigable.
    pub fn is_navigable(&self) -> bool {
        self.has_items && !(self.url.is_some() && self.is_audio)
    }
}

/// The flavours of the Random Mix (RandomPlay) plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RandomMixKind {
    Tracks,
    Albums,
    Artists,
    Years,
}

impl RandomMixKind {
    /// The mode argument of the `randomplay <mode>` CLI command.
    pub fn cli_mode(self) -> &'static str {
        match self {
            RandomMixKind::Tracks => "tracks",
            RandomMixKind::Albums => "albums",
            RandomMixKind::Artists => "contributors",
            RandomMixKind::Years => "year",
        }
    }

    /// Parse the mix type the server reports (`track`, `albums`, `contributor`, ...).
    pub fn from_mode(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().trim_end_matches('s') {
            "track" => Some(RandomMixKind::Tracks),
            "album" => Some(RandomMixKind::Albums),
            "contributor" | "artist" => Some(RandomMixKind::Artists),
            "year" => Some(RandomMixKind::Years),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RandomMixKind::Tracks => "Random Songs",
            RandomMixKind::Albums => "Random Albums",
            RandomMixKind::Artists => "Random Artists",
            RandomMixKind::Years => "Random Years",
        }
    }
}

/// One "Don't Stop The Music" choice. `value` is sent back verbatim to
/// `playerpref plugin.dontstopthemusic:provider` (it is `0` for "Disabled").
#[derive(Debug, Clone, PartialEq)]
pub struct DstmProvider {
    pub label: String,
    pub value: Value,
    pub selected: bool,
}

pub struct LmsClient {
    client: Client,
    base_url: RwLock<String>,
    credentials: RwLock<Option<(String, String)>>,
}

impl LmsClient {
    pub fn new(base_url: String, credentials: Option<(String, String)>) -> Self {
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(10))
                .connect_timeout(Duration::from_secs(5))
                .build()
                .expect("failed to build HTTP client"),
            base_url: RwLock::new(base_url),
            credentials: RwLock::new(credentials),
        }
    }

    /// Update the server URL in-place; background tasks pick it up on their next iteration.
    pub fn update_base_url(&self, url: String) {
        *self.base_url.write().unwrap_or_else(|e| e.into_inner()) = url;
    }

    /// Update credentials in-place; background tasks pick them up on their next iteration.
    pub fn update_credentials(&self, credentials: Option<(String, String)>) {
        *self.credentials.write().unwrap_or_else(|e| e.into_inner()) = credentials;
    }

    pub fn server_base_url(&self) -> String {
        let url = self.base_url.read().unwrap_or_else(|e| e.into_inner()).clone();
        url.trim_end_matches("/jsonrpc.js").to_string()
    }

    async fn rpc(&self, player_id: &str, params: &[Value]) -> Result<Value> {
        // Clone URL and credentials before any await so we don't hold locks across await points.
        let url = self.base_url.read().unwrap_or_else(|e| e.into_inner()).clone();
        let creds = self.credentials.read().unwrap_or_else(|e| e.into_inner()).clone();
        let body = json!({
            "id": 1,
            "method": "slim.request",
            "params": [player_id, params]
        });
        let mut req = self.client.post(&url).json(&body);
        if let Some((user, pass)) = creds {
            req = req.basic_auth(user, Some(pass));
        }
        let resp = check_status(req.send().await?)?.json::<Value>().await?;
        Ok(resp["result"].clone())
    }

    /// Run an RPC and deserialize the array under `loop_key` into a `Vec<T>`. Empty when the key is
    /// missing; items that don't parse are left out.
    async fn fetch_list<T: serde::de::DeserializeOwned>(
        &self,
        params: &[Value],
        loop_key: &str,
    ) -> Result<Vec<T>> {
        let mut result = self.rpc("", params).await?;
        Ok(take_array(&mut result, loop_key)
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect())
    }

    pub async fn get_players(&self) -> Result<Vec<Player>> {
        self.fetch_list(
            &[json!("players"), json!(0), json!(LIMIT_PLAYERS)],
            "players_loop",
        )
        .await
    }

    pub async fn get_now_playing(&self, player_id: &str) -> Result<NowPlaying> {
        let result = self
            .rpc(
                player_id,
                &[json!("status"), json!("-"), json!(1), json!(TAG_NOW_PLAYING)],
            )
            .await?;

        let track = result["playlist_loop"]
            .as_array()
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or(json!({}));

        let base = self.server_base_url();
        let artwork_url = cover_url(&track, &base);

        Ok(NowPlaying {
            track_id: crate::utils::json_id_to_opt_string(&track["id"]),
            title: track["title"].as_str().unwrap_or("").to_string(),
            artist: track["artist"].as_str().unwrap_or("").to_string(),
            album: track["album"].as_str().unwrap_or("").to_string(),
            year: as_u64_loose(&track["year"])
                .filter(|&y| y > 0)
                .map(|y| y as u32),
            duration: track["duration"].as_f64().unwrap_or(0.0),
            elapsed: result["time"].as_f64().unwrap_or(0.0),
            volume: result["mixer volume"].as_f64().unwrap_or(0.0) as u8,
            is_playing: result["mode"].as_str() == Some("play"),
            shuffle: result["playlist shuffle"].as_u64().unwrap_or(0) as u8,
            repeat: result["playlist repeat"].as_u64().unwrap_or(0) as u8,
            artwork_url,
            playlist_cur_index: as_u64_loose(&result["playlist_cur_index"]).map(|i| i as usize),
            playlist_tracks: as_u64_loose(&result["playlist_tracks"]).map(|i| i as usize),
            playlist_timestamp: result["playlist_timestamp"].as_f64().unwrap_or(0.0),
            sleep_in: result["will_sleep_in"].as_f64().filter(|&s| s > 0.0),
        })
    }

    /// The player's whole queue, however long. Positions in the result are server positions, so a
    /// partial list is never returned: an error on any page fails the call.
    pub async fn get_queue(&self, player_id: &str) -> Result<Vec<Track>> {
        let mut tracks = vec![];
        loop {
            let mut result = self
                .rpc(
                    player_id,
                    &[json!("status"), json!(tracks.len()), json!(QUEUE_PAGE), json!(TAG_QUEUE)],
                )
                .await?;
            let total = as_u64_loose(&result["playlist_tracks"]).unwrap_or(0) as usize;
            let page = take_array(&mut result, "playlist_loop");
            let done = page.is_empty();
            tracks.extend(page);
            if done || tracks.len() >= total {
                break;
            }
        }
        let base = self.server_base_url();
        Ok(tracks
            .into_iter()
            .map(|v| {
                let id: Option<Value> = if v["id"].is_null() {
                    None
                } else {
                    Some(v["id"].clone())
                };
                let artwork_url = cover_url(&v, &base);
                Track {
                    id,
                    title: v["title"].as_str().unwrap_or("Unknown").to_string(),
                    artist: v["artist"].as_str().map(String::from),
                    album: v["album"].as_str().map(String::from),
                    duration: v["duration"].as_f64(),
                    album_id: Some(v["album_id"].clone()).filter(|id| !id.is_null()),
                    artist_id: Some(v["artist_id"].clone()).filter(|id| !id.is_null()),
                    artwork_url,
                    pos: None,
                }
            })
            .collect())
    }

    pub async fn get_playlists(&self) -> Result<Vec<Playlist>> {
        let mut result = self
            .rpc("", &[json!("playlists"), json!(0), json!(LIMIT_FULL)])
            .await?;
        let playlists: Vec<Playlist> = take_array(&mut result, "playlists_loop")
            .into_iter()
            .filter_map(|v| {
                let name = v["playlist"].as_str()?.to_string();
                let id = json!(v["id"].as_u64()?);
                Some(Playlist { id, name })
            })
            .collect();
        Ok(playlists)
    }

    pub async fn get_artists(&self) -> Result<Vec<Artist>> {
        self.fetch_list(&[json!("artists"), json!(0), json!(LIMIT_FULL), json!("tags:s")], "artists_loop")
            .await
    }

    pub async fn get_album_artists(&self) -> Result<Vec<Artist>> {
        self.fetch_list(
            &[
                json!("artists"),
                json!(0),
                json!(LIMIT_FULL),
                json!("role_id:ALBUMARTIST"),
                json!("tags:s"),
            ],
            "artists_loop",
        )
        .await
    }

    pub async fn get_albums(&self, artist_id: Option<&str>) -> Result<Vec<Album>> {
        let mut params = vec![json!("albums"), json!(0), json!(LIMIT_FULL), json!(TAG_ALBUMS)];
        if let Some(id) = artist_id {
            params.push(json!(format!("artist_id:{}", id)));
        }
        self.fetch_list(&params, "albums_loop").await
    }

    pub async fn get_all_tracks(&self) -> Result<Vec<Track>> {
        self.fetch_list(
            &[json!("tracks"), json!(0), json!(LIMIT_FULL), json!(TAG_TRACKS)],
            "titles_loop",
        )
        .await
    }

    /// Artists of the most recently played tracks, latest first. Sorts by raw SQL because the named
    /// `recentlyplayed` sort only exists from LMS 9.1 on, and older servers silently ignore it.
    pub async fn get_recently_played_artists(&self, limit: usize) -> Result<Vec<Artist>> {
        let mut result = self
            .rpc(
                "",
                &[
                    json!("titles"),
                    json!(0),
                    json!(RECENT_TRACKS),
                    json!("sort:sql=tracks_persistent.lastplayed DESC"),
                    json!("search:sql=tracks_persistent.lastplayed > 0"),
                    // `R` (rating) is what makes the server join the tracks_persistent table.
                    json!("tags:asR"),
                ],
            )
            .await?;
        let mut seen = std::collections::HashSet::new();
        Ok(take_array(&mut result, "titles_loop")
            .into_iter()
            .filter_map(|v| {
                let artist = v["artist"].as_str().filter(|s| !s.is_empty())?.to_string();
                let id = Some(&v["artist_id"]).filter(|id| !id.is_null())?.clone();
                Some(Artist { id, artist, textkey: Value::Null })
            })
            .filter(|a| seen.insert(a.artist.to_lowercase()))
            .take(limit)
            .collect())
    }

    pub async fn get_new_music(&self, limit: usize) -> Result<Vec<Album>> {
        self.fetch_list(
            &[
                json!("albums"),
                json!(0),
                json!(limit),
                json!("sort:new"),
                json!(TAG_ALBUMS),
            ],
            "albums_loop",
        )
        .await
    }

    /// Resolve a representative cover-art URL for an artist by looking up the coverid of their
    /// first album. Works for primary album artists and featured contributors alike (LMS returns
    /// an album the artist appears on). Returns `None` when the artist has no resolvable art, and
    /// how many albums the artist has.
    pub async fn get_artist_artwork(&self, artist_id: &str) -> (Option<String>, Option<u64>) {
        let reply = self
            .rpc(
                "",
                &[
                    json!("albums"),
                    json!(0),
                    json!(1),
                    json!(format!("artist_id:{}", artist_id)),
                    json!("tags:j"),
                ],
            )
            .await;
        let Ok(result) = reply else { return (None, None) };
        let cover_id = crate::utils::json_id_to_opt_string(&result["albums_loop"][0]["artwork_track_id"]);
        let url = cover_id.map(|id| crate::utils::music_image_url(&self.server_base_url(), id, "cover.jpg"));
        (url, as_u64_loose(&result["count"]))
    }

    pub async fn get_tracks(&self, album_id: &str) -> Result<Vec<Track>> {
        self.fetch_list(
            &[
                json!("tracks"),
                json!(0),
                json!(LIMIT_FULL),
                json!(format!("album_id:{}", album_id)),
                // `titles` defaults to sort:title (alphabetical), so ask for disc/track
                // order explicitly or the album view lists its tracks alphabetically.
                json!("sort:tracknum"),
                json!(TAG_TRACKS),
            ],
            "titles_loop",
        )
        .await
    }

    /// Fire-and-forget control RPC: send `params` to `player_id` and discard the result.
    async fn control(&self, player_id: &str, params: &[Value]) -> Result<()> {
        self.rpc(player_id, params).await?;
        Ok(())
    }

    // Playback controls
    pub async fn play(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("play")]).await
    }

    pub async fn pause(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("pause")]).await
    }

    pub async fn stop(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("stop")]).await
    }

    pub async fn next(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("playlist"), json!("index"), json!("+1")])
            .await
    }

    pub async fn prev(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("playlist"), json!("index"), json!("-1")])
            .await
    }

    pub async fn seek(&self, player_id: &str, seconds: f64) -> Result<()> {
        self.control(player_id, &[json!("time"), json!(seconds.max(0.0).floor())])
            .await
    }

    /// Seek relative to the current position. Stops at the start of the track; past its end the
    /// server skips to the next one.
    pub async fn seek_by(&self, player_id: &str, delta: i32) -> Result<()> {
        self.control(player_id, &[json!("time"), json!(format!("{delta:+}"))])
            .await
    }

    pub async fn set_volume(&self, player_id: &str, volume: u8) -> Result<()> {
        self.control(player_id, &[json!("mixer"), json!("volume"), json!(volume)])
            .await
    }

    /// Fetch volume and sync-group info for a player in a single RPC call. A negative volume means
    /// the player was muted at that level (e.g. from the web UI or a remote).
    pub async fn get_player_status_info(&self, player_id: &str) -> Result<(i16, Vec<String>)> {
        let result = self
            .rpc(player_id, &[json!("status"), json!("-"), json!(0)])
            .await?;
        let volume = result["mixer volume"].as_f64().unwrap_or(0.0).clamp(-100.0, 100.0) as i16;
        let mut ids = vec![];
        if let Some(master) = result["sync_master"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != player_id)
        {
            ids.push(master.to_string());
        }
        if let Some(slaves) = result["sync_slaves"].as_str().filter(|s| !s.is_empty()) {
            ids.extend(
                slaves
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty() && s != player_id),
            );
        }
        ids.sort();
        ids.dedup();
        Ok((volume, ids))
    }

    /// Add `joining_id` to `player_id`'s sync group (leaving any group it was in). The direction
    /// matters: LMS reads `A sync B` as "B joins A", so B takes over what A is playing.
    pub async fn sync_with(&self, player_id: &str, joining_id: &str) -> Result<()> {
        self.control(player_id, &[json!("sync"), json!(joining_id)])
            .await
    }

    pub async fn unsync(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("sync"), json!("-")]).await
    }

    pub async fn set_power(&self, player_id: &str, on: bool) -> Result<()> {
        self.control(player_id, &[json!("power"), json!(if on { 1 } else { 0 })])
            .await
    }

    pub async fn set_shuffle(&self, player_id: &str, value: u8) -> Result<()> {
        self.control(
            player_id,
            &[json!("playlist"), json!("shuffle"), json!(value)],
        )
        .await
    }

    pub async fn set_repeat(&self, player_id: &str, value: u8) -> Result<()> {
        self.control(
            player_id,
            &[json!("playlist"), json!("repeat"), json!(value)],
        )
        .await
    }

    // ---- Random Mix (RandomPlay plugin) ----

    /// Whether the server has the Random Mix plugin enabled, and which mix (if any) is running
    /// on `player_id` (normalized to `RandomMixKind`). Not-enabled → `(false, None)`.
    pub async fn random_mix_state(&self, player_id: &str) -> Result<(bool, Option<RandomMixKind>)> {
        let can = self.rpc("", &[json!("can"), json!("randomplay"), json!("?")]).await?;
        if !json_truthy(&can["_can"]) {
            return Ok((false, None));
        }
        let res = self.rpc(player_id, &[json!("randomplayisactive")]).await?;
        let active = match &res["_randomplayisactive"] {
            Value::String(s) => RandomMixKind::from_mode(s),
            _ => None,
        };
        Ok((true, active))
    }

    pub async fn start_random_mix(&self, player_id: &str, kind: RandomMixKind) -> Result<()> {
        self.control(player_id, &[json!("randomplay"), json!(kind.cli_mode())]).await
    }

    pub async fn stop_random_mix(&self, player_id: &str) -> Result<()> {
        self.control(player_id, &[json!("randomplay"), json!("disable")]).await
    }

    // ---- Don't Stop The Music ----

    /// The server's list of "Don't Stop The Music" providers for `player_id` (first entry is
    /// "Disabled"), with the currently selected one flagged. Empty when the plugin is missing.
    pub async fn dstm_providers(&self, player_id: &str) -> Result<Vec<DstmProvider>> {
        let can = self
            .rpc("", &[json!("can"), json!("dontstopthemusicsetting"), json!("?")])
            .await?;
        if !json_truthy(&can["_can"]) {
            return Ok(vec![]);
        }
        let res = self.rpc(player_id, &[json!("dontstopthemusicsetting")]).await?;
        Ok(parse_dstm_providers(&res))
    }

    pub async fn set_dstm_provider(&self, player_id: &str, value: &Value) -> Result<()> {
        self.control(
            player_id,
            &[json!("playerpref"), json!("plugin.dontstopthemusic:provider"), value.clone()],
        )
        .await
    }

    async fn playlistcontrol(
        &self,
        player_id: &str,
        cmd: &str,
        item_type: &str,
        id: &str,
    ) -> Result<()> {
        self.rpc(
            player_id,
            &[
                json!("playlistcontrol"),
                json!(format!("cmd:{}", cmd)),
                json!(format!("{}:{}", item_type, id)),
            ],
        )
        .await?;
        Ok(())
    }

    pub async fn play_track(&self, player_id: &str, track_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "load", "track_id", track_id)
            .await
    }

    pub async fn play_album(&self, player_id: &str, album_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "load", "album_id", album_id)
            .await
    }

    /// Load an album and start at `index`, its position in album order. The server maps that
    /// through its shuffle order; a separate `playlist index` would address the shuffled queue.
    pub async fn play_album_from(&self, player_id: &str, album_id: &str, index: usize) -> Result<()> {
        self.rpc(
            player_id,
            &[
                json!("playlistcontrol"),
                json!("cmd:load"),
                json!(format!("album_id:{album_id}")),
                json!(format!("play_index:{index}")),
            ],
        )
        .await?;
        Ok(())
    }

    pub async fn play_artist(&self, player_id: &str, artist_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "load", "artist_id", artist_id)
            .await
    }

    pub async fn play_folder(&self, player_id: &str, folder_id: u32) -> Result<()> {
        self.playlistcontrol(player_id, "load", "folder_id", &folder_id.to_string())
            .await
    }

    pub async fn play_track_index(&self, player_id: &str, index: usize) -> Result<()> {
        self.rpc(
            player_id,
            &[json!("playlist"), json!("index"), json!(index)],
        )
        .await?;
        Ok(())
    }

    async fn fetch_top_level_items(&self, cmd: &str, loop_key: &str) -> Result<Vec<RadioItem>> {
        let result = self
            .rpc("", &[json!(cmd), json!(0), json!(LIMIT_PLAYERS)])
            .await?;
        let items = result[loop_key].as_array().cloned().unwrap_or_default();
        let base = self.server_base_url();
        Ok(items
            .into_iter()
            .map(|v| RadioItem {
                name: v["name"].as_str().unwrap_or("").to_string(),
                item_type: "link".to_string(),
                url: None,
                cmd: v["cmd"].as_str().map(String::from),
                item_id: None,
                artwork_url: resolve_image_url(&v, &base),
                has_items: true,
                is_audio: false,
            })
            .collect())
    }

    /// Returns the list of installed apps (Spotify, Deezer, etc.).
    pub async fn get_apps(&self) -> Result<Vec<RadioItem>> {
        self.fetch_top_level_items("apps", "appss_loop").await
    }

    /// Returns the list of available radio services/plugins (TuneIn, etc.).
    pub async fn get_radio_services(&self) -> Result<Vec<RadioItem>> {
        self.fetch_top_level_items("radios", "radioss_loop").await
    }

    /// Browse into a radio service or subfolder.
    /// `cmd` is the XMLBrowser plugin command (e.g. "tunein").
    /// `item_id` is the opaque id to navigate into, or None for the top of that service.
    pub async fn browse_radio(
        &self,
        player_id: &str,
        cmd: &str,
        item_id: Option<&str>,
    ) -> Result<Vec<RadioItem>> {
        let base = self.server_base_url();
        let mut params = xmlbrowse_params(cmd, item_id, None);
        let mut items = Vec::new();
        for start in (0..MAX_BROWSE_ITEMS).step_by(LIMIT_BROWSE as usize) {
            params[2] = json!(start);
            let result = match self.rpc(player_id, &params).await {
                Ok(result) => result,
                Err(e) if start == 0 => return Err(e),
                Err(_) => break, // show what there is
            };
            let page = browse_loop(&result);
            let count = as_u64_loose(&result["count"]).unwrap_or(0);
            let done = page.is_empty() || start + LIMIT_BROWSE >= count;
            items.extend(page.iter().map(|v| parse_browse_item(v, &base, cmd)));
            if done {
                break;
            }
        }
        Ok(items)
    }

    pub async fn play_url_with_title(&self, player_id: &str, url: &str, title: &str) -> Result<()> {
        self.rpc(
            player_id,
            &[json!("playlist"), json!("play"), json!(url), json!(title)],
        )
        .await?;
        Ok(())
    }

    /// Run a `playlist` action ("play", "add" or "insert") on a browse item's source.
    /// `title` labels URL entries in the queue; XMLBrowser items carry their own metadata.
    pub async fn playlist_source(
        &self,
        player_id: &str,
        action: &str,
        src: &PlaySource,
        title: &str,
    ) -> Result<()> {
        let params = match src {
            PlaySource::Url(url) => vec![json!("playlist"), json!(action), json!(url), json!(title)],
            PlaySource::Item { cmd, id } => vec![
                json!(cmd),
                json!("playlist"),
                json!(action),
                json!(format!("item_id:{}", id)),
            ],
        };
        self.rpc(player_id, &params).await?;
        Ok(())
    }

    pub async fn add_track_to_queue(&self, player_id: &str, track_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "add", "track_id", track_id)
            .await
    }

    pub async fn add_album_to_queue(&self, player_id: &str, album_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "add", "album_id", album_id)
            .await
    }

    pub async fn add_artist_to_queue(&self, player_id: &str, artist_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "add", "artist_id", artist_id)
            .await
    }

    pub async fn add_folder_to_queue(&self, player_id: &str, folder_id: u32) -> Result<()> {
        self.playlistcontrol(player_id, "add", "folder_id", &folder_id.to_string())
            .await
    }

    pub async fn clear_queue(&self, player_id: &str) -> Result<()> {
        self.rpc(player_id, &[json!("playlist"), json!("clear")])
            .await?;
        Ok(())
    }

    pub async fn delete_queue_item(&self, player_id: &str, index: usize) -> Result<()> {
        self.rpc(
            player_id,
            &[json!("playlist"), json!("delete"), json!(index)],
        )
        .await?;
        Ok(())
    }

    /// Move the song at queue position `from` so that it ends up at position `to`.
    pub async fn move_queue_item(&self, player_id: &str, from: usize, to: usize) -> Result<()> {
        self.control(player_id, &[json!("playlist"), json!("move"), json!(from), json!(to)]).await
    }

    /// Save the player's queue as a playlist, replacing one of the same name.
    pub async fn save_queue(&self, player_id: &str, name: &str) -> Result<()> {
        let params = [json!("playlist"), json!("save"), json!(name), json!("silent:1")];
        let result = self.rpc(player_id, &params).await?;
        if as_u64_loose(&result["writeError"]).unwrap_or(0) > 0 {
            return Err(anyhow!("the server could not write the playlist"));
        }
        Ok(())
    }

    /// Turn the player off after `secs` seconds; 0 cancels the timer.
    pub async fn set_sleep(&self, player_id: &str, secs: u32) -> Result<()> {
        self.control(player_id, &[json!("sleep"), json!(secs)]).await
    }

    /// Remove all items before `idx` by repeatedly deleting index 0.
    pub async fn delete_queue_items_before(&self, player_id: &str, idx: usize) -> Result<()> {
        for _ in 0..idx {
            self.delete_queue_item(player_id, 0).await?;
        }
        Ok(())
    }

    /// Remove all items after `idx` by repeatedly deleting index `idx + 1`.
    pub async fn delete_queue_items_after(
        &self,
        player_id: &str,
        idx: usize,
        total: usize,
    ) -> Result<()> {
        for _ in (idx + 1)..total {
            self.delete_queue_item(player_id, idx + 1).await?;
        }
        Ok(())
    }

    pub async fn browse_music_folder(&self, folder_id: Option<u32>) -> Result<Vec<FolderItem>> {
        let mut params = vec![
            json!("musicfolder"),
            json!(0),
            json!(LIMIT_FULL),
            json!("tags:dltu"),
        ];
        if let Some(id) = folder_id {
            params.push(json!(format!("folder_id:{}", id)));
        }
        let result = self.rpc("", &params).await?;
        let items = result["folder_loop"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let ids = |v: &&Value| v["type"].as_str() == Some("track");
        let mut tracks = self.tracks_by_id(items.iter().filter(ids).map(|v| &v["id"])).await;
        Ok(items
            .into_iter()
            .filter_map(|v| {
                let id = v["id"].as_u64()? as u32;
                let filename = v["filename"].as_str()?.to_string();
                let item_type = match v["type"].as_str() {
                    Some("track") => FolderItemType::Track,
                    Some("playlist") => FolderItemType::Playlist,
                    _ => FolderItemType::Folder,
                };
                let duration = duration_secs(&v["duration"]).filter(|&d| d > 0.0);
                let url = v["url"].as_str().map(str::to_string);
                Some(FolderItem {
                    id,
                    filename,
                    item_type,
                    duration,
                    url,
                    track: tracks.remove(&id.to_string()).map(Box::new),
                })
            })
            .collect())
    }

    /// Resolve a representative cover URL for a music folder by finding the first track inside it
    /// (descending through up to a few levels of leading subfolders for album-of-discs layouts).
    /// Folder rows carry no coverid of their own, so this is the "use the first track's art"
    /// fallback. Returns `None` when no track with art is found. `count` receives the number of
    /// items directly in the folder.
    pub async fn get_folder_artwork(&self, folder_id: u32, count: &mut Option<u64>) -> Option<String> {
        let base = self.server_base_url();
        let mut current = folder_id;
        for _ in 0..4 {
            let mut result = self
                .rpc(
                    "",
                    &[
                        json!("musicfolder"),
                        json!(0),
                        json!(100),
                        json!(format!("folder_id:{}", current)),
                        json!("tags:dltc"),
                    ],
                )
                .await
                .ok()?;
            if current == folder_id {
                *count = as_u64_loose(&result["count"]);
            }
            let items = take_array(&mut result, "folder_loop");
            // First track wins — prefer its coverid, falling back to the track id (which LMS also
            // resolves to the same art).
            if let Some(cover) = items.iter().find_map(|v| {
                (v["type"].as_str() == Some("track")).then(|| {
                    crate::utils::json_id_to_opt_string(&v["coverid"])
                        .or_else(|| crate::utils::json_id_to_opt_string(&v["id"]))
                })?
            }) {
                return Some(crate::utils::music_image_url(&base, cover, "cover.jpg"));
            }
            // No direct tracks: descend into the first subfolder and try again.
            current = items.iter().find_map(|v| {
                (v["type"].as_str() != Some("track"))
                    .then(|| v["id"].as_u64())
                    .flatten()
            })? as u32;
        }
        None
    }

    pub async fn insert_track_next(&self, player_id: &str, track_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "insert", "track_id", track_id)
            .await
    }

    pub async fn add_to_favorites(&self, player_id: &str, url: &str, title: &str) -> Result<()> {
        self.rpc(
            player_id,
            &[
                json!("favorites"),
                json!("add"),
                json!(format!("url:{}", url)),
                json!(format!("title:{}", title)),
            ],
        )
        .await?;
        Ok(())
    }

    /// Search within a single LMS app/plugin using the XMLBrowser items API with a search filter.
    pub async fn search_app(
        &self,
        player_id: &str,
        cmd: &str,
        query: &str,
    ) -> Result<Vec<RadioItem>> {
        self.search_app_via_item(player_id, cmd, None, query).await
    }

    /// Search via a plugin's dedicated "New Search" item.
    /// Plugins like Spotty require `item_id:{search_item_id} search:{query}` rather
    /// than a bare `search:query` at the top level.
    pub async fn search_app_via_item(
        &self,
        player_id: &str,
        cmd: &str,
        item_id: Option<&str>,
        query: &str,
    ) -> Result<Vec<RadioItem>> {
        let params = xmlbrowse_params(cmd, item_id, Some(query));
        let result = self.rpc(player_id, &params).await?;
        let base = self.server_base_url();
        Ok(browse_loop(&result)
            .into_iter()
            .map(|v| parse_browse_item(&v, &base, cmd))
            .filter(|item| !item.name.is_empty())
            .collect())
    }

    /// The search command returns only names, so look up the rest. Whatever the server doesn't
    /// return here stays as it was found.
    async fn album_details(&self, found: Vec<Album>) -> Vec<Album> {
        if found.is_empty() {
            return found;
        }
        let ids = join_ids(found.iter().map(|a| &a.id));
        let params =
            [json!("albums"), json!(0), json!(LIMIT_BROWSE), json!(format!("album_id:{ids}")), json!(TAG_ALBUMS)];
        let full: Vec<Album> = self.fetch_list(&params, "albums_loop").await.unwrap_or_default();
        let mut by_id: std::collections::HashMap<String, Album> =
            full.into_iter().map(|a| (crate::utils::json_id_to_string(&a.id), a)).collect();
        found.into_iter().map(|a| by_id.remove(&crate::utils::json_id_to_string(&a.id)).unwrap_or(a)).collect()
    }

    /// [`Self::album_details`] for tracks.
    async fn track_details(&self, found: Vec<Track>) -> Vec<Track> {
        if found.is_empty() {
            return found;
        }
        let mut by_id = self.tracks_by_id(found.iter().filter_map(|t| t.id.as_ref())).await;
        found
            .into_iter()
            .map(|t| by_id.remove(&crate::utils::extract_id(t.id.as_ref())).unwrap_or(t))
            .collect()
    }

    /// The library's details of tracks, by id. Leaves out what it can't get.
    async fn tracks_by_id<'a>(
        &self,
        ids: impl Iterator<Item = &'a Value>,
    ) -> std::collections::HashMap<String, Track> {
        const AT_ONCE: usize = 500;
        let ids: Vec<&Value> = ids.collect();
        let mut by_id = std::collections::HashMap::new();
        for ids in ids.chunks(AT_ONCE) {
            let wanted = json!(format!("track_id:{}", join_ids(ids.iter().copied())));
            let params = [json!("titles"), json!(0), json!(AT_ONCE), wanted, json!(TAG_TRACKS)];
            let Ok(tracks) = self.fetch_list::<Track>(&params, "titles_loop").await else { break };
            by_id.extend(tracks.into_iter().map(|t| (crate::utils::extract_id(t.id.as_ref()), t)));
        }
        by_id
    }

    /// The library album called `title`, by `artist` if that is known. `None` unless exactly one fits.
    pub async fn find_album(&self, title: &str, artist: &str) -> Result<Option<String>> {
        let params = [json!("albums"), json!(0), json!(LIMIT_BROWSE), json!(format!("search:{title}")), json!(TAG_ALBUMS)];
        let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
        let mut albums: Vec<Album> = self.fetch_list(&params, "albums_loop").await?;
        albums.retain(|a| {
            same(&a.album, title) && (artist.is_empty() || a.artist.as_deref().is_some_and(|b| same(b, artist)))
        });
        Ok(match &albums[..] {
            [album] => crate::utils::json_id_to_opt_string(&album.id),
            _ => None,
        })
    }

    pub async fn playlist_track_count(&self, playlist_id: &str) -> Option<u64> {
        let id = json!(format!("playlist_id:{playlist_id}"));
        let result = self.rpc("", &[json!("playlists"), json!("tracks"), json!(0), json!(1), id]).await.ok()?;
        as_u64_loose(&result["count"])
    }

    pub async fn search_library(
        &self,
        query: &str,
    ) -> Result<(Vec<Artist>, Vec<Album>, Vec<Track>, Vec<Playlist>)> {
        const LIMIT: usize = 200;
        let lower = query.to_lowercase();
        // The server's own search doesn't cover playlists, so they are always matched by name here.
        let find_playlists = async {
            let all = self.get_playlists().await.unwrap_or_default();
            let found = all.into_iter().filter(|p| p.name.to_lowercase().contains(&lower));
            found.take(LIMIT).collect::<Vec<Playlist>>()
        };
        // Try FTS (full-text search) command first — fast when the index exists.
        let term = json!(format!("term:{}", query));
        let params = [json!("search"), json!(0), json!(LIMIT_BROWSE), term];
        let (found, playlists) = tokio::join!(self.rpc("", &params), find_playlists);
        if let Ok(result) = found
            && !result.is_null()
        {
            let artists = map_loop(&result, "contributors_loop", |v| {
                let name = v["contributor"].as_str()?.to_string();
                let id = v["contributor_id"].clone();
                if id.is_null() {
                    return None;
                }
                Some(Artist { id, artist: name, textkey: Value::Null })
            });

            let albums = map_loop(&result, "albums_loop", |v| {
                let name = v["album"].as_str()?.to_string();
                let id = v["album_id"].clone();
                if id.is_null() {
                    return None;
                }
                Some(Album {
                    id,
                    album: name,
                    artist: v["artist"].as_str().map(String::from),
                    artwork_track_id: v["artwork_track_id"].as_str().map(String::from),
                    artist_id: None,
                    year: Value::Null,
                    textkey: Value::Null,
                })
            });

            let tracks = map_loop(&result, "tracks_loop", |v| {
                let title = v["track"].as_str()?.to_string();
                let id = v["track_id"].clone();
                if id.is_null() {
                    return None;
                }
                Some(Track {
                    id: Some(id),
                    title,
                    artist: v["artist"].as_str().map(String::from),
                    album: v["album"].as_str().map(String::from),
                    duration: v["duration"].as_f64(),
                    album_id: None,
                    artist_id: None,
                    artwork_url: None,
                    pos: None,
                })
            });

            let (albums, tracks) = tokio::join!(self.album_details(albums), self.track_details(tracks));
            return Ok((artists, albums, tracks, playlists));
        }

        // FTS unavailable or returned null — fall back to fetching all items and
        // filtering by name client-side.  All three fetches run concurrently.
        let (art_res, alb_res, trk_res) = tokio::join!(
            self.get_artists(),
            self.get_albums(None),
            self.get_all_tracks(),
        );
        let artists: Vec<Artist> = art_res
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.artist.to_lowercase().contains(&lower))
            .take(LIMIT)
            .collect();

        let albums: Vec<Album> = alb_res
            .unwrap_or_default()
            .into_iter()
            .filter(|a| {
                a.album.to_lowercase().contains(&lower)
                    || a.artist
                        .as_deref()
                        .is_some_and(|ar| ar.to_lowercase().contains(&lower))
            })
            .take(LIMIT)
            .collect();

        let tracks: Vec<Track> = trk_res
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                t.title.to_lowercase().contains(&lower)
                    || t.artist
                        .as_deref()
                        .is_some_and(|ar| ar.to_lowercase().contains(&lower))
                    || t.album
                        .as_deref()
                        .is_some_and(|al| al.to_lowercase().contains(&lower))
            })
            .take(LIMIT)
            .collect();


        Ok((artists, albums, tracks, playlists))
    }

    pub async fn play_playlist(&self, player_id: &str, playlist_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "load", "playlist_id", playlist_id)
            .await
    }

    pub async fn add_playlist_to_queue(&self, player_id: &str, playlist_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "add", "playlist_id", playlist_id)
            .await
    }

    pub async fn insert_playlist_next(&self, player_id: &str, playlist_id: &str) -> Result<()> {
        self.playlistcontrol(player_id, "insert", "playlist_id", playlist_id)
            .await
    }

    pub async fn fetch_image_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let creds = self.credentials.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut req = self.client.get(url);
        // Artwork URLs often point at third-party hosts (station logos, podcast covers). The
        // LMS login must only ever go to the LMS server itself.
        if let Some((user, pass)) = creds
            && same_origin(url, &self.server_base_url())
        {
            req = req.basic_auth(user, Some(pass));
        }
        let bytes = check_status(req.send().await?)?.bytes().await?;
        Ok(bytes.to_vec())
    }

    pub async fn server_status(&self) -> Result<()> {
        let result = self
            .rpc("", &[json!("serverstatus"), json!(0), json!(0)])
            .await?;
        if result.is_null() {
            return Err(anyhow!("no response from server"));
        }
        Ok(())
    }

    pub async fn get_server_info(&self) -> Result<ServerInfo> {
        let result = self
            .rpc("", &[json!("serverstatus"), json!(0), json!(0)])
            .await?;
        if result.is_null() {
            return Err(anyhow!("no response from server"));
        }
        Ok(serde_json::from_value(result)?)
    }

    pub async fn get_players_detailed(&self) -> Result<Vec<PlayerDetail>> {
        let mut result = self
            .rpc("", &[json!("players"), json!(0), json!(LIMIT_PLAYERS)])
            .await?;
        let count = result["count"].as_u64().unwrap_or(0);
        if count == 0 {
            return Ok(vec![]);
        }
        let players: Vec<PlayerDetail> = serde_json::from_value(result["players_loop"].take())?;
        Ok(players)
    }

    /// Fetch the currently-playing cover art URL for a Radio Paradise channel.
    /// `chan`: 0=Main Mix, 1=Mellow Mix, 2=Rock Mix, 3=World Mix.
    pub async fn fetch_radio_paradise_art_url(&self, chan: u8) -> Result<String> {
        let url = format!(
            "https://api.radioparadise.com/api/now_playing?chan={}",
            chan
        );
        let resp: Value = self.client.get(&url).send().await?.json().await?;
        resp["cover"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .ok_or_else(|| anyhow::anyhow!("no cover in RP response"))
    }
}

/// Whether both URLs share scheme, host and port. `false` when either fails to parse.
fn same_origin(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

/// Build a `RadioItem` from a browse/search result JSON object.
/// `default_cmd` is used as the fallback when the server doesn't include a `cmd` field.
fn parse_browse_item(v: &Value, base: &str, default_cmd: &str) -> RadioItem {
    // XMLBrowser only emits `name` when the item has one; RSS-derived items (podcast
    // episodes) carry just a `title`.
    let name = [&v["name"], &v["title"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    let url = v["url"].as_str().map(String::from);
    let is_audio = v["isaudio"].as_u64().unwrap_or(0) > 0;
    // An untyped audio item without a URL (podcast episode backed by an enclosure) gets
    // hasitems:1 from XMLBrowser's "type is not text/audio" rule, but it's a playable leaf.
    let untyped_audio_leaf = v["type"].is_null() && is_audio && url.is_none();
    RadioItem {
        name,
        item_type: if untyped_audio_leaf { "audio" } else { v["type"].as_str().unwrap_or("link") }
            .to_string(),
        url,
        cmd: v["cmd"]
            .as_str()
            .map(String::from)
            .or_else(|| Some(default_cmd.to_string())),
        item_id: crate::utils::json_id_to_opt_string(&v["id"]),
        artwork_url: resolve_image_url(v, base),
        has_items: !untyped_audio_leaf && v["hasitems"].as_u64().unwrap_or(0) > 0,
        is_audio,
    }
}

fn join_ids<'a>(ids: impl Iterator<Item = &'a Value>) -> String {
    ids.map(crate::utils::json_id_to_string).collect::<Vec<_>>().join(",")
}

/// Build the common XMLBrowser parameter list: `<cmd> items 0 LIMIT_BROWSE want_url:1`,
/// optionally appending `search:<query>` and `item_id:<id>` tags. The trailing `key:value`
/// tokens are order-independent named args as far as LMS is concerned.
fn xmlbrowse_params(cmd: &str, item_id: Option<&str>, search: Option<&str>) -> Vec<Value> {
    let mut params = vec![
        json!(cmd),
        json!("items"),
        json!(0),
        json!(LIMIT_BROWSE),
        json!("want_url:1"),
    ];
    if let Some(q) = search {
        params.push(json!(format!("search:{}", q)));
    }
    if let Some(id) = item_id {
        params.push(json!(format!("item_id:{}", id)));
    }
    params
}

/// Map the JSON array stored under `key` through `f`, dropping `None` results; empty `Vec`
/// if the key is absent or not an array.
fn map_loop<T>(result: &Value, key: &str, f: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    result[key]
        .as_array()
        .map(|arr| arr.iter().filter_map(&f).collect())
        .unwrap_or_default()
}

/// Consume the array stored under `key`, leaving `Null` behind; empty `Vec` if absent.
fn take_array(value: &mut Value, key: &str) -> Vec<Value> {
    value[key]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default()
}

/// Read a duration given as seconds (number or string) or, as `musicfolder` does, as "[h:]m:ss".
fn duration_secs(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s
            .split(':')
            .try_fold(0.0, |total, part| Some(total * 60.0 + part.trim().parse::<f64>().ok()?)),
        _ => v.as_f64(),
    }
}

/// Coerce a JSON value that may be a number or a numeric string into `u64`.
fn as_u64_loose(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Extract the item array from an XMLBrowser response, returned by the server under either
/// `loop_loop` or `item_loop` depending on the plugin.
fn browse_loop(result: &Value) -> Vec<Value> {
    result["loop_loop"]
        .as_array()
        .or_else(|| result["item_loop"].as_array())
        .cloned()
        .unwrap_or_default()
}

/// Resolve a track/cover artwork URL from an LMS item JSON object: prefer an explicit
/// `artwork_url` (resolving a leading-`/` relative path against `base`), otherwise fall
/// back to `artwork_track_id`/`id` as `{base}/music/{id}/cover.jpg`.
fn cover_url(v: &Value, base: &str) -> Option<String> {
    if let Some(url) = v["artwork_url"].as_str().filter(|s| !s.is_empty()) {
        return Some(if url.starts_with('/') {
            format!("{}{}", base, url)
        } else {
            url.to_string()
        });
    }
    let cover_id = crate::utils::json_id_to_opt_string(&v["artwork_track_id"])
        .or_else(|| crate::utils::json_id_to_opt_string(&v["id"]));
    cover_id.map(|id| crate::utils::music_image_url(base, id, "cover.jpg"))
}

/// Extract an image URL from a JSON item value, resolving relative paths against `base`.
fn resolve_image_url(v: &Value, base: &str) -> Option<String> {
    let raw = v["image"]
        .as_str()
        .or_else(|| v["icon"].as_str())
        .or_else(|| v["artwork_url"].as_str())?;
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        Some(raw.to_string())
    } else if raw.starts_with('/') {
        Some(format!("{}{}", base, raw))
    } else {
        // relative path without leading slash (e.g. plugin icons like "plugins/Foo/icon.png")
        Some(format!("{}/{}", base, raw))
    }
}

/// Loose JSON truthiness for LMS flags, which arrive as `1`, `"1"` or `true`.
fn json_truthy(v: &Value) -> bool {
    v.as_bool().unwrap_or(false) || as_u64_loose(v).is_some_and(|n| n != 0)
}

/// Parse a `dontstopthemusicsetting` response into providers.
fn parse_dstm_providers(result: &Value) -> Vec<DstmProvider> {
    result["item_loop"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let value = it["actions"]["do"]["cmd"].get(2)?.clone();
                    Some(DstmProvider {
                        label: it["text"].as_str().unwrap_or_default().to_string(),
                        value,
                        selected: json_truthy(&it["radio"]),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::MockLms;

    const BASE: &str = "http://lms:9000";

    #[test]
    fn browse_item_parses_fields_and_defaults() {
        let v = json!({
            "name": "BBC", "type": "audio", "url": "http://s/1", "id": 7,
            "hasitems": 0, "isaudio": 1, "image": "/imageproxy/x.png"
        });
        let item = parse_browse_item(&v, BASE, "radio");
        assert_eq!(item.name, "BBC");
        assert_eq!(item.cmd.as_deref(), Some("radio"));
        assert_eq!(item.item_id.as_deref(), Some("7"));
        assert_eq!(item.artwork_url.as_deref(), Some("http://lms:9000/imageproxy/x.png"));
        assert!(item.is_audio && !item.has_items);

        // Podcast episode: title only, audio via enclosure (no url), hasitems forced to 1.
        let ep = parse_browse_item(
            &json!({"id": "abc.3", "title": "Episode 1", "isaudio": 1, "hasitems": 1}),
            BASE,
            "podcasts",
        );
        assert_eq!(ep.name, "Episode 1");
        assert_eq!(ep.item_type, "audio");
        assert!(!ep.has_items && ep.is_playable() && ep.plays_by_id() && !ep.is_navigable());
        assert_eq!(
            ep.play_source(),
            Some(PlaySource::Item { cmd: "podcasts".into(), id: "abc.3".into() })
        );
        assert_eq!(item.play_source(), Some(PlaySource::Url("http://s/1".into())));

        // Resumable episode: typed "link" with a sub-menu — stays navigable.
        let resumable = parse_browse_item(
            &json!({"id": "abc.4", "title": "Ep 2", "type": "link", "isaudio": 1, "hasitems": 1}),
            BASE,
            "podcasts",
        );
        assert!(resumable.is_navigable() && !resumable.plays_by_id());
        assert_eq!(resumable.play_source(), None);

        let bare = parse_browse_item(&json!({}), BASE, "apps");
        assert_eq!(bare.item_type, "link");
        assert_eq!(bare.item_id, None);
        assert_eq!(bare.artwork_url, None);
    }

    // Regression: the query used a sort LMS doesn't know, so the list was really the artists of the
    // alphabetically first tracks.
    #[tokio::test]
    async fn recent_artists_are_sorted_by_last_played() {
        let lms = MockLms::start_with(|_| {
            json!({"titles_loop": [
                {"id": 1, "title": "z", "artist": "Wailers", "artist_id": "9"},
                {"id": 2, "title": "a", "artist": "Wailers", "artist_id": "9"},
                {"id": 3, "title": "no artist"},
                {"id": 4, "title": "m", "artist": "Abba", "artist_id": "4"},
                {"id": 5, "title": "b", "artist": "Sting", "artist_id": "5"},
            ]})
        })
        .await;
        let client = LmsClient::new(lms.url(), None);
        let artists = client.get_recently_played_artists(2).await.unwrap();
        let got: Vec<_> = artists.iter().map(|a| (a.artist.as_str(), &a.id)).collect();
        assert_eq!(got, [("Wailers", &json!("9")), ("Abba", &json!("4"))]);

        let calls = lms.calls();
        let params = calls[0][1].as_array().unwrap();
        assert!(params.contains(&json!("sort:sql=tracks_persistent.lastplayed DESC")));
        assert!(params.contains(&json!("tags:asR")), "the sort needs the join that R triggers");
    }

    // Regression: only the first 500 tracks were fetched, so longer queues were cut off and
    // "Remove songs after this" left everything past the cut behind.
    #[tokio::test]
    async fn the_whole_queue_is_fetched() {
        for total in [0usize, 1, 500, 501, 1200] {
            let lms = MockLms::start_with(move |params| {
                let start = params[1][1].as_u64().unwrap() as usize;
                let count = params[1][2].as_u64().unwrap() as usize;
                let rows: Vec<Value> = (start..total.min(start + count))
                    .map(|i| json!({"id": i, "title": format!("t{i}")}))
                    .collect();
                json!({"playlist_tracks": total, "playlist_loop": rows})
            })
            .await;
            let queue = LmsClient::new(lms.url(), None).get_queue("A").await.unwrap();
            assert_eq!(queue.len(), total);
            assert!(queue.iter().enumerate().all(|(i, t)| t.title == format!("t{i}")));
        }
    }

    #[tokio::test]
    async fn a_queue_that_shrinks_while_loading_does_not_loop_forever() {
        let lms = MockLms::start_with(|params| match params[1][1].as_u64() {
            Some(0) => json!({"playlist_tracks": 900, "playlist_loop": [{"id": 1, "title": "t"}]}),
            _ => json!({"playlist_tracks": 900}),
        })
        .await;
        assert_eq!(LmsClient::new(lms.url(), None).get_queue("A").await.unwrap().len(), 1);
    }

    #[test]
    fn same_origin_needs_matching_scheme_host_and_port() {
        assert!(same_origin("http://lms:9000/music/1/cover.jpg", BASE));
        assert!(same_origin("http://LMS:9000/x", BASE));
        assert!(!same_origin("http://lms:9001/x", BASE));
        assert!(!same_origin("https://lms:9000/x", BASE));
        assert!(!same_origin("http://lms.evil.com:9000/x", BASE));
        assert!(!same_origin("http://lms:9000@evil.com/x", BASE));
        assert!(!same_origin("not a url", BASE));
    }

    // Regression: every image request carried the LMS login, including station logos and podcast
    // covers hosted elsewhere.
    #[tokio::test]
    async fn lms_credentials_are_not_sent_to_other_hosts() {
        let lms = MockLms::start().await;
        let cdn = MockLms::start().await;
        let client = LmsClient::new(lms.url(), Some(("user".into(), "secret".into())));

        client.fetch_image_bytes(&format!("{}/logo.png", cdn.base())).await.unwrap();
        client.fetch_image_bytes(&format!("{}/music/1/cover.jpg", lms.base())).await.unwrap();

        let has_auth = |r: &String| r.to_lowercase().contains("authorization:");
        assert_eq!(cdn.requests().len(), 1);
        assert!(!cdn.requests().iter().any(has_auth), "login leaked to a third-party host");
        assert!(lms.requests().iter().all(has_auth), "the LMS server still needs the login");
    }

    #[test]
    fn image_urls_resolve_against_base() {
        assert_eq!(
            resolve_image_url(&json!({"icon": "plugins/Foo/icon.png"}), BASE).as_deref(),
            Some("http://lms:9000/plugins/Foo/icon.png")
        );
        assert_eq!(
            resolve_image_url(&json!({"image": "https://cdn/x.jpg"}), BASE).as_deref(),
            Some("https://cdn/x.jpg")
        );
        assert_eq!(resolve_image_url(&json!({"image": ""}), BASE), None);
    }

    #[test]
    fn xmlbrowse_params_append_optional_tags() {
        let p = xmlbrowse_params("tunein", Some("1.2"), Some("jazz"));
        assert_eq!(p[0], json!("tunein"));
        assert_eq!(p[3], json!(LIMIT_BROWSE));
        assert!(p.contains(&json!("search:jazz")));
        assert!(p.contains(&json!("item_id:1.2")));
        assert_eq!(xmlbrowse_params("tunein", None, None).len(), 5);
    }

    // Regression: the server sends folder durations as text, which was read as "no duration".
    #[test]
    fn durations_are_read_from_numbers_and_text() {
        assert_eq!(duration_secs(&json!(155.5)), Some(155.5));
        assert_eq!(duration_secs(&json!("155.5")), Some(155.5));
        assert_eq!(duration_secs(&json!("2:35")), Some(155.0));
        assert_eq!(duration_secs(&json!("1:02:35")), Some(3755.0));
        assert_eq!(duration_secs(&json!("")), None);
        assert_eq!(duration_secs(&Value::Null), None);
    }

    // Regression: "Greatest Hits" was listed without saying whose, as the search returns names only.
    #[tokio::test]
    async fn search_results_come_with_their_artist() {
        let lms = MockLms::start_with(|params| match params[1][0].as_str() {
            Some("search") => json!({
                "albums_loop": [{"album_id": 1, "album": "Greatest Hits"}, {"album_id": 2, "album": "Gone"}],
                "tracks_loop": [{"track_id": 5, "track": "Hit"}],
            }),
            Some("albums") => json!({"albums_loop": [{"id": 1, "album": "Greatest Hits", "artist": "Queen", "year": "1981"}]}),
            Some("titles") => json!({"titles_loop": [{"id": 5, "title": "Hit", "artist": "Queen", "album_id": "1"}]}),
            _ => json!({}),
        })
        .await;
        let (_, albums, tracks, _) = LmsClient::new(lms.url(), None).search_library("hit").await.unwrap();
        assert_eq!(albums.iter().map(Album::subtitle).collect::<Vec<_>>(), ["Queen · 1981", ""]);
        assert_eq!(tracks[0].artist.as_deref(), Some("Queen"));
        assert!(lms.calls().iter().any(|c| c[1][3] == "album_id:1,2"));
    }

    // Regression: one item the app couldn't read emptied the whole list.
    #[tokio::test]
    async fn an_unreadable_item_does_not_empty_the_list() {
        let lms = MockLms::start_with(|_| json!({"artists_loop": [
            {"id": 1, "artist": "Abba"}, {"id": 2, "artist": null}, {"id": 3, "artist": "Queen"},
        ]}))
        .await;
        let artists = LmsClient::new(lms.url(), None).get_artists().await.unwrap();
        assert_eq!(artists.iter().map(|a| a.artist.as_str()).collect::<Vec<_>>(), ["Abba", "Queen"]);
    }

    // Regression: only the first 200 entries of a radio, app or favourites list were shown.
    #[tokio::test]
    async fn long_browse_lists_are_fetched_to_the_end() {
        let lms = MockLms::start_with(|params| {
            let (start, n) = (params[1][2].as_u64().unwrap(), params[1][3].as_u64().unwrap());
            let page: Vec<Value> =
                (start..(start + n).min(450)).map(|i| json!({"name": format!("s{i}")})).collect();
            json!({"count": 450, "loop_loop": page})
        })
        .await;
        let items = LmsClient::new(lms.url(), None).browse_radio("A", "app", None).await.unwrap();
        assert_eq!(items.len(), 450);
        assert!(items.iter().enumerate().all(|(i, item)| item.name == format!("s{i}")));
        assert_eq!(lms.calls().len(), 3);
    }

    #[test]
    fn browse_loop_accepts_either_key() {
        assert_eq!(browse_loop(&json!({"item_loop": [1, 2]})).len(), 2);
        assert_eq!(browse_loop(&json!({"loop_loop": [1]})).len(), 1);
        assert!(browse_loop(&json!({})).is_empty());
    }

    #[test]
    fn loose_u64_and_take_array() {
        assert_eq!(as_u64_loose(&json!("42")), Some(42));
        assert_eq!(as_u64_loose(&json!(3)), Some(3));
        assert_eq!(as_u64_loose(&json!("x")), None);
        let mut v = json!({"a": [1, 2, 3]});
        assert_eq!(take_array(&mut v, "a").len(), 3);
        assert!(take_array(&mut v, "missing").is_empty());
    }

    #[test]
    fn album_cover_prefers_coverid() {
        let a: Album =
            serde_json::from_value(json!({"id": 5, "album": "A", "artwork_track_id": "abc"}))
                .unwrap();
        assert_eq!(a.cover_url(BASE), "http://lms:9000/music/abc/cover.jpg");
        let b: Album = serde_json::from_value(json!({"id": 5, "album": "A"})).unwrap();
        assert_eq!(b.cover_url(BASE), "http://lms:9000/music/5/cover.jpg");
    }

    #[test]
    fn random_mix_modes_roundtrip() {
        use RandomMixKind::*;
        for k in [Tracks, Albums, Artists, Years] {
            assert_eq!(RandomMixKind::from_mode(k.cli_mode()), Some(k));
        }
        assert_eq!(RandomMixKind::from_mode("track"), Some(RandomMixKind::Tracks));
        assert_eq!(RandomMixKind::from_mode("contributor"), Some(RandomMixKind::Artists));
        assert_eq!(RandomMixKind::from_mode("0"), None);
    }

    #[test]
    fn dstm_providers_parse() {
        let r = json!({"item_loop": [
            {"text": "Disabled", "radio": 0,
             "actions": {"do": {"cmd": ["playerpref", "plugin.dontstopthemusic:provider", 0]}}},
            {"text": "Spotify", "radio": 1,
             "actions": {"do": {"cmd": ["playerpref", "plugin.dontstopthemusic:provider", "SPOTTY"]}}},
            {"text": "broken"}
        ]});
        let p = parse_dstm_providers(&r);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].value, json!(0));
        assert!(!p[0].selected);
        assert_eq!(p[1].value, json!("SPOTTY"));
        assert!(p[1].selected);
    }
}
