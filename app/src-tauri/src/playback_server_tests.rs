use super::*;
use axum::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, HOST, ORIGIN};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

struct WireFixture {
    _directory: tempfile::TempDir,
    roots: Arc<MediaRoots>,
    metrics: Arc<PlaybackMetrics>,
    base: String,
    routes: Vec<(&'static str, String, &'static str)>,
}

impl WireFixture {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir_all(root.join("games/1786000000")).unwrap();
        std::fs::create_dir_all(root.join("games/1786000001")).unwrap();
        std::fs::create_dir_all(root.join("clips")).unwrap();
        std::fs::create_dir_all(root.join("ddragon/15.1.1/icons/item")).unwrap();
        for name in [
            "games/1786000000/video.mp4",
            "clips/1786000000_1786000010.mp4",
            "clips/1786000000_1786000010.jpg",
            "input.wav",
        ] {
            std::fs::write(root.join(name), b"0123456789abcdef").unwrap();
        }
        std::fs::write(root.join("games/1786000001/video.mp4"), b"").unwrap();
        std::fs::write(
            root.join("ddragon/15.1.1/icons/item/1001.png"),
            b"\x89PNG\r\n\x1a\nfixture",
        )
        .unwrap();
        let roots = Arc::new(MediaRoots::new(root.to_path_buf()).unwrap());
        let token = roots
            .register_imported_music_preview(root.join("input.wav"))
            .unwrap();
        let metrics = Arc::new(PlaybackMetrics::default());
        let base = start(
            BoundServer::bind().unwrap(),
            Arc::clone(&roots),
            Arc::clone(&metrics),
            root.join("ddragon"),
            #[cfg(feature = "replay-benchmark")]
            None,
            false,
        )
        .await
        .unwrap();
        let routes = vec![
            (
                "game",
                "/games/1786000000/video.mp4".to_owned(),
                "video/mp4",
            ),
            (
                "clip",
                "/clips/1786000000_1786000010.mp4".to_owned(),
                "video/mp4",
            ),
            (
                "thumbnail",
                "/clips/1786000000_1786000010.jpg".to_owned(),
                "image/jpeg",
            ),
            ("music", "/music/momentum.mp3".to_owned(), "audio/mpeg"),
            ("import", format!("/music-preview/{token}"), "audio/wav"),
            ("probe", "/probe/hevc.mp4".to_owned(), "video/mp4"),
            (
                "ddragon",
                "/ddragon/15.1.1/item/1001".to_owned(),
                "image/png",
            ),
        ];
        Self {
            _directory: directory,
            roots,
            metrics,
            base,
            routes,
        }
    }

    fn origin(&self) -> &str {
        self.base.split("/cap/").next().unwrap()
    }
    fn authority(&self) -> &str {
        self.origin().strip_prefix("http://").unwrap()
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap()
}

#[tokio::test]
async fn previous_patch_artwork_remains_revalidatable() {
    let fixture = WireFixture::start().await;
    let cache = fixture._directory.path().join("ddragon");
    let current = cache.join("15.2.1");
    std::fs::create_dir_all(current.join("icons/item")).unwrap();
    for version in ["15.1.1", "15.2.1"] {
        std::fs::write(
            cache.join(version).join("item.json"),
            br#"{"data":{"1001":{"name":"Boots"}}}"#,
        )
        .unwrap();
    }
    let url = format!("{}/ddragon/15.2.1/item/1001", fixture.base);
    let client = client();
    let stale = client.get(&url).send().await.unwrap();
    assert_eq!(stale.status(), StatusCode::OK);
    assert_eq!(stale.headers()[CACHE_CONTROL], "no-store");
    assert_eq!(
        stale.bytes().await.unwrap().as_ref(),
        b"\x89PNG\r\n\x1a\nfixture"
    );
    std::fs::write(
        current.join("icons/item/1001.png"),
        b"\x89PNG\r\n\x1a\nnew patch",
    )
    .unwrap();
    let exact = client.get(&url).send().await.unwrap();
    assert_eq!(exact.status(), StatusCode::OK);
    assert_eq!(
        exact.headers()[CACHE_CONTROL],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(
        exact.bytes().await.unwrap().as_ref(),
        b"\x89PNG\r\n\x1a\nnew patch"
    );
}

fn indexed_fixture(path: &Path, prefix: &'static [u8]) -> Arc<IndexedRecording> {
    let facts = playback_file::file_facts(&std::fs::File::open(path).unwrap()).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/preprod-library/library/games/1792431584/metadata.json"
    ))
    .unwrap();
    Arc::new(IndexedRecording {
        facts,
        timeline: serde_json::from_value(metadata["media_timeline"].clone()).unwrap(),
        index: ReplayIndex {
            prefix: Bytes::from_static(prefix),
            source_start: 4,
            length: 14,
        },
    })
}

#[tokio::test]
async fn indexed_ranges_survive_cache_eviction_until_the_viewer_releases_them() {
    let fixture = WireFixture::start().await;
    let roots = &fixture.roots;
    let root = roots.output_root();
    let epoch = roots.replay_lease_epoch();
    let game = "1786000000";
    let path = game_video_path(&root, game);
    let active = indexed_fixture(&path, b"MP");
    let lease = roots
        .lease_replay_index(epoch, &root, game.into(), Arc::clone(&active))
        .unwrap();
    for _ in 0..INDEX_CACHE_CAPACITY {
        let disposable = roots
            .lease_replay_index(epoch, &root, game.into(), indexed_fixture(&path, b"XX"))
            .unwrap();
        roots.release_replay_index(&disposable);
    }
    assert!(
        !roots
            .output_directory
            .read()
            .unwrap()
            .indexes
            .iter()
            .any(|entry| Arc::ptr_eq(entry, &active))
    );

    let client = client();
    let base = &fixture.base;
    let url = format!("{base}/games/{game}/video.mp4?qb_index={lease}&qb_playback_session=1");
    let response = client
        .get(&url)
        .header(RANGE, "bytes=1-4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[CONTENT_RANGE], "bytes 1-4/14");
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"P456");
    let head = client
        .head(&url)
        .header(RANGE, "bytes=-2")
        .send()
        .await
        .unwrap();
    assert_eq!(head.headers()[CONTENT_RANGE], "bytes 12-13/14");
    assert!(head.bytes().await.unwrap().is_empty());
    for invalid in [
        format!("{url}&qb_index={lease}"),
        format!("{base}/games/1786000001/video.mp4?qb_index={lease}"),
    ] {
        assert_eq!(
            client.get(invalid).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    roots.release_replay_index(&lease);
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let lease = roots
        .lease_replay_index(epoch, &root, game.into(), active)
        .unwrap();
    let url = format!("{base}/games/{game}/video.mp4?qb_index={lease}");
    std::fs::write(&path, b"changed").unwrap();
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let raw = client
        .get(format!("{base}/games/{game}/video.mp4"))
        .send()
        .await
        .unwrap();
    assert_eq!(raw.bytes().await.unwrap().as_ref(), b"changed");
}

#[tokio::test]
async fn reloading_the_viewer_reclaims_leases_and_blocks_stale_preparation() {
    let fixture = WireFixture::start().await;
    let roots = &fixture.roots;
    let root = roots.output_root();
    let game = "1786000000";
    let recording = indexed_fixture(&game_video_path(&root, game), b"MP");
    let old_epoch = roots.replay_lease_epoch();
    let acquire =
        |epoch| roots.lease_replay_index(epoch, &root, game.into(), Arc::clone(&recording));
    let leases: Vec<_> = (0..INDEX_LEASE_CAPACITY)
        .map(|_| acquire(old_epoch).unwrap())
        .collect();
    assert!(acquire(old_epoch).is_none());

    roots.reset_replay_leases();
    assert!(acquire(old_epoch).is_none());
    for token in leases {
        assert!(
            roots
                .replay_delivery(game, Some(&format!("qb_index={token}")))
                .is_none()
        );
    }
    let cached = roots
        .prepare_replay_index(&root, game, &recording.timeline)
        .unwrap();
    assert!(Arc::ptr_eq(&cached, &recording));
    assert!(acquire(roots.replay_lease_epoch()).is_some());
}

#[tokio::test]
async fn every_route_enforces_the_same_capability_and_http_contract() {
    let fixture = WireFixture::start().await;
    let client = client();
    for (label, route, content_type) in &fixture.routes {
        let url = format!("{}{route}", fixture.base);
        let response = client
            .get(&url)
            .header(ORIGIN, playback_policy::PRODUCTION_ORIGIN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{label}");
        assert_eq!(response.headers()[CONTENT_TYPE], *content_type);
        assert_eq!(
            response.headers()[ACCESS_CONTROL_ALLOW_ORIGIN],
            playback_policy::PRODUCTION_ORIGIN
        );
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        let cache_policy = if *label == "ddragon" {
            "private, max-age=31536000, immutable"
        } else {
            "no-store"
        };
        assert_eq!(response.headers()[CACHE_CONTROL], cache_policy);
        let bytes = response.bytes().await.unwrap();
        let head = client.head(&url).send().await.unwrap();
        assert_eq!(head.status(), StatusCode::OK, "{label}");
        assert_eq!(head.headers()[CACHE_CONTROL], cache_policy);
        // reqwest::content_length reports the body size hint (zero for HEAD),
        // while the wire header must describe the corresponding GET resource.
        assert_eq!(head.headers()[CONTENT_LENGTH], bytes.len().to_string());
        assert!(head.bytes().await.unwrap().is_empty());
        for method in [Method::GET, Method::HEAD] {
            let range = client
                .request(method.clone(), format!("{url}?qb_playback_session=load-1"))
                .header(RANGE, "bytes=1-3")
                .send()
                .await
                .unwrap();
            assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT, "{label}");
            assert_eq!(range.headers()[CACHE_CONTROL], cache_policy);
            assert_eq!(
                range.headers()[CONTENT_RANGE],
                format!("bytes 1-3/{}", bytes.len())
            );
            let part = range.bytes().await.unwrap();
            if method == Method::GET {
                assert_eq!(&part[..], &bytes[1..4]);
            } else {
                assert!(part.is_empty());
            }
        }
        let response = client
            .get(&url)
            .header(RANGE, "bytes=999999999-")
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::RANGE_NOT_SATISFIABLE,
            "{label}"
        );
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[CONTENT_RANGE],
            format!("bytes */{}", bytes.len())
        );
        for candidate in [
            format!("{}{route}", fixture.origin()),
            format!("{}/cap/wrong{route}", fixture.origin()),
        ] {
            let denied = client.get(candidate).send().await.unwrap();
            assert_eq!(denied.status(), StatusCode::NOT_FOUND, "{label}");
            assert!(denied.bytes().await.unwrap().is_empty());
        }
    }
    for range in ["bytes=0-1,4-5", "items=0-1", "bytes=4-3"] {
        assert_eq!(
            client
                .get(format!("{}/games/1786000000/video.mp4", fixture.base))
                .header(RANGE, range)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::RANGE_NOT_SATISFIABLE
        );
    }
    let empty = client
        .get(format!("{}/games/1786000001/video.mp4", fixture.base))
        .header(RANGE, "bytes=0-")
        .send()
        .await
        .unwrap();
    assert_eq!(empty.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(empty.headers()[CONTENT_RANGE], "bytes */0");
    for path in [
        "/games/nope/video.mp4",
        "/clips/1786000000_1786000010.json",
        "/ddragon/15.1.1/html/1001",
        "/music/anything.wav",
        "/future/derived.bin",
        "/games/%2e%2e%5csecret/video.mp4",
    ] {
        assert_eq!(
            client
                .get(format!("{}{path}", fixture.base))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    assert!(fixture.metrics.snapshot().rejected_requests >= 14);
    assert!(fixture.metrics.snapshot().peak_streams <= MAX_CONNECTIONS as u64);
}

#[tokio::test]
async fn hostile_origins_hosts_bodies_and_old_capabilities_fail_before_delivery() {
    let fixture = WireFixture::start().await;
    let other = WireFixture::start().await;
    let client = client();
    let url = format!("{}/probe/hevc.mp4", fixture.base);
    for origin in [
        "https://attacker.example",
        "null",
        "http://127.0.0.1:1420",
        "http://localhost:9999",
        "http://tauri.localhost.attacker.example",
    ] {
        let response = client
            .get(&url)
            .header(ORIGIN, origin)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.headers().contains_key(ACCESS_CONTROL_ALLOW_ORIGIN));
    }
    let allowed = client
        .get(&url)
        .header(ORIGIN, "http://localhost:1420")
        .send()
        .await
        .unwrap();
    assert_eq!(
        allowed.status(),
        if cfg!(debug_assertions) {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        }
    );
    let response = client
        .get(&url)
        .header(ORIGIN, playback_policy::PRODUCTION_ORIGIN)
        .header(ORIGIN, "null")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    for host in ["localhost:1", "attacker.example", "127.0.0.1:1"] {
        assert_eq!(
            client
                .get(&url)
                .header(HOST, host)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        client.get(&url).body("x").send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client.post(&url).send().await.unwrap().status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let preflight = client
        .request(Method::OPTIONS, &url)
        .header(ORIGIN, playback_policy::PRODUCTION_ORIGIN)
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "range")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight.headers()["access-control-allow-methods"],
        "GET, HEAD"
    );
    assert_eq!(
        client
            .request(Method::OPTIONS, &url)
            .header(ORIGIN, playback_policy::PRODUCTION_ORIGIN)
            .header("access-control-request-method", "POST")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let old_capability = fixture.base.replace(fixture.origin(), other.origin());
    assert_eq!(
        client
            .get(format!("{old_capability}/probe/hevc.mp4"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let imported = fixture
        .routes
        .iter()
        .find(|(label, _, _)| *label == "import")
        .unwrap();
    let token = imported.1.strip_prefix("/music-preview/").unwrap();
    fixture.roots.release_imported_music_preview(token);
    assert_eq!(
        client
            .get(format!("{}{}", fixture.base, imported.1))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

async fn until(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn blocking_open_yields_runtime_and_retains_slot_after_request_cancellation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("video.mp4");
    std::fs::write(&path, b"fixture").unwrap();
    let root = ApprovedRoot::new(directory.path()).unwrap();
    let permits = Arc::new(Semaphore::new(1));
    let metrics = Arc::new(PlaybackMetrics::default());
    metrics.active_connections.store(1, Ordering::Relaxed);
    let connection = Arc::new(ConnectionGuard {
        _permit: Arc::clone(&permits).try_acquire_owned().unwrap(),
        metrics: Arc::clone(&metrics),
    });
    let runtime_thread = std::thread::current().id();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let task = tokio::spawn(open_file_blocking(
        Some(Arc::clone(&connection)),
        move || {
            started
                .send(std::thread::current().id() != runtime_thread)
                .unwrap();
            // A finite watchdog prevents an offloading regression from hanging the suite.
            blocked.recv_timeout(Duration::from_secs(5))?;
            playback_file::open_file(&path, FileScope::Root(&root))
        },
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), ready)
            .await
            .unwrap()
            .unwrap(),
        "file admission must not execute on the runtime worker"
    );
    // This async task and timer must advance while the synchronous opener waits.
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
    })
    .await
    .unwrap();
    assert!(!task.is_finished());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    drop(connection);
    assert_eq!(metrics.snapshot().active_connections, 1);
    assert!(Arc::clone(&permits).try_acquire_owned().is_err());
    release.send(()).unwrap();
    until(|| metrics.snapshot().active_connections == 0 && permits.available_permits() == 1).await;
    assert_eq!(permits.available_permits(), 1);
}

#[tokio::test]
#[cfg(windows)]
async fn blocking_open_streams_the_validated_handle_after_path_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("video.mp4");
    let previous = directory.path().join("previous.mp4");
    std::fs::write(&path, b"validated original").unwrap();
    let root = ApprovedRoot::new(directory.path()).unwrap();
    let (mut file, length) = open_file_blocking(None, move || {
        let file = playback_file::open_file(&path, FileScope::Root(&root))?;
        std::fs::rename(&path, previous)?;
        std::fs::write(&path, b"replacement")?;
        Ok(file)
    })
    .await
    .unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, b"validated original");
    assert_eq!(length, bytes.len() as u64);
}

#[tokio::test]
async fn blocking_open_fails_closed_on_containment_errors_and_task_failure() {
    let directory = tempfile::tempdir().unwrap();
    let library = directory.path().join("library");
    std::fs::create_dir(&library).unwrap();
    let root = ApprovedRoot::new(&library).unwrap();
    let outside = directory.path().join("outside.wav");
    std::fs::write(&outside, b"outside").unwrap();
    let candidate = outside.clone();
    assert_eq!(
        open_file_blocking(None, move || {
            playback_file::open_file(&candidate, FileScope::Root(&root))
        })
        .await
        .unwrap_err(),
        StatusCode::NOT_FOUND
    );
    let approved = library.join("approved.wav");
    std::fs::write(&approved, b"approved").unwrap();
    let exact = playback_file::approve_import(&approved).unwrap();
    assert_eq!(
        open_file_blocking(None, move || {
            playback_file::open_file(&outside, FileScope::Exact(&exact))
        })
        .await
        .unwrap_err(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        open_file_blocking(None, || panic!("injected file-admission task failure"))
            .await
            .unwrap_err(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn connection_limit_rejects_excess_and_reclaims_disconnected_slots() {
    let fixture = WireFixture::start().await;
    let mut sockets = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        sockets.push(TcpStream::connect(fixture.authority()).await.unwrap());
    }
    until(|| fixture.metrics.snapshot().active_connections == MAX_CONNECTIONS as u64).await;
    let mut excess = TcpStream::connect(fixture.authority()).await.unwrap();
    let mut byte = [0];
    let result = tokio::time::timeout(Duration::from_secs(2), excess.read(&mut byte))
        .await
        .unwrap();
    assert!(matches!(result, Ok(0)) || result.is_err());
    assert_eq!(fixture.metrics.snapshot().rejected_connections, 1);
    assert_eq!(
        fixture.metrics.snapshot().peak_connections,
        MAX_CONNECTIONS as u64
    );
    drop(sockets);
    until(|| fixture.metrics.snapshot().active_connections == 0).await;
    assert_eq!(
        client()
            .get(format!("{}/probe/hevc.mp4", fixture.base))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn oversized_and_slow_headers_have_finite_ownership() {
    let fixture = WireFixture::start().await;
    let mut socket = TcpStream::connect(fixture.authority()).await.unwrap();
    socket
        .write_all(
            format!(
                "GET / HTTP/1.1\r\nHost: {}\r\nX-Large: {}\r\n\r\n",
                fixture.authority(),
                "a".repeat(20 * 1024)
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut reply))
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&reply).starts_with("HTTP/1.1 431"));
    drop(socket);
    until(|| fixture.metrics.snapshot().active_connections == 0).await;
    let mut slow = TcpStream::connect(fixture.authority()).await.unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(12), slow.read_to_end(&mut reply))
        .await
        .unwrap();
    until(|| fixture.metrics.snapshot().active_connections == 0).await;
}
