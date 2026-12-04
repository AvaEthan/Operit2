use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use globset::GlobBuilder;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::WalkBuilder;
use operit_host_contract::{
    GrepCodeRequest, GrepCodeResult, GrepFileMatch, GrepLineMatch, HostError, HostResult,
};

/// Searches native files with a parallel walk, sharing a result budget across all workers.
/// Heavy build/dependency directories are pruned during the walk itself (not after),
/// which turns repository-wide searches from ~80s single-threaded walks into seconds.
#[allow(non_snake_case)]
pub fn grepCode(request: GrepCodeRequest) -> HostResult<GrepCodeResult> {
    if request.pattern.trim().is_empty() {
        return Err(HostError::new("Pattern parameter is required"));
    }
    if request.filePattern.trim().is_empty() {
        return Err(HostError::new("file_pattern parameter is required"));
    }
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(request.caseInsensitive)
        .build(&request.pattern)
        .map_err(|error| HostError::new(format!("Invalid regex pattern: {error}")))?;
    let fileMatcher = GlobBuilder::new(&request.filePattern)
        .case_insensitive(request.caseInsensitive)
        .build()
        .map_err(|error| HostError::new(format!("Invalid file pattern: {error}")))?
        .compile_matcher();
    if request.maxResults == 0 {
        return Ok(GrepCodeResult { matches: Vec::new(), totalMatches: 0, filesSearched: 0 });
    }
    let startedAt = std::time::Instant::now();
    let maxResults = request.maxResults;
    let contextLines = request.contextLines;
    let totalMatches = AtomicUsize::new(0);
    let filesSearched = AtomicUsize::new(0);
    let collected: Mutex<Vec<GrepFileMatch>> = Mutex::new(Vec::new());
    let walkError: Mutex<Option<String>> = Mutex::new(None);

    let mut walkBuilder = WalkBuilder::new(&request.path);
    walkBuilder.follow_links(false);
    // Prune well-known heavy directories during descent; .gitignore rules still apply.
    walkBuilder.filter_entry(|entry| {
        if entry.file_type().is_some_and(|kind| kind.is_dir()) {
            let name = entry.file_name().to_string_lossy();
            return !matches!(
                name.as_ref(),
                "target" | "node_modules" | ".git" | "build" | "dist" | ".gradle"
                    | ".dart_tool" | "__pycache__" | ".venv" | ".cache"
            );
        }
        true
    });
    let threads = std::thread::available_parallelism()
        .map(|count| count.get().min(4))
        .unwrap_or(2);
    walkBuilder.threads(threads);
    walkBuilder.build_parallel().run(|| {
        let matcher = &matcher;
        let fileMatcher = &fileMatcher;
        let totalMatches = &totalMatches;
        let filesSearched = &filesSearched;
        let collected = &collected;
        let walkError = &walkError;
        Box::new(move |entry| {
            // Upstream 91c936079: an inaccessible entry is skipped, not fatal for the whole walk.
            let entry = match crate::scanWalkEntry(entry) {
                Ok(Some(entry)) => entry,
                Ok(None) => return ignore::WalkState::Continue,
                Err(error) => {
                    let mut slot = walkError.lock().expect("grep walk error slot");
                    if slot.is_none() {
                        *slot = Some(format!("walk error: {error}"));
                    }
                    return ignore::WalkState::Quit;
                }
            };
            if totalMatches.load(Ordering::Relaxed) >= maxResults {
                return ignore::WalkState::Quit;
            }
            let filePath = entry.path();
            if !filePath.is_file() || !fileMatcher.is_match(filePath) {
                return ignore::WalkState::Continue;
            }
            // The budget check, the file search, and the accounting share one lock so
            // the global result budget stays exact under parallel traversal: a worker
            // never opens a file after the budget is already satisfied elsewhere.
            let mut results = collected.lock().expect("grep result collection");
            let remaining = maxResults.saturating_sub(totalMatches.load(Ordering::Relaxed));
            if remaining == 0 {
                return ignore::WalkState::Quit;
            }
            let mut sink = GrepSink::new(remaining, contextLines);
            filesSearched.fetch_add(1, Ordering::Relaxed);
            let searchOutcome = SearcherBuilder::new()
                .line_number(true)
                .binary_detection(BinaryDetection::quit(b'\x00'))
                .before_context(contextLines)
                .after_context(contextLines)
                .max_matches(Some(remaining as u64))
                .build()
                .search_path(matcher, filePath, &mut sink);
            // Upstream 91c936079: an unreadable file is skipped instead of failing the search.
            let searched = match operit_host_contract::FileScan::readPath(
                &filePath.to_string_lossy(),
                searchOutcome.map_err(|error| HostError::new(format!("search error: {error}"))),
            ) {
                Ok(Some(searched)) => searched,
                Ok(None) => {
                    drop(results);
                    return ignore::WalkState::Continue;
                }
                Err(error) => {
                    drop(results);
                    let mut slot = walkError.lock().expect("grep walk error slot");
                    if slot.is_none() {
                        *slot = Some(format!("search error: {error}"));
                    }
                    return ignore::WalkState::Quit;
                }
            };
            let _ = searched;
            let lineMatches = sink.intoMatches();
            if !lineMatches.is_empty() {
                totalMatches.fetch_add(lineMatches.len(), Ordering::Relaxed);
                results.push(GrepFileMatch {
                    filePath: filePath.to_string_lossy().into_owned(),
                    lineMatches,
                });
            }
            let exhausted = totalMatches.load(Ordering::Relaxed) >= maxResults;
            drop(results);
            if exhausted {
                return ignore::WalkState::Quit;
            }
            ignore::WalkState::Continue
        })
    });
    if let Some(error) = walkError.lock().expect("grep walk error slot").take() {
        return Err(HostError::new(error));
    }
    let mut matches = collected.into_inner().expect("grep result collection");
    matches.sort_by(|left, right| left.filePath.cmp(&right.filePath));
    let total = totalMatches.load(Ordering::Relaxed);
    let searched = filesSearched.load(Ordering::Relaxed);
    // Slow searches leave a breadcrumb for latency forensics (tool-latency G-L1).
    if startedAt.elapsed().as_millis() >= 2_000 {
        operit_host_contract::logHostError(
            "GrepCodeSlow",
            &format!(
                "grep.slow path={} pattern={} filesSearched={} totalMatches={} elapsedMs={}",
                request.path,
                request.pattern,
                searched,
                total,
                startedAt.elapsed().as_millis()
            ),
        );
    }
    Ok(GrepCodeResult {
        matches,
        totalMatches: total,
        filesSearched: searched,
    })
}

/// Retains only matching lines and the context emitted by ripgrep's streaming searcher.
#[allow(non_snake_case)]
struct GrepSink {
    maximum: usize,
    contextLines: usize,
    lineMatches: Vec<GrepLineMatch>,
    context: BTreeMap<usize, String>,
    lastContextLine: Option<usize>,
}

#[allow(non_snake_case)]
impl GrepSink {
    /// Creates one file's bounded result collector without allocating for the entire file.
    fn new(maximum: usize, contextLines: usize) -> Self {
        Self {
            maximum,
            contextLines,
            lineMatches: Vec::new(),
            context: BTreeMap::new(),
            lastContextLine: None,
        }
    }

    /// Includes tail matches as context without increasing or extending the result budget.
    fn recordContext(&mut self, lineNumber: usize, content: &str) -> bool {
        if self.contextLines > 0 && self.lastContextLine.is_none_or(|last| lineNumber <= last) {
            self.context.insert(lineNumber, content.to_owned());
        }
        self.lastContextLine.is_none_or(|last| lineNumber < last)
    }

    /// Builds each match's exact context window from the lines already visited by the searcher.
    fn intoMatches(mut self) -> Vec<GrepLineMatch> {
        if self.contextLines > 0 {
            for hit in &mut self.lineMatches {
                let first = hit.lineNumber.saturating_sub(self.contextLines);
                let last = hit.lineNumber.saturating_add(self.contextLines);
                hit.matchContext = Some(
                    self.context
                        .range(first..=last)
                        .map(|(_, line)| line.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
        }
        self.lineMatches
    }
}

impl Sink for GrepSink {
    type Error = io::Error;

    /// Counts only admitted matches; ripgrep may also report matches in trailing context.
    fn matched(&mut self, _searcher: &Searcher, hit: &SinkMatch<'_>) -> io::Result<bool> {
        let number = hit.line_number().expect("grep line numbers are enabled") as usize;
        let content = lineText(hit.bytes());
        if self.lineMatches.len() < self.maximum {
            if self.lineMatches.len() + 1 == self.maximum {
                self.lastContextLine = Some(number.saturating_add(self.contextLines));
            }
            let keepSearching = self.recordContext(number, &content);
            self.lineMatches.push(GrepLineMatch {
                lineNumber: number,
                lineContent: content,
                matchContext: None,
            });
            return Ok(keepSearching);
        }
        Ok(self.recordContext(number, &content))
    }

    /// Stops after the final admitted match's context even when later lines also match.
    fn context(&mut self, _searcher: &Searcher, line: &SinkContext<'_>) -> io::Result<bool> {
        let number = line.line_number().expect("grep line numbers are enabled") as usize;
        Ok(self.recordContext(number, &lineText(line.bytes())))
    }
}

/// Removes one line terminator while preserving empty lines and literal carriage returns.
#[allow(non_snake_case)]
fn lineText(bytes: &[u8]) -> String {
    let bytes = match bytes.strip_suffix(b"\n") {
        Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
        None => bytes,
    };
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests;
