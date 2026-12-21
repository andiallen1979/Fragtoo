// SPDX-License-Identifier: GPL-2.0-or-later
//! Shared core for the target build tools.
//!
//! No user-facing binary of its own: atoms, make.conf variables, the Portage
//! config-tree walker, package.* entries and the target stack.

pub mod atom;
pub mod entries;
pub mod makeconf;
pub mod stack;
pub mod tree;
