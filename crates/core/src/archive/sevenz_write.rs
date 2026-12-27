// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Writing a new 7z ("Compress to…"): LZMA2 in solid blocks, and with a password AES-256 over it,
//! the list of files too when its names are to be hidden.
//!
//! The progress, the count of what was added and what was skipped are kept in the same
//! [`Adding`] a zip is written with, so `compress` reports both alike.

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, BufWriter, Read, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{
    ArchiveEntry, ArchiveWriter, EncoderConfiguration, NtTime, Password, SourceReader,
};

use super::{Adding, ArchiveError, CompressLevel, Entry, ExtractProgress};

/// A solid block ends after this many bytes of files: one file is found again without
/// decompressing all that came before it in the archive, and blocks can be extracted at once.
const BLOCK_BYTES: u64 = 64 << 20;

/// ... or this many files.
const BLOCK_FILES: usize = 4096;

/// The key is derived from the password with 2^19 rounds of SHA-256, as 7-Zip itself does (the
/// library's own default, 2^8, makes guessing passwords 2000 times cheaper).
const KEY_ROUNDS_POWER: u8 = 19;

/// LZMA2 for the level: xz's presets (Fast: 1 MiB dictionary, Normal: 8 MiB, Smallest: 64 MiB).
/// Fast and Normal on up to four threads, each encoding chunks of its own; Smallest on one, as its
/// encoder alone takes some 700 MB.
fn lzma2(level: CompressLevel) -> Lzma2Options {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(4) as u32;
    match level {
        CompressLevel::Fast => Lzma2Options::from_level_mt(1, threads, 4 << 20),
        CompressLevel::Normal => Lzma2Options::from_level_mt(6, threads, 32 << 20),
        CompressLevel::Smallest => Lzma2Options::from_level(9),
    }
}

/// What the files' readers share while a block is encoded: the progress, and why it stopped.
struct Tally<'a> {
    progress: Cell<ExtractProgress>,
    report: &'a (dyn Fn(ExtractProgress) + Sync),
    cancel: &'a AtomicBool,
    /// A file that couldn't be read, and why.
    failed: RefCell<Option<(PathBuf, io::Error)>>,
}

/// One file read into a block, adding to the progress.
struct Feed<'a> {
    file: File,
    path: PathBuf,
    tally: &'a Tally<'a>,
    /// It has been read to its end, and counted.
    done: bool,
}

impl Read for Feed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.tally.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        let n = self.file.read(buf).inspect_err(|e| {
            *self.tally.failed.borrow_mut() =
                Some((self.path.clone(), io::Error::new(e.kind(), e.to_string())));
        })?;
        let mut progress = self.tally.progress.get();
        if n == 0 {
            if !self.done {
                self.done = true;
                progress.files += 1;
            }
        } else {
            progress.done += n as u64;
        }
        self.tally.progress.set(progress);
        (self.tally.report)(progress);
        Ok(n)
    }
}

/// The files of the block being gathered.
#[derive(Default)]
struct Block<'a> {
    entries: Vec<ArchiveEntry>,
    readers: Vec<SourceReader<Feed<'a>>>,
    bytes: u64,
}

/// Writes `entries` as a whole 7z to `to`. `false`: cancelled before the end.
pub(super) fn write(
    to: File,
    entries: &[Entry],
    adding: &mut Adding<'_>,
    password: Option<&str>,
    hide_names: bool,
) -> Result<bool, ArchiveError> {
    let write_error = |source| ArchiveError::WriteSevenZip { source };
    let mut methods: Vec<EncoderConfiguration> = Vec::with_capacity(2);
    if let Some(password) = password {
        let mut aes = AesEncoderOptions::new(Password::from(password));
        aes.num_cycles_power = KEY_ROUNDS_POWER;
        methods.push(aes.into());
    }
    methods.push(lzma2(adding.opts.packing.level).into());
    let mut sz = ArchiveWriter::new(BufWriter::new(to)).map_err(write_error)?;
    sz.set_content_methods(methods);
    // Only means anything with a password: without one there is nothing to encrypt it with.
    sz.set_encrypt_header(hide_names && password.is_some());

    let tally = Tally {
        progress: Cell::new(adding.progress),
        report: adding.opts.progress,
        cancel: adding.opts.cancel,
        failed: RefCell::new(None),
    };
    let mut block = Block::default();
    for entry in entries {
        if tally.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        match entry {
            Entry::Dir { name, modified } => {
                let mut item = ArchiveEntry::new_directory(name.trim_end_matches('/'));
                if let Some(date) = modified.and_then(|t| NtTime::try_from(t).ok()) {
                    item.last_modified_date = date;
                    item.has_last_modified_date = true;
                }
                sz.push_archive_entry::<File>(item, None)
                    .map_err(write_error)?;
                adding.dirs += 1;
            }
            Entry::File {
                path, name, size, ..
            } => {
                let Ok(file) = File::open(path) else {
                    adding.skipped.push(path.clone());
                    continue;
                };
                let mut item = ArchiveEntry::from_path(path, name.clone());
                if *size == 0 {
                    // An empty file has no data in any block, as 7-Zip writes it.
                    item.has_stream = false;
                    sz.push_archive_entry::<File>(item, None)
                        .map_err(write_error)?;
                    let mut progress = tally.progress.get();
                    progress.files += 1;
                    tally.progress.set(progress);
                    continue;
                }
                block.entries.push(item);
                block.readers.push(SourceReader::new(Feed {
                    file,
                    path: path.clone(),
                    tally: &tally,
                    done: false,
                }));
                block.bytes += size;
                let full = block.bytes >= BLOCK_BYTES || block.entries.len() >= BLOCK_FILES;
                if full && !push_block(&mut sz, std::mem::take(&mut block), &tally)? {
                    return Ok(false);
                }
            }
        }
    }
    if !push_block(&mut sz, block, &tally)? {
        return Ok(false);
    }
    adding.progress = tally.progress.get();
    let mut out = sz
        .finish()
        .map_err(|source| ArchiveError::WriteZip { source })?;
    out.flush()
        .map_err(|source| ArchiveError::WriteZip { source })?;
    Ok(true)
}

/// Compresses the gathered files into one solid block. `false`: cancelled meanwhile.
fn push_block<W: io::Write + io::Seek>(
    sz: &mut ArchiveWriter<W>,
    block: Block<'_>,
    tally: &Tally<'_>,
) -> Result<bool, ArchiveError> {
    if block.entries.is_empty() {
        return Ok(true);
    }
    match sz.push_archive_entries(block.entries, block.readers) {
        Ok(_) => Ok(true),
        Err(_) if tally.cancel.load(Ordering::Relaxed) => Ok(false),
        Err(source) => match tally.failed.borrow_mut().take() {
            Some((path, source)) => Err(ArchiveError::ReadSource { path, source }),
            None => Err(ArchiveError::WriteSevenZip { source }),
        },
    }
}
