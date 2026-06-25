use mpris::PlayerFinder;
use std::time::Duration;

fn download_art(url: &str) -> Option<Vec<u8>> {
    println!("Attempting to download art from: {}", url);
    if url.starts_with("file://") {
        let path = url.strip_prefix("file://")?;
        std::fs::read(path).ok()
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| { println!("Client build error: {:?}", e); e }).ok()?;
        let resp = client.get(url).send().map_err(|e| { println!("Send request error: {:?}", e); e }).ok()?;
        println!("Response status: {:?}", resp.status());
        if resp.status().is_success() {
            resp.bytes().map_err(|e| { println!("Bytes conversion error: {:?}", e); e }).ok().map(|b| b.to_vec())
        } else {
            None
        }
    } else {
        std::fs::read(url).ok()
    }
}

fn main() {
    println!("Searching for Spotify...");
    let finder = PlayerFinder::new().expect("Failed to create PlayerFinder");
    let players = finder.iter_players().expect("Failed to list players");
    
    for player in players {
        if let Ok(player) = player {
            if player.identity() == "Spotify" || player.bus_name().contains("spotify") {
                println!("--- Spotify details ---");
                println!("Is running: {}", player.is_running());
                println!("Playback status: {:?}", player.get_playback_status());
                match player.get_metadata() {
                    Ok(meta) => {
                        println!("Title: {:?}", meta.title());
                        println!("Artist: {:?}", meta.artists());
                        println!("Album: {:?}", meta.album_name());
                        if let Some(url) = meta.art_url() {
                            match download_art(url) {
                                Some(bytes) => {
                                    println!("Successfully downloaded cover art: {} bytes", bytes.len());
                                }
                                None => {
                                    println!("Failed to download cover art!");
                                }
                            }
                        } else {
                            println!("No art URL available.");
                        }
                    }
                    Err(e) => {
                        println!("Failed to get metadata: {:?}", e);
                    }
                }
            }
        }
    }
}
