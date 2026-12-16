//! Bounded, provider-neutral primitives for native audio/video media workflows.
//! This module deliberately does not perform I/O or normalize images.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration as StdDuration};

pub const MAX_AUDIO_BODY_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_TRANSCRIPTION_AUDIO_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_TRANSCRIPTION_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TRANSCRIPTION_PROMPT_CHARS: usize = 4_000;
pub const MAX_TRANSCRIPTION_LANGUAGE_CHARS: usize = 32;
pub const MAX_VIDEO_BODY_BYTES: usize = 500 * 1024 * 1024;
pub const MAX_AUDIO_DURATION_SECONDS: u32 = 4 * 60 * 60;
pub const MAX_VIDEO_DURATION_SECONDS: u32 = 2 * 60 * 60;
pub const MAX_TTS_CHARACTERS: usize = 4_000;
pub const MAX_JOB_ATTEMPTS: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaKind {
    Audio,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaError {
    Empty,
    InvalidDataUri,
    InvalidBase64,
    UnsupportedMime,
    MimeMismatch,
    BodyTooLarge,
    DurationTooLong,
    InvalidDuration,
    InvalidText,
    InvalidVoice,
    InvalidModel,
    InvalidOutputFormat,
    InvalidResponse,
    InvalidTransition,
    PaymentRisk,
    RetryLimit,
    InvalidTimestamp,
    InvalidJob,
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MediaError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedMedia {
    pub kind: MediaKind,
    pub mime: &'static str,
    pub extension: &'static str,
    pub bytes: Vec<u8>,
}

pub fn normalize_mime(kind: MediaKind, raw: &str) -> Result<&'static str, MediaError> {
    let token = raw
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    let value = match (kind, token.as_str()) {
        (MediaKind::Audio, "audio/mpeg" | "audio/mp3") => "audio/mpeg",
        (MediaKind::Audio, "audio/wav" | "audio/x-wav" | "audio/wave") => "audio/wav",
        (MediaKind::Audio, "audio/mp4" | "audio/x-m4a") => "audio/mp4",
        (MediaKind::Audio, "audio/flac" | "audio/x-flac") => "audio/flac",
        (MediaKind::Audio, "audio/ogg" | "application/ogg") => "audio/ogg",
        (MediaKind::Audio, "audio/webm") => "audio/webm",
        (MediaKind::Video, "video/mp4") => "video/mp4",
        (MediaKind::Video, "video/webm") => "video/webm",
        (MediaKind::Video, "video/quicktime") => "video/quicktime",
        _ => return Err(MediaError::UnsupportedMime),
    };
    Ok(value)
}

pub fn extension_for_mime(mime: &str) -> Result<&'static str, MediaError> {
    match mime {
        "audio/mpeg" => Ok("mp3"),
        "audio/wav" => Ok("wav"),
        "audio/mp4" => Ok("m4a"),
        "audio/flac" => Ok("flac"),
        "audio/ogg" => Ok("ogg"),
        "audio/webm" => Ok("weba"),
        "video/mp4" => Ok("mp4"),
        "video/webm" => Ok("webm"),
        "video/quicktime" => Ok("mov"),
        _ => Err(MediaError::UnsupportedMime),
    }
}

pub fn parse_data_uri(raw: &str, kind: MediaKind) -> Result<DecodedMedia, MediaError> {
    let (meta, payload) = raw
        .trim()
        .strip_prefix("data:")
        .and_then(|s| s.split_once(','))
        .ok_or(MediaError::InvalidDataUri)?;
    let mut fields = meta.split(';');
    let mime = normalize_mime(kind, fields.next().ok_or(MediaError::InvalidDataUri)?)?;
    if fields.next() != Some("base64")
        || fields.next().is_some()
        || payload.is_empty()
        || payload.len() > max_encoded_bytes(kind)
    {
        return Err(MediaError::InvalidDataUri);
    }
    if payload
        .bytes()
        .any(|b| b.is_ascii_whitespace() || !(b.is_ascii_alphanumeric() || b"+/=".contains(&b)))
    {
        return Err(MediaError::InvalidBase64);
    }
    let bytes = STANDARD
        .decode(payload)
        .map_err(|_| MediaError::InvalidBase64)?;
    validate_body(kind, bytes.len(), None)?;
    Ok(DecodedMedia {
        kind,
        mime,
        extension: extension_for_mime(mime)?,
        bytes,
    })
}

fn max_encoded_bytes(kind: MediaKind) -> usize {
    (max_body_bytes(kind) / 3 + 1) * 4
}
fn max_body_bytes(kind: MediaKind) -> usize {
    match kind {
        MediaKind::Audio => MAX_AUDIO_BODY_BYTES,
        MediaKind::Video => MAX_VIDEO_BODY_BYTES,
    }
}

pub fn validate_body(
    kind: MediaKind,
    body_bytes: usize,
    duration_seconds: Option<u32>,
) -> Result<(), MediaError> {
    if body_bytes == 0 {
        return Err(MediaError::Empty);
    }
    if body_bytes > max_body_bytes(kind) {
        return Err(MediaError::BodyTooLarge);
    }
    if let Some(seconds) = duration_seconds {
        if seconds == 0 {
            return Err(MediaError::InvalidDuration);
        }
        if seconds
            > match kind {
                MediaKind::Audio => MAX_AUDIO_DURATION_SECONDS,
                MediaKind::Video => MAX_VIDEO_DURATION_SECONDS,
            }
        {
            return Err(MediaError::DurationTooLong);
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptionSegment {
    pub start: f32,
    pub end: f32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptionResponse {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub segments: Vec<TranscriptionSegment>,
}

pub fn validate_transcription_response(response: &TranscriptionResponse) -> Result<(), MediaError> {
    if response.text.trim().is_empty() || response.text.chars().count() > MAX_TTS_CHARACTERS * 10 {
        return Err(MediaError::InvalidResponse);
    }
    let mut end = 0.0_f32;
    for segment in &response.segments {
        if !segment.start.is_finite()
            || !segment.end.is_finite()
            || segment.start < 0.0
            || segment.end <= segment.start
            || segment.start < end
            || segment.text.trim().is_empty()
        {
            return Err(MediaError::InvalidResponse);
        }
        end = segment.end;
    }
    if response
        .language
        .as_ref()
        .is_some_and(|x| x.len() > 32 || x.chars().any(|c| c.is_control()))
    {
        return Err(MediaError::InvalidResponse);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptionOutputFormat {
    Json,
    Text,
    Srt,
    Vtt,
    #[serde(rename = "verbose_json")]
    VerboseJson,
}

impl TranscriptionOutputFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "text",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::VerboseJson => "verbose_json",
        }
    }

    pub const fn default_content_type(self) -> &'static str {
        match self {
            Self::Json | Self::VerboseJson => "application/json",
            Self::Srt => "application/x-subrip",
            Self::Text | Self::Vtt => "text/plain; charset=utf-8",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimestampGranularity {
    Word,
    Segment,
}

impl TimestampGranularity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Segment => "segment",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptionRequest {
    pub model: String,
    pub audio_bytes: usize,
    pub prompt: Option<String>,
    pub language: Option<String>,
    pub output_format: TranscriptionOutputFormat,
    pub temperature: Option<f64>,
    pub timestamp_granularities: Vec<TimestampGranularity>,
}

pub fn validate_transcription_request(request: &TranscriptionRequest) -> Result<(), MediaError> {
    if request.audio_bytes == 0 || request.audio_bytes > MAX_TRANSCRIPTION_AUDIO_BYTES {
        return Err(if request.audio_bytes == 0 {
            MediaError::Empty
        } else {
            MediaError::BodyTooLarge
        });
    }
    if !valid_token(&request.model, 64) {
        return Err(MediaError::InvalidModel);
    }
    if request.prompt.as_ref().is_some_and(|prompt| {
        prompt.chars().count() > MAX_TRANSCRIPTION_PROMPT_CHARS
            || prompt
                .chars()
                .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    }) {
        return Err(MediaError::InvalidText);
    }
    if request
        .language
        .as_ref()
        .is_some_and(|language| !valid_token(language, MAX_TRANSCRIPTION_LANGUAGE_CHARS))
    {
        return Err(MediaError::InvalidVoice);
    }
    if request
        .temperature
        .is_some_and(|temperature| !temperature.is_finite() || !(0.0..=1.0).contains(&temperature))
    {
        return Err(MediaError::InvalidDuration);
    }
    if request.timestamp_granularities.len() > 2
        || request
            .timestamp_granularities
            .iter()
            .enumerate()
            .any(|(index, granularity)| {
                request.timestamp_granularities[..index].contains(granularity)
            })
    {
        return Err(MediaError::InvalidResponse);
    }
    if !request.timestamp_granularities.is_empty()
        && request.output_format != TranscriptionOutputFormat::VerboseJson
    {
        return Err(MediaError::InvalidOutputFormat);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsOutputFormat {
    Mp3,
    Wav,
    Ogg,
    Opus,
    Aac,
    Flac,
}

impl TtsOutputFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Ogg => "ogg",
            Self::Opus => "opus",
            Self::Aac => "aac",
            Self::Flac => "flac",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechRequest {
    pub text: String,
    pub voice: String,
    pub model: String,
    pub output_format: TtsOutputFormat,
}

pub fn validate_speech_request(request: &SpeechRequest) -> Result<(), MediaError> {
    let text_len = request.text.chars().count();
    if text_len == 0
        || text_len > MAX_TTS_CHARACTERS
        || request
            .text
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(MediaError::InvalidText);
    }
    if !valid_token(&request.voice, 64) {
        return Err(MediaError::InvalidVoice);
    }
    if !valid_token(&request.model, 64) {
        return Err(MediaError::InvalidModel);
    }
    Ok(())
}
fn valid_token(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.chars().count() <= max
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub fn output_content_type(format: TtsOutputFormat) -> &'static str {
    match format {
        TtsOutputFormat::Mp3 => "audio/mpeg",
        TtsOutputFormat::Wav => "audio/wav",
        TtsOutputFormat::Ogg => "audio/ogg",
        TtsOutputFormat::Opus => "audio/opus",
        TtsOutputFormat::Aac => "audio/aac",
        TtsOutputFormat::Flac => "audio/flac",
    }
}
pub fn safe_filename(stem: &str, extension: &str) -> Result<String, MediaError> {
    if stem.is_empty()
        || stem.chars().count() > 80
        || extension.is_empty()
        || !valid_token(extension, 8)
        || stem.chars().any(|c| matches!(c, '/' | '\\' | '\0'))
    {
        return Err(MediaError::InvalidOutputFormat);
    }
    let clean: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if clean.is_empty() {
        return Err(MediaError::InvalidOutputFormat);
    }
    Ok(format!("{clean}.{extension}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Processing,
    Completed,
    Failed,
    Canceled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaJob {
    pub id: String,
    pub state: JobState,
    pub attempts: u8,
    pub payment_possible: bool,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

impl MediaJob {
    pub fn validate(&self) -> Result<(), MediaError> {
        if !valid_token(&self.id, 128)
            || self.attempts > MAX_JOB_ATTEMPTS
            || self.expires_at < self.updated_at
            || (self.state == JobState::Queued && (self.attempts != 0 || self.payment_possible))
        {
            return Err(MediaError::InvalidJob);
        }
        Ok(())
    }

    pub fn transition(&mut self, next: JobState, now: DateTime<Utc>) -> Result<(), MediaError> {
        if now < self.updated_at || now > self.expires_at {
            return Err(MediaError::InvalidTimestamp);
        }
        let allowed = matches!(
            (self.state, next),
            (JobState::Queued, JobState::Processing | JobState::Canceled)
                | (
                    JobState::Processing,
                    JobState::Completed | JobState::Failed | JobState::Canceled
                )
        );
        if !allowed {
            return Err(MediaError::InvalidTransition);
        }
        self.state = next;
        self.updated_at = now;
        Ok(())
    }
    pub fn cancel(&mut self, now: DateTime<Utc>) -> Result<bool, MediaError> {
        if self.state == JobState::Canceled {
            return Ok(false);
        }
        self.transition(JobState::Canceled, now).map(|_| true)
    }
    pub fn retry(&mut self, now: DateTime<Utc>) -> Result<(), MediaError> {
        if self.payment_possible {
            return Err(MediaError::PaymentRisk);
        }
        if self.state != JobState::Failed {
            return Err(MediaError::InvalidTransition);
        }
        if self.attempts >= MAX_JOB_ATTEMPTS {
            return Err(MediaError::RetryLimit);
        }
        if now < self.updated_at || now > self.expires_at {
            return Err(MediaError::InvalidTimestamp);
        }
        self.attempts += 1;
        self.state = JobState::Processing;
        self.updated_at = now;
        Ok(())
    }
}

pub fn polling_backoff(attempt: u32) -> StdDuration {
    let seconds = 2_u64.saturating_pow(attempt.min(6)).min(60);
    StdDuration::from_secs(seconds)
}
pub fn is_expired(now: DateTime<Utc>, expiry: DateTime<Utc>) -> bool {
    now >= expiry
}
pub fn monotonic_timestamp(
    previous: DateTime<Utc>,
    candidate: DateTime<Utc>,
) -> Result<DateTime<Utc>, MediaError> {
    if candidate < previous {
        Err(MediaError::InvalidTimestamp)
    } else {
        Ok(candidate)
    }
}
pub fn expires_after(now: DateTime<Utc>, ttl: Duration) -> Result<DateTime<Utc>, MediaError> {
    if ttl <= Duration::zero() {
        return Err(MediaError::InvalidTimestamp);
    }
    now.checked_add_signed(ttl)
        .ok_or(MediaError::InvalidTimestamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    const PNG_LIKE: &str = "aGVsbG8=";
    fn t(sec: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(sec, 0).single().unwrap()
    }
    fn job() -> MediaJob {
        MediaJob {
            id: "j".into(),
            state: JobState::Queued,
            attempts: 0,
            payment_possible: false,
            updated_at: t(1),
            expires_at: t(100),
        }
    }

    #[test]
    fn mime_aliases_normalize_and_extensions_are_stable() {
        assert_eq!(
            normalize_mime(MediaKind::Audio, " AUDIO/MP3; charset=x").unwrap(),
            "audio/mpeg"
        );
        assert_eq!(extension_for_mime("video/quicktime").unwrap(), "mov");
    }
    #[test]
    fn unsupported_mime_rejected() {
        assert!(normalize_mime(MediaKind::Audio, "text/plain").is_err());
        assert!(extension_for_mime("audio/x").is_err());
    }
    #[test]
    fn data_uri_decodes_and_canonicalizes() {
        let x = parse_data_uri(
            &format!("data:audio/mp3;base64,{PNG_LIKE}"),
            MediaKind::Audio,
        )
        .unwrap();
        assert_eq!(x.mime, "audio/mpeg");
        assert_eq!(x.bytes, b"hello");
    }
    #[test]
    fn data_uri_rejects_bad_base64_mime_and_extra_fields() {
        for x in [
            "data:audio/mpeg;base64,%%%",
            "data:text/plain;base64,aA==",
            "data:audio/mpeg;base64;charset=x,aA==",
        ] {
            assert!(parse_data_uri(x, MediaKind::Audio).is_err());
        }
    }
    #[test]
    fn data_uri_rejects_whitespace_and_empty_payload() {
        assert!(parse_data_uri("data:audio/mpeg;base64,a A==", MediaKind::Audio).is_err());
        assert!(parse_data_uri("data:audio/mpeg;base64,", MediaKind::Audio).is_err());
    }
    #[test]
    fn body_boundaries_are_enforced() {
        assert!(validate_body(MediaKind::Audio, 1, Some(1)).is_ok());
        assert!(validate_body(MediaKind::Audio, MAX_AUDIO_BODY_BYTES + 1, Some(1)).is_err());
        assert!(validate_body(MediaKind::Audio, 1, Some(MAX_AUDIO_DURATION_SECONDS + 1)).is_err());
    }
    #[test]
    fn media_job_validation_rejects_impossible_state() {
        assert!(job().validate().is_ok());
        let mut invalid = job();
        invalid.id.clear();
        assert_eq!(invalid.validate(), Err(MediaError::InvalidJob));
        let mut invalid = job();
        invalid.attempts = MAX_JOB_ATTEMPTS + 1;
        assert_eq!(invalid.validate(), Err(MediaError::InvalidJob));
        let mut invalid = job();
        invalid.expires_at = t(0);
        assert_eq!(invalid.validate(), Err(MediaError::InvalidJob));
        let mut invalid = job();
        invalid.payment_possible = true;
        assert_eq!(invalid.validate(), Err(MediaError::InvalidJob));
    }
    #[test]
    fn duration_zero_is_invalid() {
        assert_eq!(
            validate_body(MediaKind::Video, 1, Some(0)),
            Err(MediaError::InvalidDuration)
        );
    }
    #[test]
    fn transcription_requires_ordered_finite_segments() {
        let good = TranscriptionResponse {
            text: "ok".into(),
            language: Some("en".into()),
            segments: vec![TranscriptionSegment {
                start: 0.0,
                end: 1.0,
                text: "ok".into(),
            }],
        };
        assert!(validate_transcription_response(&good).is_ok());
        let bad = TranscriptionResponse {
            segments: vec![TranscriptionSegment {
                start: 2.0,
                end: 1.0,
                text: "x".into(),
            }],
            ..good
        };
        assert!(validate_transcription_response(&bad).is_err());
    }
    #[test]
    fn transcription_rejects_empty_and_nan() {
        assert!(
            validate_transcription_response(&TranscriptionResponse {
                text: " ".into(),
                language: None,
                segments: vec![]
            })
            .is_err()
        );
        assert!(
            validate_transcription_response(&TranscriptionResponse {
                text: "x".into(),
                language: None,
                segments: vec![TranscriptionSegment {
                    start: f32::NAN,
                    end: 1.0,
                    text: "x".into()
                }]
            })
            .is_err()
        );
    }
    #[test]
    fn speech_accepts_unicode_within_bound() {
        let r = SpeechRequest {
            text: "Привет 世界".into(),
            voice: "alloy".into(),
            model: "tts-1".into(),
            output_format: TtsOutputFormat::Mp3,
        };
        assert!(validate_speech_request(&r).is_ok());
    }
    #[test]
    fn speech_rejects_control_oversize_and_bad_tokens() {
        let mut r = SpeechRequest {
            text: "a\0".into(),
            voice: "ok".into(),
            model: "m".into(),
            output_format: TtsOutputFormat::Wav,
        };
        assert!(validate_speech_request(&r).is_err());
        r.text = "line one\nline two".into();
        assert!(validate_speech_request(&r).is_ok());
        r.text = "x".repeat(MAX_TTS_CHARACTERS + 1);
        r.voice = "bad voice".into();
        assert!(validate_speech_request(&r).is_err());
    }
    fn transcription_request() -> TranscriptionRequest {
        TranscriptionRequest {
            model: "whisper-large-v3".into(),
            audio_bytes: 1_024,
            prompt: Some("Names: Dika".into()),
            language: Some("id".into()),
            output_format: TranscriptionOutputFormat::VerboseJson,
            temperature: Some(0.2),
            timestamp_granularities: vec![
                TimestampGranularity::Word,
                TimestampGranularity::Segment,
            ],
        }
    }

    #[test]
    fn transcription_request_bounds_and_consistency() {
        let valid = transcription_request();
        assert!(validate_transcription_request(&valid).is_ok());

        let mut empty = valid.clone();
        empty.audio_bytes = 0;
        assert_eq!(
            validate_transcription_request(&empty),
            Err(MediaError::Empty)
        );
        let mut oversized = valid.clone();
        oversized.audio_bytes = MAX_TRANSCRIPTION_AUDIO_BYTES + 1;
        assert_eq!(
            validate_transcription_request(&oversized),
            Err(MediaError::BodyTooLarge)
        );
        let mut bad_model = valid.clone();
        bad_model.model = "bad model".into();
        assert_eq!(
            validate_transcription_request(&bad_model),
            Err(MediaError::InvalidModel)
        );
        let mut bad_prompt = valid.clone();
        bad_prompt.prompt = Some("a\0".into());
        assert_eq!(
            validate_transcription_request(&bad_prompt),
            Err(MediaError::InvalidText)
        );
        let mut bad_language = valid.clone();
        bad_language.language = Some("en US".into());
        assert_eq!(
            validate_transcription_request(&bad_language),
            Err(MediaError::InvalidVoice)
        );
        let mut bad_temperature = valid.clone();
        bad_temperature.temperature = Some(f64::NAN);
        assert_eq!(
            validate_transcription_request(&bad_temperature),
            Err(MediaError::InvalidDuration)
        );
        bad_temperature.temperature = Some(1.1);
        assert_eq!(
            validate_transcription_request(&bad_temperature),
            Err(MediaError::InvalidDuration)
        );

        let mut non_verbose = valid.clone();
        non_verbose.output_format = TranscriptionOutputFormat::Json;
        assert_eq!(
            validate_transcription_request(&non_verbose),
            Err(MediaError::InvalidOutputFormat)
        );
        let mut duplicate = valid.clone();
        duplicate.timestamp_granularities =
            vec![TimestampGranularity::Word, TimestampGranularity::Word];
        assert_eq!(
            validate_transcription_request(&duplicate),
            Err(MediaError::InvalidResponse)
        );
        let mut too_many = valid.clone();
        too_many.timestamp_granularities = vec![
            TimestampGranularity::Word,
            TimestampGranularity::Segment,
            TimestampGranularity::Word,
        ];
        assert_eq!(
            validate_transcription_request(&too_many),
            Err(MediaError::InvalidResponse)
        );
    }

    #[test]
    fn transcription_output_names_and_content_types_are_stable() {
        assert_eq!(TranscriptionOutputFormat::Json.as_str(), "json");
        assert_eq!(
            TranscriptionOutputFormat::VerboseJson.as_str(),
            "verbose_json"
        );
        assert_eq!(
            TranscriptionOutputFormat::Text.default_content_type(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            TranscriptionOutputFormat::Srt.default_content_type(),
            "application/x-subrip"
        );
        assert_eq!(TimestampGranularity::Word.as_str(), "word");
        assert_eq!(TimestampGranularity::Segment.as_str(), "segment");
    }

    #[test]
    fn filename_is_content_type_aware_and_safe() {
        assert_eq!(output_content_type(TtsOutputFormat::Wav), "audio/wav");
        assert_eq!(output_content_type(TtsOutputFormat::Flac), "audio/flac");
        assert_eq!(TtsOutputFormat::Flac.as_str(), "flac");
        assert_eq!(safe_filename("voice_01", "mp3").unwrap(), "voice_01.mp3");
        assert!(safe_filename("../x", "mp3").is_err());
    }
    #[test]
    fn fsm_queued_processing_completed() {
        let mut j = job();
        j.transition(JobState::Processing, t(2)).unwrap();
        j.transition(JobState::Completed, t(3)).unwrap();
        assert_eq!(j.state, JobState::Completed);
    }
    #[test]
    fn fsm_rejects_invalid_transitions() {
        let mut j = job();
        assert_eq!(
            j.transition(JobState::Completed, t(2)),
            Err(MediaError::InvalidTransition)
        );
        j.transition(JobState::Canceled, t(2)).unwrap();
        assert!(j.transition(JobState::Processing, t(3)).is_err());
    }
    #[test]
    fn cancel_is_replay_safe() {
        let mut j = job();
        assert!(j.cancel(t(2)).unwrap());
        assert!(!j.cancel(t(3)).unwrap());
    }
    #[test]
    fn retry_is_payment_safe_and_bounded() {
        let mut j = job();
        j.transition(JobState::Processing, t(2)).unwrap();
        j.transition(JobState::Failed, t(3)).unwrap();
        j.retry(t(4)).unwrap();
        assert_eq!(j.attempts, 1);
        j.payment_possible = true;
        assert_eq!(j.retry(t(5)), Err(MediaError::PaymentRisk));
    }
    #[test]
    fn retry_limit_is_enforced() {
        let mut j = job();
        j.state = JobState::Failed;
        j.attempts = MAX_JOB_ATTEMPTS;
        assert_eq!(j.retry(t(2)), Err(MediaError::RetryLimit));
    }
    #[test]
    fn polling_backoff_is_bounded() {
        assert_eq!(polling_backoff(0), StdDuration::from_secs(1));
        assert_eq!(polling_backoff(99), StdDuration::from_secs(60));
    }
    #[test]
    fn expiry_helpers_handle_boundaries() {
        let now = t(10);
        let exp = expires_after(now, Duration::seconds(5)).unwrap();
        assert!(is_expired(exp, exp));
        assert!(!is_expired(now, exp));
        assert!(expires_after(now, Duration::zero()).is_err());
    }
    #[test]
    fn timestamp_monotonicity_rejects_replay_backwards() {
        assert_eq!(
            monotonic_timestamp(t(2), t(1)),
            Err(MediaError::InvalidTimestamp)
        );
        assert_eq!(monotonic_timestamp(t(2), t(2)).unwrap(), t(2));
    }
    #[test]
    fn expired_jobs_cannot_transition() {
        let mut j = job();
        assert_eq!(
            j.transition(JobState::Processing, t(101)),
            Err(MediaError::InvalidTimestamp)
        );
    }
    #[test]
    fn saturated_attempts_do_not_wrap() {
        let mut j = job();
        j.state = JobState::Failed;
        j.attempts = u8::MAX;
        assert_eq!(j.retry(t(2)), Err(MediaError::RetryLimit));
    }
}
