use std::collections::BinaryHeap;

use super::{cookie, Error, Result};

pub(super) struct NamePage {
    after: u64,
    limit: usize,
    equal: usize,
    names: BinaryHeap<(u32, Vec<u8>)>,
}

pub(super) struct Names {
    pub names: Vec<Vec<u8>>,
    pub eof: bool,
}

impl NamePage {
    pub fn new(after: u64, limit: usize) -> Self {
        Self {
            after,
            limit: limit.clamp(1, crate::fs::MAX_DIR_PAGE),
            equal: 0,
            names: BinaryHeap::new(),
        }
    }

    pub fn push(&mut self, name: &[u8]) {
        let value = cookie(name);
        if u64::from(value) == self.after {
            self.equal = self.equal.saturating_add(1);
            return;
        }
        if u64::from(value) < self.after {
            return;
        }
        let capacity = self.limit + 1;
        if self.names.len() < capacity {
            self.names.push((value, name.to_vec()));
        } else if self
            .names
            .peek()
            .is_some_and(|(largest, last)| (value, name) < (*largest, last.as_slice()))
        {
            self.names.pop();
            self.names.push((value, name.to_vec()));
        }
    }

    #[cfg(test)]
    pub fn buffered(&self) -> usize {
        self.names.len()
    }

    pub fn finish(self) -> Result<Names> {
        if self.equal > 1 {
            return Err(Error::Io);
        }
        let mut names = self.names.into_sorted_vec();
        if names.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::Io);
        }
        let eof = names.len() <= self.limit;
        names.truncate(self.limit);
        Ok(Names {
            names: names.into_iter().map(|(_, name)| name).collect(),
            eof,
        })
    }
}

pub(super) fn collect_page(
    after: u64,
    limit: usize,
    mut scan: impl FnMut(u64, usize) -> Result<Names>,
    mut stat: impl FnMut(&[u8]) -> Result<super::Node>,
) -> Result<super::DirPage> {
    let mut cursor = after;
    for _ in 0..2 {
        let selected = scan(cursor, limit)?;
        let next = selected.names.last().map(|name| u64::from(cookie(name)));
        let mut names = selected.names;
        names.sort();
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            let node = match stat(&name) {
                Ok(node) => node,
                Err(Error::NotFound) => continue,
                Err(error) => return Err(error),
            };
            entries.push(super::DirEntry {
                cookie: cookie(&name),
                name,
                node,
            });
        }
        entries.sort_by(|a, b| (a.cookie, &a.name).cmp(&(b.cookie, &b.name)));
        if !entries.is_empty() || selected.eof {
            return Ok(super::DirPage {
                entries,
                eof: selected.eof,
            });
        }
        cursor = next.ok_or(Error::Io)?;
    }
    Err(Error::Io)
}
