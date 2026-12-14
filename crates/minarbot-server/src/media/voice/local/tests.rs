use super::*;
use tokio::{io::AsyncReadExt, net::TcpListener};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn short_recordings_keep_every_frame_and_some_silence() -> TestResult {
    assert_eq!(encoder_frames(16_000), 320);
    assert_eq!(encoder_frames(151_680), 576);
    assert_eq!(encoder_frames(480_000), 1500);
    for samples in (1..=480_000).step_by(79) {
        let frames = encoder_frames(samples) as usize;
        assert!(frames <= 1500 && frames * 320 >= samples);
        assert!(frames == 1500 || frames >= samples.div_ceil(320) + 100);
    }
    Ok(())
}

fn wav(samples: &[i16], channels: u16, rate: u32) -> std::result::Result<Vec<u8>, hound::Error> {
    let mut bytes = Cursor::new(Vec::new());
    let mut writer = hound::WavWriter::new(
        &mut bytes,
        hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for sample in samples {
        writer.write_sample(*sample)?;
    }
    writer.finalize()?;
    Ok(bytes.into_inner())
}

fn fixture() -> Model {
    Model {
        id: "fixture",
        name: "Fixture",
        bytes: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    }
}

#[test]
fn validates_recording_format_and_duration() -> TestResult {
    let pcm = samples(&wav(&[-32_768, 0, 16_384], 1, 16_000)?).map_err(|_| "valid WAV rejected")?;
    assert_eq!(pcm, [-1.0, 0.0, 0.5]);
    assert!(samples(b"not a recording").is_err());
    assert!(samples(&wav(&[], 1, 16_000)?).is_err());
    assert!(samples(&wav(&[0, 0], 2, 16_000)?).is_err());
    assert!(samples(&wav(&[0], 1, 48_000)?).is_err());
    assert!(samples(&wav(&vec![0; MAX_SAMPLES + 1], 1, 16_000)?).is_err());
    let mut truncated = wav(&[0, 1, 2], 1, 16_000)?;
    truncated.pop();
    assert!(samples(&truncated).is_err());
    Ok(())
}

#[test]
fn verifies_complete_models_and_rejects_corruption() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("model.bin");
    assert!(!verified(&path, &fixture()));
    std::fs::write(&path, b"abc")?;
    assert!(verified(&path, &fixture()));
    std::fs::write(&path, b"abd")?;
    assert!(!verified(&path, &fixture()));
    std::fs::write(&path, b"ab")?;
    assert!(!verified(&path, &fixture()));
    std::fs::write(&path, b"abcd")?;
    assert!(!verified(&path, &fixture()));
    Ok(())
}

#[test]
fn cached_verification_detects_replacement_and_edits() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("model.bin");
    std::fs::write(&path, b"abc")?;
    assert!(installed(&path, &fixture()));
    assert!(installed(&path, &fixture()));
    std::fs::write(&path, b"abd")?;
    assert!(!installed(&path, &fixture()));
    let replacement = root.path().join("replacement.bin");
    std::fs::write(&replacement, b"abc")?;
    std::fs::rename(&replacement, &path)?;
    assert!(installed(&path, &fixture()));
    std::fs::remove_file(&path)?;
    assert!(!installed(&path, &fixture()));
    Ok(())
}

#[tokio::test]
async fn lists_models_offline_and_rejects_unknown_choices() -> TestResult {
    let root = tempfile::tempdir()?;
    let result = catalog(root.path()).await;
    assert_eq!(result.as_array().ok_or("missing catalog")?.len(), 3);
    for (row, expected) in result
        .as_array()
        .ok_or("missing catalog")?
        .iter()
        .zip(MODELS)
    {
        assert_eq!(row["id"], expected.id);
        assert_eq!(row["bytes"], expected.bytes);
        assert_eq!(row["installed"], false);
    }
    assert!(download(root.path(), "../../outside").await.is_err());
    assert!(transcribe(root.path(), "tiny", "fr", b"").await.is_err());
    let recording = wav(&[0, 1], 1, 16_000)?;
    {
        let _permit = INFERENCE.try_acquire()?;
        let failure = transcribe(root.path(), "tiny", "en", &recording)
            .await
            .err()
            .ok_or("concurrent dictation was accepted")?;
        assert_eq!(failure.status, 429);
    }
    let failure = transcribe(root.path(), "tiny", "en", &recording)
        .await
        .err()
        .ok_or("missing model was accepted")?;
    assert_eq!(failure.status, 409);
    Ok(())
}

async fn response(
    body: &[u8],
    chunked: bool,
) -> std::result::Result<reqwest::Response, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let mut reply = if chunked {
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec()
    } else {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes()
    };
    if chunked {
        reply.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
        reply.extend_from_slice(body);
        reply.extend_from_slice(b"\r\n0\r\n\r\n");
    } else {
        reply.extend_from_slice(body);
    }
    crate::supervisor::spawn("test fixture", async move {
        let (mut stream, _) = listener.accept().await?;
        let mut request = [0; 4096];
        let mut length = 0;
        while !request[..length].ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut request[length..]).await?;
            if read == 0 {
                return Ok(());
            }
            length += read;
        }
        stream.write_all(&reply).await?;
        std::io::Result::Ok(())
    });
    Ok(reqwest::get(format!("http://{address}")).await?)
}

#[tokio::test]
async fn atomically_installs_only_verified_bounded_downloads() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("model.bin");
    install(response(b"abc", false).await?, &path, &fixture())
        .await
        .map_err(|_| "valid download rejected")?;
    assert_eq!(std::fs::read(&path)?, b"abc");
    for (bytes, chunked) in [
        (b"abd".as_slice(), false),
        (b"ab".as_slice(), false),
        (b"abcd".as_slice(), false),
        (b"abcd".as_slice(), true),
        (b"ab".as_slice(), true),
    ] {
        assert!(install(response(bytes, chunked).await?, &path, &fixture())
            .await
            .is_err());
        assert_eq!(std::fs::read(&path)?, b"abc");
        assert_eq!(std::fs::read_dir(root.path())?.count(), 1);
    }
    Ok(())
}
