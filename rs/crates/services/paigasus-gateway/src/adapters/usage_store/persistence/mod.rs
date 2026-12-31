// SPDX-License-Identifier: Apache-2.0

//! The SeaORM side of the usage store (SMA-1148). The path `persistence/migration` is a repository
//! convention: `repo:redis-connect-single-site` knows that `get_connection` there is SeaORM.

pub mod migration;
