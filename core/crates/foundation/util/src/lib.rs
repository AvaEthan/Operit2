pub mod AndroidUserPathUtils;
pub mod AnrMonitor;
pub mod AppLogger;
pub mod ArchiveUtil;
pub mod AssetCopyUtils;
pub mod ChainLogger;
pub mod ChatMarkupRegex;
#[cfg(feature = "full")]
pub mod ChatUtils;
pub mod ColorQrCodeUtil;
pub mod CrashRecoveryState;
#[cfg(feature = "full")]
pub mod DocumentConversionUtil;
pub mod FFmpegUtil;
pub mod FileUtils;
pub mod GithubReleaseUtil;
pub mod IncrementalUpdate;
mod UpdateHttp;
pub mod UpdateSources;
pub mod GlobalExceptionHandler;
pub mod HtmlParserUtil;
pub mod HttpMultiPartDownloader;
pub mod ImageBitmapLimiter;
pub mod ImagePoolManager;
pub mod IntRangeSerializer;
pub mod LocalDateTimeSerializer;
pub mod LocaleUtils;
pub mod LocationUtils;
pub mod MarkdownRenderStream;
pub mod MediaBase64Limiter;
pub mod MediaLinkBuilder;
pub mod MediaPoolManager;
pub mod MediaRegistration;
pub mod NetworkUtils;
pub mod OCRUtils;
pub mod OperitPaths;
pub mod PortProcessKiller;
pub mod PluginStoragePaths;
pub use operit_host_api::RuntimeStorageLayout;
#[path = "RuntimeStoreRoot.rs"]
pub mod RuntimeStoreRoot;
pub mod SerializationSetup;
pub mod SkillRepoZipPoolManager;
pub mod StreamingJsonXmlConverter;
pub mod StructuredAssistantContentParser;
pub mod TextSegmenter;
#[cfg(feature = "full")]
pub mod TokenCacheManager;
pub mod TtsCleaner;
pub mod TtsSegmenter;
pub mod UriSerializer;
pub mod WaifuMessageProcessor;
pub mod exceptions;
pub mod stream;
pub mod streamnative;

pub mod nova_lanes;

/// Count the serialized payload without allocating a second copy for admission.
pub fn nova_json_bytes<T: serde::Serialize + ?Sized>(value: &T) -> Result<usize, String> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let mut count = Counter(0);
    serde_json::to_writer(&mut count, value).map_err(|_| "JSON size unavailable".to_string())?;
    Ok(count.0)
}
