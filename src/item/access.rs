// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: owner, group and permissions of one or several items, and the rows that show and
//! change them. The details pane and the properties window draw the same ones.

use cosmic::widget;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;

use crate::fl;
use crate::tab::{MODE_NAMES, MODE_SHIFT_GROUP, MODE_SHIFT_OTHER, MODE_SHIFT_USER, get_mode_part};

/// Who owns the items and what everybody may do with them. Items that differ leave several
/// values in a set.
#[derive(Clone, Debug, Default)]
pub struct Access {
    owner: BTreeSet<String>,
    group: BTreeSet<String>,
    mode_user: BTreeSet<u32>,
    mode_group: BTreeSet<u32>,
    mode_other: BTreeSet<u32>,
}

impl Access {
    pub fn add(&mut self, metadata: &Metadata) {
        self.owner.insert(
            uzers::get_user_by_uid(metadata.uid())
                .and_then(|user| user.name().to_str().map(ToOwned::to_owned))
                .unwrap_or_default(),
        );
        self.group.insert(
            uzers::get_group_by_gid(metadata.gid())
                .and_then(|group| group.name().to_str().map(ToOwned::to_owned))
                .unwrap_or_default(),
        );
        let mode = metadata.mode();
        self.mode_user.insert(get_mode_part(mode, MODE_SHIFT_USER));
        self.mode_group
            .insert(get_mode_part(mode, MODE_SHIFT_GROUP));
        self.mode_other
            .insert(get_mode_part(mode, MODE_SHIFT_OTHER));
    }

    /// A row for the owner, the group and the others. `on_select` gets the `MODE_SHIFT_*` of
    /// the row and the permissions chosen in it.
    pub fn rows<'a, M: Clone + 'static>(
        &self,
        on_select: impl Fn(u32, u32) -> M + Clone + Send + Sync + 'static,
    ) -> Vec<widget::Row<'a, M, cosmic::Theme>> {
        let dropdown = |modes: &BTreeSet<u32>, shift: u32| {
            // Only select a value if it is the only one
            let mut values = modes.iter();
            let selected = match (values.next(), values.next()) {
                (Some(mode), None) => Some(*mode as usize),
                _ => None,
            };
            let on_select = on_select.clone();
            widget::dropdown(
                Cow::Borrowed(MODE_NAMES.as_slice()),
                selected,
                move |selected| on_select(shift, selected as u32),
            )
            .placeholder(fl!("mixed"))
        };

        vec![
            widget::settings::item::builder(join_set(&self.owner))
                .description(fl!("owner"))
                .control(dropdown(&self.mode_user, MODE_SHIFT_USER)),
            widget::settings::item::builder(join_set(&self.group))
                .description(fl!("group"))
                .control(dropdown(&self.mode_group, MODE_SHIFT_GROUP)),
            widget::settings::item::builder(fl!("other"))
                .control(dropdown(&self.mode_other, MODE_SHIFT_OTHER)),
        ]
    }
}

/// Convert a limited number of values from a set into a comma separated list
fn join_set(set: &BTreeSet<String>) -> String {
    const LIMIT: usize = 5;
    let mut title: Vec<&str> = set.iter().take(LIMIT).map(String::as_str).collect();
    if set.len() > LIMIT {
        title.push("...");
    }
    title.join(", ")
}
