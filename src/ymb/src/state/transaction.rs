use super::*;

impl Transaction {
    pub fn begin(context: &Context, command: &str) -> Result<Self> {
        if context
            .journal
            .try_exists()
            .map_err(|e| Diagnostic::io(&context.journal, e))?
        {
            return Err(recovery(
                &context.journal,
                crate::messages::text(
                    "state.transaction.begin.an_interrupted_operation_is_still_pending",
                ),
            ));
        }
        let journal = Journal {
            version: metadata::JOURNAL_VERSION,
            command: command.into(),
            roots: root_identity(context),
            committed: false,
            files: Vec::new(),
            directories: Vec::new(),
        };
        let bytes = checked_metadata(
            serde_json::to_vec(&journal).unwrap(),
            &context.journal.join("transaction.json"),
        )?;
        let staged = paths::temporary_sibling(&context.journal);
        let setup = (|| -> Result<()> {
            fs::create_dir_all(staged.join("snapshots")).map_err(|e| Diagnostic::io(&staged, e))?;
            paths::write_atomic(&staged.join("transaction.json"), bytes)?;
            paths::rename(&staged, &context.journal)
                .map_err(|e| Diagnostic::io(&context.journal, e))
        })();
        if let Err(error) = setup {
            if let Some(parent) = staged.parent()
                && staged.exists()
            {
                let _ = paths::remove_tree(parent, &staged);
            }
            return Err(error);
        }
        Ok(Self {
            context: context.clone(),
            journal,
        })
    }
    pub(super) fn save(&self) -> Result<()> {
        paths::write_atomic(
            &self.context.journal.join("transaction.json"),
            checked_metadata(
                serde_json::to_vec(&self.journal).unwrap(),
                &self.context.journal.join("transaction.json"),
            )?,
        )
    }
    fn protect(
        &mut self,
        root: Root,
        path: &str,
        next: Option<String>,
        expected: Option<&Option<String>>,
    ) -> Result<Option<PathBuf>> {
        let path = paths::relative(path)?;
        let absolute = journal_path(&self.context, &root, &path)?;
        let hash_before = file_hash(&absolute)?;
        if expected.is_some_and(|expected| *expected != hash_before) {
            return Err(Diagnostic::new(
                "RecoveryError",
                crate::messages::text("state.transaction.protect.file_changed_since_check"),
                crate::messages::text("common.shared.retry_after_the_other_writer_has_finished"),
            )
            .at(&absolute));
        }
        if let Some(file) = self
            .journal
            .files
            .iter_mut()
            .find(|file| file.root == root && paths::key(&file.path) == paths::key(&path))
        {
            if hash_before != file.hash && !file.postimages.contains(&hash_before) {
                return Err(recovery(
                    &absolute,
                    crate::messages::text(
                        "state.transaction.protect.a_protected_file_changed_outside_this_operation",
                    ),
                ));
            }
            if hash_before == next {
                return Ok(None);
            }
            if !file.postimages.contains(&next) {
                file.postimages.push(next);
                self.save()?;
            }
            return Ok(Some(absolute));
        }
        if hash_before == next {
            return Ok(None);
        }
        let snapshot = hash_before
            .as_ref()
            .map(|_| format!("{}.bin", hash(format!("{root:?}:{path}"))));
        if let Some(snapshot) = &snapshot {
            let destination = self.context.journal.join("snapshots").join(snapshot);
            paths::copy_atomic(&absolute, &destination)?;
            if paths::hash_file(&destination)? != *hash_before.as_ref().unwrap() {
                return Err(recovery(
                    &absolute,
                    crate::messages::text(
                        "state.transaction.protect.a_protected_file_changed_while_its_preimage",
                    ),
                ));
            }
        }
        self.journal.files.push(ProtectedFile {
            root,
            path,
            existed: hash_before.is_some(),
            snapshot,
            hash: hash_before,
            postimages: vec![next],
        });
        self.save()?;
        Ok(Some(absolute))
    }
    pub fn write(&mut self, root: Root, path: &str, content: &[u8]) -> Result<()> {
        if let Some(absolute) = self.protect(root, path, Some(hash(content)), None)? {
            paths::write_atomic(&absolute, content)?;
        }
        Ok(())
    }
    pub fn set_file(
        &mut self,
        root: Root,
        path: &str,
        source: Option<&Path>,
        expected: Option<&Option<String>>,
    ) -> Result<Option<String>> {
        let next = source.map(paths::hash_file).transpose()?;
        if let Some(absolute) = self.protect(root, path, next.clone(), expected)? {
            if let Some(source) = source {
                paths::copy_atomic(source, &absolute)?;
            } else if let Err(error) = fs::remove_file(&absolute)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(Diagnostic::io(&absolute, error));
            }
        }
        Ok(next)
    }
    pub fn publish_preview(&mut self, staged: &Path) -> Result<()> {
        paths::assert_no_links(&self.context.work, staged)?;
        let destination = &self.context.output;
        let previous = paths::temporary_sibling(destination);
        let previous_name = previous.file_name().unwrap().to_string_lossy().to_string();
        let existed = destination
            .try_exists()
            .map_err(|e| Diagnostic::io(destination, e))?;
        let previous_hash = if existed {
            Some(tree_hash(destination, &self.context)?)
        } else {
            None
        };
        let published_hash = tree_hash(staged, &self.context)?;
        self.journal.directories.push(DirectorySwap {
            path: "output".into(),
            previous: previous_name,
            existed,
            previous_hash,
            published_hash,
        });
        self.save()?;
        if existed {
            paths::rename(destination, &previous).map_err(|e| Diagnostic::io(destination, e))?;
        }
        paths::rename(staged, destination).map_err(|e| Diagnostic::io(destination, e))
    }
    pub fn complete(self, result: Result<()>) -> Result<()> {
        let Err(error) = result else {
            return self.commit();
        };
        let Err(rollback) = self.rollback() else {
            return Err(error);
        };
        let mut errors = if error.related.is_empty() {
            vec![*error]
        } else {
            error.related
        };
        errors.push(*rollback);
        Err(Diagnostic::group(errors).unwrap())
    }

    pub fn commit(mut self) -> Result<()> {
        self.journal.committed = true;
        self.save()?;
        self.finish().map_err(|error| {
            error.detail(crate::messages::text("state.transaction.commit.the_operation_committed_successfully_only_journal_cleanup"))
        })
    }
    pub(super) fn finish(&self) -> Result<()> {
        check_swaps(&self.context, &self.journal, true)?;
        for swap in &self.journal.directories {
            let path = paths::resolve(&self.context.work, &swap.previous)?;
            if path.exists() {
                paths::remove_tree(&self.context.work, &path)?;
            }
        }
        remove_journal(&self.context.journal)
    }
    pub fn rollback(self) -> Result<()> {
        rollback(&self.context, &self.journal)
    }
}
pub(super) fn root_identity(context: &Context) -> Vec<String> {
    [&context.game, &context.state, &context.mods, &context.work]
        .iter()
        .map(|path| paths::key(path.to_string_lossy()))
        .collect()
}
pub(super) fn journal_path(context: &Context, root: &Root, path: &str) -> Result<PathBuf> {
    if *root == Root::Game {
        paths::game_relative(path)?;
    }
    if *root == Root::Mods {
        let parts: Vec<_> = path.split('/').collect();
        if parts.len() < 3 || parts[1] != "config" {
            return Err(recovery(
                &context.journal,
                crate::messages::text(
                    "state.transaction.journal_path.an_authored_state_journal_target_lies_outside",
                ),
            ));
        }
    }
    let root = match root {
        Root::Game => &context.game,
        Root::State => &context.state,
        Root::Mods => &context.mods,
        Root::Work => &context.work,
    };
    paths::resolve(root, path)
}
