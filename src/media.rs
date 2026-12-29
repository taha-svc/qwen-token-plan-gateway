//! ffmpeg helpers for what Token Plan can't do itself: AAC/FLAC output, image format
//! conversion, splitting long audio, and video thumbnails. Inputs go through temp files so every
//! container format (including ones that need seeking) works.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("running {tool}: {source}")]
    Spawn { tool: String, source: std::io::Error },
    #[error("{tool} failed: {stderr}")]
    Failed { tool: String, stderr: String },
    #[error("media temp file: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone)]
pub struct Media {
    ffmpeg: String,
}

impl Media {
    pub fn new(ffmpeg: String) -> Self {
        Self { ffmpeg }
    }

    async fn run(&self, tool: &str, args: &[&str]) -> Result<Vec<u8>, MediaError> {
        let out = Command::new(tool)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|source| MediaError::Spawn {
                tool: tool.to_owned(),
                source,
            })?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let tail: String = stderr
                .lines()
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ");
            return Err(MediaError::Failed {
                tool: tool.to_owned(),
                stderr: tail,
            });
        }
        Ok(out.stdout)
    }

    async fn ffmpeg(&self, args: &[&str]) -> Result<Vec<u8>, MediaError> {
        let mut full = vec!["-hide_banner", "-loglevel", "error", "-nostdin", "-y"];
        full.extend_from_slice(args);
        self.run(&self.ffmpeg, &full).await
    }

    /// Converts `input` (any format ffmpeg reads) and returns the bytes of the result.
    async fn convert(
        &self,
        input: &[u8],
        in_ext: &str,
        out_ext: &str,
        codec_args: &[&str],
    ) -> Result<Vec<u8>, MediaError> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join(format!("in.{in_ext}"));
        let dst = dir.path().join(format!("out.{out_ext}"));
        tokio::fs::write(&src, input).await?;
        let mut args = vec!["-i", path_str(&src)];
        args.extend_from_slice(codec_args);
        args.push(path_str(&dst));
        self.ffmpeg(&args).await?;
        Ok(tokio::fs::read(&dst).await?)
    }

    pub async fn wav_to_aac(&self, wav: &[u8]) -> Result<Vec<u8>, MediaError> {
        self.convert(wav, "wav", "aac", &["-c:a", "aac", "-b:a", "128k", "-f", "adts"])
            .await
    }

    pub async fn wav_to_flac(&self, wav: &[u8]) -> Result<Vec<u8>, MediaError> {
        self.convert(wav, "wav", "flac", &["-c:a", "flac"]).await
    }

    pub async fn png_to(&self, png: &[u8], ext: &str) -> Result<Vec<u8>, MediaError> {
        let codec: &[&str] = if ext == "webp" {
            &["-c:v", "libwebp", "-quality", "90"]
        } else {
            &["-q:v", "2"]
        };
        self.convert(png, "png", if ext == "webp" { "webp" } else { "jpg" }, codec)
            .await
    }

    /// The container's duration from ffmpeg's input header (`Duration: HH:MM:SS.cc`), which
    /// avoids shipping ffprobe (another 135 MB static binary) in the image.
    pub async fn duration(&self, path: &Path) -> Result<f64, MediaError> {
        let out = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-nostdin", "-i", path_str(path)])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|source| MediaError::Spawn {
                tool: self.ffmpeg.clone(),
                source,
            })?;
        let log = String::from_utf8_lossy(&out.stderr);
        parse_duration(&log).ok_or_else(|| MediaError::Failed {
            tool: self.ffmpeg.clone(),
            stderr: "no duration in the input header".into(),
        })
    }

    /// Silent stretches as `(start, end)` seconds, from ffmpeg's `silencedetect`.
    pub async fn silences(&self, path: &Path) -> Result<Vec<(f64, f64)>, MediaError> {
        let out = Command::new(&self.ffmpeg)
            .args([
                "-hide_banner",
                "-nostdin",
                "-i",
                path_str(path),
                "-af",
                "silencedetect=n=-35dB:d=0.35",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|source| MediaError::Spawn {
                tool: self.ffmpeg.clone(),
                source,
            })?;
        Ok(parse_silences(&String::from_utf8_lossy(&out.stderr)))
    }

    /// Re-encodes `[start, start+len)` of `src` as 16 kHz mono MP3, the cheapest upload that keeps
    /// speech intact.
    pub async fn speech_mp3(&self, src: &Path, start: f64, len: Option<f64>, dst: &Path) -> Result<(), MediaError> {
        let start = format!("{start:.3}");
        let len = len.map(|l| format!("{l:.3}"));
        let mut args = vec!["-ss", start.as_str(), "-i", path_str(src)];
        if let Some(l) = &len {
            args.extend(["-t", l.as_str()]);
        }
        args.extend([
            "-vn",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "64k",
            path_str(dst),
        ]);
        self.ffmpeg(&args).await.map(|_| ())
    }

    /// A still from one second into the video (or its first frame if shorter).
    pub async fn thumbnail(&self, video: &Path, dst: &Path) -> Result<(), MediaError> {
        let codec: &[&str] = if dst.extension().is_some_and(|e| e == "webp") {
            &["-c:v", "libwebp"]
        } else {
            &[]
        };
        let mut args = vec![
            "-ss",
            "1",
            "-i",
            path_str(video),
            "-frames:v",
            "1",
            "-vf",
            "scale=640:-2",
        ];
        args.extend_from_slice(codec);
        args.push(path_str(dst));
        if self.ffmpeg(&args).await.is_ok() && dst.exists() {
            return Ok(());
        }
        let mut args = vec!["-i", path_str(video), "-frames:v", "1", "-vf", "scale=640:-2"];
        args.extend_from_slice(codec);
        args.push(path_str(dst));
        self.ffmpeg(&args).await.map(|_| ())
    }

    /// A 5x5 grid of frames across the whole clip (OpenAI's `spritesheet` variant).
    pub async fn spritesheet(&self, video: &Path, duration: f64, dst: &Path) -> Result<(), MediaError> {
        let fps = format!("fps={:.4},scale=256:-2,tile=5x5", 25.0 / duration.max(1.0));
        self.ffmpeg(&["-i", path_str(video), "-vf", &fps, "-frames:v", "1", path_str(dst)])
            .await
            .map(|_| ())
    }
}

fn path_str(p: &Path) -> &str {
    p.to_str().expect("media paths are UTF-8 (temp dir and data dir)")
}

fn parse_duration(log: &str) -> Option<f64> {
    let hms = log.split("Duration: ").nth(1)?.split(',').next()?;
    let mut parts = hms.trim().split(':').map(|p| p.parse::<f64>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
    Some(h * 3600.0 + m * 60.0 + s)
}

fn parse_silences(log: &str) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut start = None;
    for line in log.lines() {
        if let Some(v) = line.split("silence_start: ").nth(1) {
            start = v.split_whitespace().next().and_then(|s| s.parse::<f64>().ok());
        } else if let Some(v) = line.split("silence_end: ").nth(1)
            && let (Some(s), Some(e)) = (
                start.take(),
                v.split_whitespace().next().and_then(|s| s.parse::<f64>().ok()),
            )
        {
            out.push((s, e));
        }
    }
    out
}

/// Writes bytes to a temp file with the given extension; the file lives as long as the dir.
pub async fn temp_file(bytes: &[u8], ext: &str) -> Result<(tempfile::TempDir, PathBuf), MediaError> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(format!("audio.{ext}"));
    tokio::fs::write(&path, bytes).await?;
    Ok((dir, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_input_duration() {
        let log = "Input #0, wav, from 'a.wav':\n  Duration: 00:10:00.50, bitrate: 128 kb/s\n";
        assert_eq!(parse_duration(log), Some(600.5));
        assert_eq!(parse_duration("Duration: N/A, bitrate: N/A"), None);
    }

    #[test]
    fn parses_silencedetect_output() {
        let log = "[silencedetect @ 0x1] silence_start: 12.5\n[silencedetect @ 0x1] silence_end: 13.25 | silence_duration: 0.75\n\
                   [silencedetect @ 0x1] silence_start: 40\n[silencedetect @ 0x1] silence_end: 41.5 | silence_duration: 1.5\n";
        assert_eq!(parse_silences(log), vec![(12.5, 13.25), (40.0, 41.5)]);
    }
}
