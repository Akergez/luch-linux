//! What a session took is given back when it ends. A 1080p decoder holds tens of megabytes of pictures; freed, glibc
//! kept them in its arenas (one per thread that allocated), and a receiver that had shown a few sessions sat at three
//! times the memory it needs while showing nothing. Alone in its own test binary: the process's resident size is
//! what is measured, and other tests running at the same time would move it.
#![cfg(all(target_os = "linux", target_env = "gnu"))]

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use luch_proto::wire::{self, F_IDR, KIND_VIDEO};
use luch_recv::{
    desktop::{Asked, Prompt},
    player, Options,
};
use serde_json::{json, Value};
use std::{net::UdpSocket, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};

struct Nobody;

impl Prompt for Nobody {
    fn code(&self, _: &str, _: &str) -> Asked {
        Asked::new(None).0
    }
    fn ask(&self, _: &str, _: &str) -> Option<Asked> {
        None
    }
    fn tell(&self, _: &str, _: &str, _: &str) {}
}

fn rss_mb() -> f64 {
    let st = std::fs::read_to_string("/proc/self/status").unwrap();
    let kb: f64 = st
        .lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap();
    kb / 1024.0
}

/// A second of 1080p60 H.264 that does not compress (noise): about 30 KB a frame, as a busy screen.
fn picture() -> Vec<(Vec<u8>, bool)> {
    let p = gst::parse::launch(
        "videotestsrc pattern=snow num-buffers=60 ! video/x-raw,format=I420,width=1920,height=1080,framerate=60/1 ! \
         x264enc tune=zerolatency speed-preset=ultrafast key-int-max=30 bframes=0 bitrate=15000 ! \
         video/x-h264,stream-format=byte-stream,alignment=au ! appsink name=out sync=false",
    )
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let sink = p
        .by_name("out")
        .unwrap()
        .downcast::<gst_app::AppSink>()
        .unwrap();
    p.set_state(gst::State::Playing).unwrap();
    let mut out = vec![];
    while let Ok(s) = sink.pull_sample() {
        let b = s.buffer().unwrap();
        let key = !b.flags().contains(gst::BufferFlags::DELTA_UNIT);
        out.push((b.map_readable().unwrap().to_vec(), key));
    }
    p.set_state(gst::State::Null).unwrap();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ended_session_gives_its_memory_back() {
    gst::init().unwrap();
    if ["x264enc", "h264parse"]
        .iter()
        .any(|e| gst::ElementFactory::find(e).is_none())
        || player::decoders().is_empty()
    {
        eprintln!("skipped: no H.264 encoder or decoder here");
        return;
    }
    let frames = picture();
    // What the encoder freed is given back first: only what the receiver keeps is counted below.
    // SAFETY: malloc_trim only gives free pages of the allocator's own heaps back.
    unsafe { libc::malloc_trim(0) };
    let dir = std::env::temp_dir().join(format!("luch-recv-memory-{}", uuid::Uuid::new_v4()));
    let running = luch_recv::start(
        Options {
            dir: dir.clone(),
            name: "Living room TV".into(),
            allow_plain: true,
            announce: false,
            listen: [127, 0, 0, 1].into(),
            plain_port: 0,
            tls_port: 0,
            media: Arc::new(player::Gst::new(player::Config {
                video_sink: "fakesink".into(),
                audio_sink: "fakesink".into(),
                window: Some((200, 100)),
                display: None,
                output: None,
                audio_buffer_ms: 20,
                audio_wait_ms: 30,
                prefer_pcm: false,
                tap: None,
            })),
        },
        Arc::new(Nobody),
    )
    .await
    .unwrap();
    let (rd, mut wr) = TcpStream::connect(("127.0.0.1", running.plain_port))
        .await
        .unwrap()
        .into_split();
    let mut rd = BufReader::new(rd).lines();
    let mut send = async |v: Value| {
        wr.write_all(luch_proto::control::line(&v).as_bytes())
            .await
            .unwrap();
    };
    send(
        json!({"t": "hello", "v": 0, "id": "laptop-id", "name": "Linux Laptop", "app": "luchd/test",
        "want": ["mirror"]}),
    )
    .await;
    for _ in 0..4 {
        send(json!({"t": "start", "mode": "mirror",
            "video": {"codec": "video/avc", "width": 1920, "height": 1080, "fps": 60}}))
        .await;
        let ready = timeout(Duration::from_secs(10), async {
            loop {
                let l = rd.next_line().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(&l).unwrap();
                if v["t"] == "ready" {
                    return v;
                }
            }
        })
        .await
        .expect("ready");
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = ("127.0.0.1", ready["video_port"].as_u64().unwrap() as u16);
        for (seq, (f, key)) in frames.iter().enumerate() {
            let seq = seq as u32 + 1;
            let flags = if *key { F_IDR } else { 0 };
            for (h, chunk) in wire::shards(KIND_VIDEO, flags, seq, seq * 16_667, 20, f) {
                sock.send_to(&[&h[..], chunk].concat(), to).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        // Decoded and shown: the decoder's pictures were really made.
        timeout(Duration::from_secs(10), async {
            loop {
                let l = rd.next_line().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(&l).unwrap();
                if v["t"] == "stats" && v["shown_seq"].as_u64() > Some(30) {
                    return;
                }
            }
        })
        .await
        .expect("the picture shown");
        send(json!({"t": "stop"})).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // The last session is dropped some time after its stop: wait for the resident size to settle.
    let mut after = rss_mb();
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let now = rss_mb();
        if (now - after).abs() < 0.5 {
            break;
        }
        after = now;
    }
    // What the receiver kept: its resident size less what is left once the allocator is told to give back all it
    // can (the decoder's libraries, loaded once, stay either way).
    // SAFETY: malloc_trim only gives free pages of the allocator's own heaps back.
    unsafe { libc::malloc_trim(0) };
    let trimmed = rss_mb();
    eprintln!("resident after four sessions: {after:.1} MB, {trimmed:.1} MB once trimmed");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        after - trimmed < 2.0,
        "{:.1} MB of freed memory kept after the sessions ended",
        after - trimmed
    );
}
